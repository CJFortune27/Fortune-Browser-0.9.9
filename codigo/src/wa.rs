//! Relé de WhatsApp: el navegador no puede fijar Origin, así que Rust mueve los bytes.
//! Los archivos grandes nunca pasan enteros por memoria: se escriben a disco por trozos,
//! se suben desde el archivo y se descargan y descifran en streaming.
use crate::media;
use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering::SeqCst}, mpsc::{channel, Receiver, Sender, TryRecvError}, Arc, Condvar, Mutex},
    time::{Duration, Instant},
};
use tungstenite::{client::IntoClientRequest, stream::MaybeTlsStream, Error, Message};

pub static PROXY: AtomicU16 = AtomicU16::new(0);
fn local() -> u16 { PROXY.load(SeqCst) }

/// Máximo que admite WhatsApp para un documento (2 GB) más cifrado.
const MAX_FILE: u64 = (2 << 30) + 64;
/// Lo que se entrega a la página (historial, miniaturas, vista previa).
const MAX_IN_PAGE: u64 = 64 << 20;
/// Presupuesto agregado de respuestas en memoria pendientes de recoger desde JS.
const MAX_RESULT_BYTES: usize = 96 << 20;
const MAX_RESULT_ITEMS: usize = 12;
/// Transferencias/redes activas; HTTP comparte este límite con subidas y descargas.
const SLOTS: usize = 3;
/// Las respuestas HTTP se materializan en Vec antes de pasar a JS; limitar su pico agregado.
const HTTP_SLOTS: usize = 2;
/// Límite de tareas (incluye las que esperan un slot) para evitar hilos de espera ilimitados.
const MAX_PENDING_TASKS: usize = 8;
const STALE: Duration = Duration::from_secs(600);

/// Resultados binarios que la página recoge una sola vez en /wa-res/<id>.
static RESULTS: Mutex<Vec<(u32, Instant, Vec<u8>)>> = Mutex::new(Vec::new());
static PENDING_TASKS: AtomicUsize = AtomicUsize::new(0);
static CANCEL: Mutex<Option<HashMap<u32, Arc<AtomicBool>>>> = Mutex::new(None);
static SAVED: Mutex<Option<HashMap<u32, PathBuf>>> = Mutex::new(None);
static BUSY: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
static HTTP_BUSY: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

pub fn take(id: u32) -> Option<Vec<u8>> {
    let mut all = RESULTS.lock().unwrap();
    all.retain(|r| r.1.elapsed() < STALE);
    let at = all.iter().position(|r| r.0 == id)?;
    Some(all.swap_remove(at).2)
}

/// Guarda solo si el presupuesto agregado y la cantidad de resultados lo permiten.
/// No expulsa resultados que JS todavía puede estar esperando: falla de forma explícita.
fn result_budget_allows(items: usize, bytes: usize, incoming: usize) -> bool {
    incoming <= MAX_RESULT_BYTES
        && items < MAX_RESULT_ITEMS
        && bytes.saturating_add(incoming) <= MAX_RESULT_BYTES
}

fn keep(id: u32, body: Vec<u8>) -> bool {
    let mut all = RESULTS.lock().unwrap();
    all.retain(|r| r.1.elapsed() < STALE);
    all.retain(|r| r.0 != id);
    let used = all.iter().fold(0usize, |n, r| n.saturating_add(r.2.len()));
    if !result_budget_allows(all.len(), used, body.len()) { return false; }
    all.push((id, Instant::now(), body));
    true
}

struct PendingTask;
impl PendingTask {
    fn acquire() -> Option<Self> {
        let mut n = PENDING_TASKS.load(SeqCst);
        loop {
            if n >= MAX_PENDING_TASKS { return None; }
            match PENDING_TASKS.compare_exchange_weak(n, n + 1, SeqCst, SeqCst) {
                Ok(_) => return Some(Self),
                Err(next) => n = next,
            }
        }
    }
}
impl Drop for PendingTask {
    fn drop(&mut self) { PENDING_TASKS.fetch_sub(1, SeqCst); }
}

fn flag(id: u32) -> Arc<AtomicBool> {
    CANCEL.lock().unwrap().get_or_insert_default().entry(id).or_default().clone()
}

fn done_with(id: u32) {
    if let Some(m) = CANCEL.lock().unwrap().as_mut() { m.remove(&id); }
}

struct Slot;
impl Slot {
    fn wait(cancel: &AtomicBool) -> Option<Slot> {
        let mut n = BUSY.0.lock().unwrap();
        while *n >= SLOTS {
            if cancel.load(SeqCst) { return None; }
            n = BUSY.1.wait_timeout(n, Duration::from_millis(200)).unwrap().0;
        }
        *n += 1;
        Some(Slot)
    }
}
impl Drop for Slot {
    fn drop(&mut self) { *BUSY.0.lock().unwrap() -= 1; BUSY.1.notify_one(); }
}

struct HttpSlot;
impl HttpSlot {
    fn wait(cancel: &AtomicBool) -> Option<HttpSlot> {
        let mut n = HTTP_BUSY.0.lock().unwrap();
        while *n >= HTTP_SLOTS {
            if cancel.load(SeqCst) { return None; }
            n = HTTP_BUSY.1.wait_timeout(n, Duration::from_millis(200)).unwrap().0;
        }
        *n += 1;
        Some(HttpSlot)
    }
}
impl Drop for HttpSlot {
    fn drop(&mut self) { *HTTP_BUSY.0.lock().unwrap() -= 1; HTTP_BUSY.1.notify_one(); }
}

/// Borra el temporal pase lo que pase.
struct Temp(PathBuf);
impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_file(&self.0); } }

fn sweep(dir: &Path, older: Duration) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if older.is_zero() || old.is_some_and(|a| a > older) { let _ = fs::remove_file(e.path()); }
    }
}

fn upload_path(dir: &Path, id: u32) -> PathBuf { dir.join(format!("up-{id}")) }

fn append(dir: &Path, id: u32, data: &str) -> Result<u64, &'static str> {
    let bytes = STANDARD.decode(data).map_err(|_| "trozo no válido")?;
    let mut f = fs::OpenOptions::new().create(true).append(true).open(upload_path(dir, id)).map_err(|_| "no se pudo crear el temporal")?;
    let size = f.metadata().map_err(|_| "temporal")?.len() + bytes.len() as u64;
    if size > MAX_FILE { return Err("supera los 2 GB que admite WhatsApp"); }
    f.write_all(&bytes).map_err(|_| "no se pudo escribir (¿disco lleno?)")?;
    Ok(size)
}

fn js(function: &str, id: u32, value: Value) -> String { format!("{function}({id},{value})") }

pub fn relay(dir: PathBuf, out: impl Fn(String) + Clone + Send + 'static) -> impl Fn(&str) {
    let _ = fs::create_dir_all(&dir);
    sweep(&dir, Duration::ZERO); // restos de una sesión anterior
    let tx: RefCell<Option<Sender<Vec<u8>>>> = RefCell::new(None);
    move |m: &str| {
        let (cmd, arg) = m.split_once(' ').unwrap_or((m, ""));
        match cmd {
            "open" => {
                let (s, r) = channel();
                *tx.borrow_mut() = Some(s);
                let (o, g) = (out.clone(), arg.parse::<u32>().unwrap_or(0));
                std::thread::spawn(move || { let _ = run(g, r, &o); o(format!("waNet.closed({g})")) });
            }
            "send" => if let (Some(s), Ok(bytes)) = (tx.borrow().as_ref(), STANDARD.decode(arg)) { let _ = s.send(bytes); },
            "close" => { tx.borrow_mut().take(); }
            _ => {
                let (id, rest) = arg.split_once(' ').unwrap_or((arg, ""));
                let Ok(id) = id.parse::<u32>() else { return };
                match cmd {
                    // Cada trozo se confirma: la página no envía el siguiente hasta entonces.
                    "chunk" => {
                        let reply = match append(&dir, id, rest) { Ok(n) => json!({"n": n}), Err(e) => json!({"error": e}) };
                        out(js("waAck", id, reply));
                    }
                    "drop" => {
                        if let Some(c) = CANCEL.lock().unwrap().as_ref().and_then(|m| m.get(&id)) { c.store(true, SeqCst); }
                        let _ = fs::remove_file(upload_path(&dir, id));
                        take(id);
                    }
                    "show" => {
                        if let Some(p) = SAVED.lock().unwrap().as_ref().and_then(|m| m.get(&id)) { crate::reveal_download(p); }
                    }
                    "http" | "up" | "dl" => {
                        // No barrer temporales durante operaciones activas: una transferencia larga
                        // puede seguir usando un archivo antiguo. Los huérfanos se limpian al iniciar.
                        let Ok(v) = serde_json::from_str::<Value>(rest) else { return };
                        let task = match PendingTask::acquire() {
                            Some(task) => task,
                            None => {
                                // Si una subida ya había recibido fragmentos, no dejar su temporal
                                // huérfano cuando la cola está llena.
                                if cmd == "up" { let _ = fs::remove_file(upload_path(&dir, id)); }
                                if cmd == "http" { out(format!("waHttp({id},599)")); }
                                else { out(js("waXfer", id, json!({"state":"error","error":"Demasiadas operaciones simultáneas; inténtalo de nuevo."}))); }
                                done_with(id);
                                return;
                            }
                        };
                        let (o, dir, cmd, cancel) = (out.clone(), dir.clone(), cmd.to_string(), flag(id));
                        std::thread::spawn(move || {
                            let _task = task;
                            if cmd == "http" {
                                // HTTP acumula el cuerpo completo antes de exponerlo a JS.
                                // Limita ese pico de memoria independientemente de las transferencias a disco.
                                let memory_slot = HttpSlot::wait(&cancel);
                                let result = if memory_slot.is_some() {
                                    match Slot::wait(&cancel) {
                                        Some(_slot) => http(&v),
                                        None => Err("cancelado".into()),
                                    }
                                } else { Err("cancelado".into()) };
                                let (status, body) = result.unwrap_or((599, Vec::new()));
                                // Mantén reservado el slot hasta que el Vec pase a RESULTS o se descarte.
                                let status = if keep(id, body) { status } else { 599 };
                                drop(memory_slot);
                                o(format!("waHttp({id},{status})"));
                            } else {
                                let result = match Slot::wait(&cancel) {
                                    None => Err("cancelado".to_string()),
                                    Some(_slot) if cmd == "up" => upload(&dir, id, &v, &cancel, &o),
                                    Some(_slot) => download(&dir, id, &v, &cancel, &o),
                                };
                                let reply = match result { Ok(v) => v, Err(e) => json!({"state": "error", "error": e}) };
                                o(js("waXfer", id, reply));
                            }
                            done_with(id);
                        });
                    }
                    _ => {}
                }
            }
        }
    }
}

fn run(g: u32, rx: Receiver<Vec<u8>>, out: &impl Fn(String)) -> Result<(), Box<dyn std::error::Error>> {
    let mut req = "wss://web.whatsapp.com/ws/chat".into_client_request()?;
    req.headers_mut().insert("Origin", "https://web.whatsapp.com".parse()?);
    // El relé pasa por el proxy local, así la VPN también lo cubre.
    let mut tcp = std::net::TcpStream::connect(("127.0.0.1", local()))?;
    tcp.write_all(b"CONNECT web.whatsapp.com:443 HTTP/1.1\r\nHost: web.whatsapp.com:443\r\n\r\n")?;
    let mut reply = Vec::new();
    while !reply.ends_with(b"\r\n\r\n") {
        let mut b = [0u8];
        tcp.read_exact(&mut b)?;
        reply.push(b[0]);
        if reply.len() > 4096 { return Err("proxy".into()); }
    }
    if !reply.starts_with(b"HTTP/1.1 200") { return Err("proxy".into()); }
    let (mut ws, _) = tungstenite::client_tls(req, tcp)?;
    if let MaybeTlsStream::Rustls(s) = ws.get_ref() { s.get_ref().set_read_timeout(Some(Duration::from_millis(100)))?; }
    out(format!("waNet.open({g})"));
    loop {
        loop {
            match rx.try_recv() {
                Ok(d) => ws.send(Message::binary(d))?,
                Err(TryRecvError::Empty) => break,
                Err(_) => return Ok(()),
            }
        }
        match ws.read() {
            Ok(Message::Binary(b)) => out(format!("waNet.data({g},\"{}\")", STANDARD.encode(&b[..]))),
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// Solo HTTPS hacia WhatsApp.
fn allowed(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    let host = u.host_str().unwrap_or("");
    u.scheme() == "https" && u.username().is_empty()
        && (host.ends_with(".whatsapp.net") || host.ends_with(".whatsapp.com") || u.as_str() == "https://connect.facebook.net/en_US/sdk.js")
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(120)))
        .proxy(ureq::Proxy::new(&format!("http://127.0.0.1:{}", local())).ok())
        .build()
        .into()
}

fn http(v: &Value) -> Result<(u16, Vec<u8>), Box<dyn std::error::Error>> {
    let url = v["u"].as_str().ok_or("url")?;
    if !allowed(url) { return Err("host".into()); }
    let mut req = ureq::http::Request::builder().method(v["m"].as_str().unwrap_or("GET")).uri(url).header("Origin", "https://web.whatsapp.com");
    for (k, val) in v["h"].as_object().into_iter().flatten() {
        if !k.eq_ignore_ascii_case("origin") { req = req.header(k.as_str(), val.as_str().unwrap_or("")); }
    }
    let body = STANDARD.decode(v["b"].as_str().unwrap_or(""))?;
    let agent = agent();
    let mut res = if body.is_empty() && req.method_ref().is_some_and(|m| m == "GET") { agent.run(req.body(())?)? } else { agent.run(req.body(body)?)? };
    Ok((res.status().as_u16(), res.body_mut().with_config().limit(MAX_IN_PAGE).read_to_vec()?))
}

/// Cuenta bytes, informa como mucho cuatro veces por segundo y permite cancelar.
struct Meter<'a, R, F: Fn(String)> {
    inner: R,
    id: u32,
    done: u64,
    total: u64,
    last: Instant,
    cancel: &'a AtomicBool,
    out: &'a F,
}
impl<R: Read, F: Fn(String)> Read for Meter<'_, R, F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(SeqCst) { return Err(std::io::Error::other("cancelado")); }
        let n = self.inner.read(buf)?;
        self.done += n as u64;
        if self.done > MAX_FILE { return Err(std::io::Error::other("demasiado grande")); }
        if self.last.elapsed() > Duration::from_millis(250) {
            self.last = Instant::now();
            (self.out)(js("waXfer", self.id, json!({"state": "run", "done": self.done, "total": self.total})));
        }
        Ok(n)
    }
}

fn upload(dir: &Path, id: u32, v: &Value, cancel: &AtomicBool, out: &impl Fn(String)) -> Result<Value, String> {
    let urls: Vec<&str> = v["urls"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|u| allowed(u)).collect();
    let path = upload_path(dir, id);
    let mut last = "sin servidor de medios".to_string();
    for url in urls {
        let file = fs::File::open(&path).map_err(|_| "el temporal ya no existe")?;
        let total = file.metadata().map_err(|e| e.to_string())?.len();
        let mut meter = Meter { inner: file, id, done: 0, total, last: Instant::now(), cancel, out };
        let sent = agent().post(url)
            .header("Origin", "https://web.whatsapp.com")
            .header("Content-Type", "application/octet-stream")
            .header("Content-Length", total.to_string())
            .send(ureq::SendBody::from_reader(&mut meter));
        if cancel.load(SeqCst) { return Err("cancelado".into()); }
        match sent {
            Ok(mut res) if res.status().as_u16() < 400 => {
                let body = res.body_mut().with_config().limit(1 << 20).read_to_string().map_err(|e| e.to_string())?;
                let reply: Value = serde_json::from_str(&body).map_err(|_| "respuesta no válida del servidor")?;
                // El temporal solo se borra al terminar bien; si falla, sirve para reintentar.
                let _ = fs::remove_file(&path);
                return Ok(json!({"state": "done", "url": reply["url"], "directPath": reply["direct_path"]}));
            }
            Ok(res) => last = format!("el servidor respondió {}", res.status().as_u16()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

fn downloads_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Downloads")
}

fn free_name(dir: &Path, name: &str) -> PathBuf {
    let name = media::safe_name(name);
    let (stem, ext) = match name.rsplit_once('.') { Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")), _ => (name.clone(), String::new()) };
    let mut path = dir.join(&name);
    let mut n = 1;
    while path.exists() { path = dir.join(format!("{stem} ({n}){ext}")); n += 1; }
    path
}

fn download(dir: &Path, id: u32, v: &Value, cancel: &AtomicBool, out: &impl Fn(String)) -> Result<Value, String> {
    let bytes = |k: &str| STANDARD.decode(v[k].as_str().unwrap_or("")).map_err(|_| "datos del archivo no válidos".to_string());
    let (key, sha, enc_sha) = (bytes("key")?, bytes("sha")?, bytes("enc")?);
    let kind = v["type"].as_str().unwrap_or("document");
    let save = v["save"].as_bool().unwrap_or(false);
    let size = v["len"].as_u64().unwrap_or(0);
    if !save && size > MAX_IN_PAGE { return Err("demasiado grande para la vista previa; usa Guardar".into()); }
    let direct = v["path"].as_str().unwrap_or("");
    let token = URL_SAFE_NO_PAD.encode(&enc_sha);
    let encrypted = Temp(dir.join(format!("enc-{id}")));
    let mut last = "sin servidor de medios".to_string();
    let mut fetched = false;
    for host in v["hosts"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let url = format!("https://{host}{direct}{}token={token}", if direct.contains('?') { '&' } else { '?' });
        if !direct.starts_with('/') || !allowed(&url) { continue; }
        match agent().get(&url).header("Origin", "https://web.whatsapp.com").call() {
            Ok(mut res) if res.status().as_u16() == 200 => {
                let inner = res.body_mut().with_config().limit(MAX_FILE).reader();
                let mut meter = Meter { inner, id, done: 0, total: size, last: Instant::now(), cancel, out };
                let mut file = fs::File::create(&encrypted.0).map_err(|e| e.to_string())?;
                match std::io::copy(&mut meter, &mut file) {
                    Ok(_) => { fetched = true; break; }
                    Err(e) => last = e.to_string(),
                }
            }
            // Caducado: la página puede pedir al teléfono que lo vuelva a subir.
            Ok(res) if matches!(res.status().as_u16(), 404 | 410) => last = "expired".into(),
            Ok(res) => last = format!("el servidor respondió {}", res.status().as_u16()),
            Err(e) => last = e.to_string(),
        }
        if cancel.load(SeqCst) { break; }
    }
    if cancel.load(SeqCst) { return Err("cancelado".into()); }
    if !fetched { return Err(last); }
    let target_dir = if save { downloads_dir() } else { dir.to_path_buf() };
    fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
    let part = Temp(target_dir.join(format!(".fortune-{id}.part")));
    {
        let source = fs::File::open(&encrypted.0).map_err(|e| e.to_string())?;
        let sink = std::io::BufWriter::new(fs::File::create(&part.0).map_err(|e| e.to_string())?);
        media::decrypt(source, sink, kind, &key, &enc_sha, &sha)?;
    }
    if save {
        let path = free_name(&target_dir, v["name"].as_str().unwrap_or("archivo"));
        fs::rename(&part.0, &path).map_err(|e| e.to_string())?;
        // Marca de Internet: Windows avisa antes de ejecutar algo recibido.
        let _ = fs::write(format!("{}:Zone.Identifier", path.display()), "[ZoneTransfer]\r\nZoneId=3\r\n");
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        {
            let mut saved = SAVED.lock().unwrap();
            let map = saved.get_or_insert_default();
            if map.len() >= 256 && !map.contains_key(&id) {
                if let Some(oldest) = map.keys().next().copied() { map.remove(&oldest); }
            }
            map.insert(id, path);
        }
        Ok(json!({"state": "done", "saved": name}))
    } else {
        let preview = fs::read(&part.0).map_err(|e| e.to_string())?;
        if !keep(id, preview) {
            return Err("La caché de previsualizaciones está ocupada; guarda el archivo o inténtalo de nuevo.".into());
        }
        Ok(json!({"state": "done"}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn solo_dominios_de_whatsapp() {
        assert!(allowed("https://mmg.whatsapp.net/v/x"));
        for bad in ["http://mmg.whatsapp.net/", "https://whatsapp.net.evil.com/", "https://evil.com/@mmg.whatsapp.net", "https://a@mmg.whatsapp.net/"] {
            assert!(!allowed(bad), "{bad}");
        }
    }
    #[test]
    fn trozos_a_disco_y_nombres_libres() {
        let dir = std::env::temp_dir().join(format!("fw-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(append(&dir, 7, "aG9sYQ==").unwrap(), 4);
        assert_eq!(append(&dir, 7, "aG9sYQ==").unwrap(), 8);
        assert_eq!(fs::read(upload_path(&dir, 7)).unwrap(), b"holahola");
        fs::write(dir.join("a.txt"), "x").unwrap();
        assert_eq!(free_name(&dir, "a.txt"), dir.join("a (1).txt"));
        sweep(&dir, Duration::ZERO);
        assert!(!upload_path(&dir, 7).exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn presupuesto_de_resultados_tiene_limite_agregado() {
        assert!(result_budget_allows(0, 0, 64usize << 20));
        assert!(result_budget_allows(1, 64usize << 20, 32usize << 20));
        assert!(!result_budget_allows(2, 96usize << 20, 1));
        assert!(!result_budget_allows(MAX_RESULT_ITEMS, 0, 1));
        assert!(!result_budget_allows(0, 0, MAX_RESULT_BYTES + 1));
    }

    #[test]
    fn respuestas_http_comparten_presupuesto_de_concurrencia() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let cancel = AtomicBool::new(false);
        let mut held = Vec::new();
        for _ in 0..HTTP_SLOTS {
            held.push(HttpSlot::wait(&cancel).expect("slot HTTP disponible"));
        }

        // Si HttpSlot::wait bloquea hasta cancelar, este hilo evita el cuelgue en CI.
        std::thread::scope(|s| {
            let handle = s.spawn(|| HttpSlot::wait(&cancel));
            std::thread::sleep(Duration::from_millis(200));
            cancel.store(true, Ordering::SeqCst);
            let res = handle.join().expect("hilo de espera");
            assert!(res.is_none());
        });

        cancel.store(false, Ordering::SeqCst);
        drop(held.pop());
        assert!(HttpSlot::wait(&cancel).is_some());
    }

    #[test]
    fn tareas_pendientes_estan_acotadas() {
        let mut held = Vec::new();
        for _ in 0..MAX_PENDING_TASKS { held.push(PendingTask::acquire().expect("slot disponible")); }
        assert!(PendingTask::acquire().is_none());
        drop(held);
        assert!(PendingTask::acquire().is_some());
    }

    #[test]
    fn como_mucho_tres_transferencias() {
        let no = AtomicBool::new(false);
        let held: Vec<_> = (0..SLOTS).map(|_| Slot::wait(&no).unwrap()).collect();
        assert!(Slot::wait(&AtomicBool::new(true)).is_none());
        drop(held);
        assert!(Slot::wait(&no).is_some());
    }
}
