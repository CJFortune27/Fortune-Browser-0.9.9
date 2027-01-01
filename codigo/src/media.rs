//! Descifrado de medios de WhatsApp en streaming: RAM constante sin importar el tamaño.
//! Esquema: HKDF-SHA256(mediaKey, info) -> iv(16) | clave AES(32) | clave MAC(32);
//! archivo = AES-256-CBC(PKCS7) || HMAC-SHA256(iv || cifrado)[..10].
use aes::cipher::{generic_array::GenericArray, BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

const TAG: usize = 10;

fn info(kind: &str) -> Option<&'static [u8]> {
    Some(match kind {
        "image" | "sticker" => b"WhatsApp Image Keys",
        "video" => b"WhatsApp Video Keys",
        "audio" => b"WhatsApp Audio Keys",
        "document" => b"WhatsApp Document Keys",
        _ => return None,
    })
}

/// Lee `enc` por bloques y escribe el texto claro en `out`.
/// Si devuelve error, el llamador debe descartar todo lo escrito.
pub fn decrypt(
    mut enc: impl Read,
    mut out: impl Write,
    kind: &str,
    key: &[u8],
    enc_sha: &[u8],
    sha: &[u8],
) -> Result<u64, &'static str> {
    let mut okm = [0u8; 112];
    hkdf::Hkdf::<Sha256>::new(None, key)
        .expand(info(kind).ok_or("tipo de medio desconocido")?, &mut okm)
        .map_err(|_| "clave no válida")?;
    let mut cbc = cbc::Decryptor::<aes::Aes256>::new(
        GenericArray::from_slice(&okm[16..48]),
        GenericArray::from_slice(&okm[..16]),
    );
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&okm[48..80]).map_err(|_| "clave MAC")?;
    mac.update(&okm[..16]);
    let (mut all, mut plain) = (Sha256::new(), Sha256::new());
    let mut buf = vec![0u8; 64 * 1024];
    let mut pending: Vec<u8> = Vec::with_capacity(buf.len() + 64);
    let mut total = 0u64;
    loop {
        let n = enc.read(&mut buf).map_err(|_| "lectura")?;
        if n == 0 {
            break;
        }
        all.update(&buf[..n]);
        pending.extend_from_slice(&buf[..n]);
        // Se retienen la etiqueta y al menos un bloque (puede llevar el relleno).
        let ready = pending.len().saturating_sub(TAG + 1) / 16 * 16;
        if ready > 0 {
            mac.update(&pending[..ready]);
            for block in pending[..ready].chunks_exact_mut(16) {
                cbc.decrypt_block_mut(GenericArray::from_mut_slice(block));
            }
            plain.update(&pending[..ready]);
            out.write_all(&pending[..ready]).map_err(|_| "no se pudo escribir (¿disco lleno?)")?;
            total += ready as u64;
            pending.drain(..ready);
        }
    }
    if pending.len() != 16 + TAG {
        return Err("archivo incompleto");
    }
    let tag = pending.split_off(16);
    mac.update(&pending);
    mac.verify_truncated_left(&tag).map_err(|_| "la firma del archivo no coincide")?;
    if !enc_sha.is_empty() && all.finalize().as_slice() != enc_sha {
        return Err("el archivo descargado está dañado");
    }
    cbc.decrypt_block_mut(GenericArray::from_mut_slice(&mut pending));
    let pad = pending[15] as usize;
    if pad == 0 || pad > 16 || pending[16 - pad..].iter().any(|&b| b as usize != pad) {
        return Err("relleno no válido");
    }
    pending.truncate(16 - pad);
    plain.update(&pending);
    out.write_all(&pending).map_err(|_| "no se pudo escribir (¿disco lleno?)")?;
    total += pending.len() as u64;
    if !sha.is_empty() && plain.finalize().as_slice() != sha {
        return Err("el contenido no coincide con su huella");
    }
    Ok(total)
}

/// Nombre seguro para Windows: sin rutas, sin dispositivos reservados y con longitud acotada.
pub fn safe_name(name: &str) -> String {
    let mut clean: String = name
        .chars()
        // U+202E y compañía disfrazan la extensión real de un archivo.
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    clean = clean.trim().trim_matches('.').trim().to_string();
    if clean.chars().count() > 150 {
        let ext = clean.rsplit_once('.').map(|(_, e)| e).filter(|e| e.len() <= 12).map(|e| format!(".{e}")).unwrap_or_default();
        clean = clean.chars().take(140).collect::<String>() + &ext;
    }
    let stem = clean.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    if device {
        clean.insert(0, '_');
    }
    if clean.is_empty() { "archivo".into() } else { clean }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hex(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }

    /// Vectores generados con `encryptMediaStream` del bridge oficial 0.28.3
    /// (web/tools/make-vectors.mjs): es una prueba de interoperabilidad real.
    #[test]
    fn descifra_lo_que_cifra_el_bridge_oficial() {
        let text = include_str!("../testdata/media-vectors.json");
        let cases: serde_json::Value = serde_json::from_str(text).unwrap();
        for c in cases.as_array().unwrap() {
            let get = |k: &str| hex(c[k].as_str().unwrap());
            let (kind, cipher, plain) = (c["type"].as_str().unwrap(), get("cipher"), get("plain"));
            let mut out = Vec::new();
            let n = decrypt(&cipher[..], &mut out, kind, &get("key"), &get("enc"), &get("sha")).unwrap();
            assert_eq!(out, plain, "{kind} {}", plain.len());
            assert_eq!(n as usize, plain.len());
            let mut bad = cipher.clone();
            bad[0] ^= 1;
            assert!(decrypt(&bad[..], &mut Vec::new(), kind, &get("key"), &get("enc"), &get("sha")).is_err());
            assert!(decrypt(&cipher[..cipher.len() - 1], &mut Vec::new(), kind, &get("key"), &get("enc"), &get("sha")).is_err());
        }
    }

    #[test]
    fn nombres_peligrosos_quedan_neutralizados() {
        assert_eq!(safe_name("..\\..\\a.exe"), "_.._a.exe");
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_name("factura\u{202e}fdp.exe"), "facturafdp.exe");
        assert_eq!(safe_name("..."), "archivo");
        assert!(safe_name(&("x".repeat(400) + ".pdf")).ends_with(".pdf"));
    }
}
