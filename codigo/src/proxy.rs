//! Proxy HTTP local para las vistas WebView2 y el relé de red de Fortune.
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs},
    sync::{
        atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering::SeqCst},
        Mutex,
    },
    thread,
    time::Duration,
};

static ROUTE: AtomicU16 = AtomicU16::new(0);
static OPEN: Mutex<BTreeMap<u64, TcpStream>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(0);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
// Chromium abre como máximo 32 conexiones HTTP por proxy; el resto son túneles y WebSockets.
const MAX: usize = 256;

fn connect_timeout<A: ToSocketAddrs>(address: A, timeout: Duration) -> Option<TcpStream> {
    for target in address.to_socket_addrs().ok()? {
        if let Ok(stream) = TcpStream::connect_timeout(&target, timeout) {
            let _ = stream.set_nodelay(true);
            return Some(stream);
        }
    }
    None
}

/// Quita el socket del registro al terminar la sesión, sea como sea.
struct Tracked(u64);
impl Drop for Tracked {
    fn drop(&mut self) {
        OPEN.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.0);
    }
}

struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, SeqCst);
    }
}

/// Cambia la ruta y corta lo abierto para que nada siga por la anterior.
#[cfg(test)]
pub fn route(port: u16) {
    let drained: Vec<TcpStream> = {
        let mut open = OPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        ROUTE.store(port, SeqCst);
        std::mem::take(&mut *open).into_values().collect()
    };
    for s in drained {
        let _ = s.shutdown(Shutdown::Both);
    }
}

pub fn start() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    thread::spawn(move || {
        for c in listener.incoming().flatten() {
            if ACTIVE.fetch_add(1, SeqCst) >= MAX {
                ACTIVE.fetch_sub(1, SeqCst);
                continue;
            }
            let slot = Slot;
            let _ = thread::Builder::new()
                .stack_size(128 * 1024)
                .spawn(move || {
                    let _slot = slot;
                    let _ = serve(c);
                });
        }
    });
    Ok(port)
}

fn track(s: &TcpStream, via: u16) -> Option<Tracked> {
    let mut open = OPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if ROUTE.load(SeqCst) != via {
        return None;
    }
    let id = NEXT.fetch_add(1, SeqCst);
    open.insert(id, s.try_clone().ok()?);
    Some(Tracked(id))
}

fn serve(mut client: TcpStream) -> Option<()> {
    let via = ROUTE.load(SeqCst);
    let _ = client.set_nodelay(true);
    let _client = track(&client, via)?;
    // Una conexión que no manda su petición no retiene un hueco para siempre.
    client
        .set_read_timeout(Some(Duration::from_secs(30)))
        .ok()?;
    let mut head = Vec::new();
    let mut buf = [0u8; 4096];
    let end = loop {
        let n = client.read(&mut buf).ok()?;
        if n == 0 || head.len() > 65536 {
            let _ = client.shutdown(Shutdown::Both);
            return None;
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    if via == u16::MAX {
        let _ = client.write_all(
            b"HTTP/1.1 502 VPN connection unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        );
        let _ = client.shutdown(Shutdown::Both);
        return None;
    }
    let server = if via != 0 {
        let mut s = connect_timeout(("127.0.0.1", via), Duration::from_secs(5))?;
        s.write_all(&head).ok()?;
        s
    } else {
        let text = String::from_utf8_lossy(&head[..end]).into_owned();
        let mut first = text.lines().next()?.split(' ');
        let (method, target) = (first.next()?, first.next()?);
        if method == "CONNECT" {
            let s = connect_timeout(target, Duration::from_secs(15))?;
            client
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .ok()?;
            s
        } else {
            let rest = target.strip_prefix("http://")?;
            let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            let host = if host.rsplit(':').next()?.parse::<u16>().is_ok() {
                host.into()
            } else {
                format!("{host}:80")
            };
            let mut s = connect_timeout(host.as_str(), Duration::from_secs(15))?;
            // Una petición por conexión: así no se reutiliza para otro sitio.
            let mut out = format!(
                "{method} {} HTTP/1.1\r\nConnection: close\r\n",
                if path.is_empty() { "/" } else { path }
            );
            for line in text.lines().skip(1) {
                let low = line.to_ascii_lowercase();
                if !line.is_empty() && !low.starts_with("connection:") && !low.starts_with("proxy-")
                {
                    out += line;
                    out += "\r\n";
                }
            }
            out += "\r\n";
            s.write_all(out.as_bytes()).ok()?;
            s.write_all(&head[end..]).ok()?;
            s
        }
    };
    let _server = track(&server, via)?;
    client.set_read_timeout(None).ok()?;
    let (mut a, mut b) = (server.try_clone().ok()?, client.try_clone().ok()?);
    let down = thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let _ = std::io::copy(&mut a, &mut b);
            let _ = a.shutdown(Shutdown::Both);
            let _ = b.shutdown(Shutdown::Both);
        })
        .ok()?;
    let mut server = server;
    let _ = std::io::copy(&mut client, &mut server);
    let _ = client.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    let _ = down.join();
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn wait_open(n: usize, timeout: Duration) {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if OPEN.lock().unwrap_or_else(|p| p.into_inner()).len() == n {
                return;
            }
            thread::sleep(Duration::from_millis(15));
        }
        let len = OPEN.lock().unwrap_or_else(|p| p.into_inner()).len();
        panic!("abiertas: {len} (esperado: {n})");
    }

    fn wait_active_zero(timeout: Duration) {
        let start = Instant::now();
        let mut active = ACTIVE.load(SeqCst);

        while active != 0 && start.elapsed() < timeout {
            thread::sleep(Duration::from_millis(20));
            active = ACTIVE.load(SeqCst);
        }

        assert_eq!(
            active, 0,
            "quedaron {active} conexiones activas después de esperar {timeout:?}"
        );
    }

    #[test]
    fn libera_sockets_y_corta_al_cambiar_de_ruta() {
        let origin = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = origin.local_addr().unwrap();
        thread::spawn(move || {
            for mut c in origin.incoming().flatten() {
                thread::spawn(move || {
                    let mut b = [0u8; 64];
                    while c.read(&mut b).is_ok_and(|n| n > 0) {}
                });
            }
        });

        let port = start().unwrap();
        let open_tunnel = || {
            let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            write!(c, "CONNECT {target} HTTP/1.1\r\n\r\n").unwrap();
            let mut b = [0u8; 39];
            c.read_exact(&mut b).unwrap();
            c
        };

        for _ in 0..50 {
            let c = open_tunnel();
            drop(c);
        }
        wait_open(0, Duration::from_secs(10));

        let mut last = open_tunnel();
        wait_open(2, Duration::from_secs(5));

        route(1);

        let mut buf = [0u8; 8];
        let n = match last.read(&mut buf) {
            Ok(read_n) => read_n,
            Err(e)
                if e.kind() == std::io::ErrorKind::ConnectionReset
                    || e.kind() == std::io::ErrorKind::ConnectionAborted
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                0
            }
            Err(e) => panic!("error inesperado en read: {e}"),
        };
        assert_eq!(n, 0);
        drop(last);

        wait_open(0, Duration::from_secs(10));
        wait_active_zero(Duration::from_secs(10));
    }
}
