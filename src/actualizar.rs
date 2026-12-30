//! Actualizaciones desde GitHub. `version.txt` dice la versión, la huella del instalador y una
//! firma: solo se acepta lo firmado con la clave de quien hace Oxido.

use std::path::Path;
use windows::core::{w, Error, Result, HSTRING};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::*;

/// «usuario/repositorio» de GitHub; vacío mientras no haya dónde buscar.
const REPO: &str = include_str!("../repositorio.txt");
/// Parte pública de la firma, en hexadecimal.
const KEY: &str = include_str!("../clave_publica.txt");
const FILE: &str = "Instalar-Oxido.exe";
/// Solo en las compilaciones de prueba: otro servidor.
const TEST: Option<&str> = option_env!("OXIDO_SERVIDOR_PRUEBA");

#[derive(Clone, Debug, PartialEq)]
pub struct New {
    pub version: String,
    hash: [u8; 32],
    /// Resumen de una línea de `novedades.txt`; vacío si la versión no lo trae. No va firmado: solo
    /// se enseña, nunca decide nada.
    pub notes: String,
}

fn fail(msg: &str) -> Error {
    Error::new(E_FAIL, msg)
}

/// Si esta copia sabe dónde buscar.
pub fn enabled() -> bool {
    TEST.is_some() || !REPO.trim().is_empty()
}

fn url(path: &str) -> String {
    match TEST {
        Some(t) => format!("{t}/{}", path.rsplit('/').next().unwrap()),
        None => format!("https://github.com/{}/releases/{path}", REPO.trim()),
    }
}

fn hex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim().as_bytes();
    if s.len() % 2 != 0 {
        return None;
    }
    s.chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn new(h: *mut core::ffi::c_void) -> Result<Handle> {
        if h.is_null() { Err(Error::from_win32()) } else { Ok(Handle(h)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn get(url: &str, max: usize) -> Result<Vec<u8>> {
    let (secure, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(r), _) => (true, r),
        (_, Some(r)) => (false, r),
        _ => return Err(fail("Dirección no válida")),
    };
    let (host, path) = rest.split_once('/').ok_or_else(|| fail("Dirección no válida"))?;
    let (name, port) = match host.split_once(':') {
        Some((n, p)) => (n, p.parse().map_err(|_| fail("Dirección no válida"))?),
        None => (host, if secure { 443 } else { 80 }),
    };
    unsafe {
        let s = Handle::new(WinHttpOpen(w!("Oxido"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0))?;
        WinHttpSetTimeouts(s.0, 8000, 8000, 15000, 15000)?;
        let c = Handle::new(WinHttpConnect(s.0, &HSTRING::from(name), port, 0))?;
        let flags = if secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let r = Handle::new(WinHttpOpenRequest(c.0, w!("GET"), &HSTRING::from(format!("/{path}")), None, None, std::ptr::null(), flags))?;
        // Windows no trae texto para estos errores.
        WinHttpSendRequest(r.0, None, None, 0, 0, 0)
            .and_then(|_| WinHttpReceiveResponse(r.0, std::ptr::null_mut()))
            .map_err(|e| fail(&format!("sin conexión con el servidor ({:08X})", e.code().0)))?;
        let (mut code, mut n) = (0u32, 4u32);
        WinHttpQueryHeaders(
            r.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, None, Some(&mut code as *mut _ as _), &mut n, std::ptr::null_mut(),
        )?;
        if code != 200 {
            return Err(fail(&format!("El servidor respondió {code}")));
        }
        let (mut out, mut buf) = (Vec::new(), vec![0u8; 65536]);
        loop {
            let mut n = 0;
            WinHttpReadData(r.0, buf.as_mut_ptr() as _, buf.len() as u32, &mut n)?;
            if n == 0 {
                return Ok(out);
            }
            out.extend(&buf[..n as usize]);
            if out.len() > max {
                return Err(fail("El archivo es demasiado grande"));
            }
        }
    }
}

fn sha256(data: &[u8]) -> Result<[u8; 32]> {
    let mut h = [0; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut h).ok()? };
    Ok(h)
}

fn signed(text: &str, signature: &[u8], key: &[u8]) -> Result<()> {
    if key.len() != 64 || signature.len() != 64 {
        return Err(fail("La firma no es válida"));
    }
    // Cabecera de Windows para una clave pública P-256: «ECS1» y 32 bytes por coordenada.
    let mut blob = b"ECS1\x20\0\0\0".to_vec();
    blob.extend(key);
    let hash = sha256(text.as_bytes())?;
    unsafe {
        let (mut alg, mut k) = (BCRYPT_ALG_HANDLE::default(), BCRYPT_KEY_HANDLE::default());
        BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_ECDSA_P256_ALGORITHM, None, Default::default()).ok()?;
        let r = BCryptImportKeyPair(alg, None, BCRYPT_ECCPUBLIC_BLOB, &mut k, &blob, 0).ok().and_then(|_| {
            let r = BCryptVerifySignature(k, None, &hash, signature, Default::default()).ok();
            let _ = BCryptDestroyKey(k);
            r
        });
        let _ = BCryptCloseAlgorithmProvider(alg, 0);
        r.map_err(|_| fail("La firma no es válida"))
    }
}

fn numbers(v: &str) -> Option<[u32; 3]> {
    let mut p = v.split('.').map(|x| x.parse().ok());
    let r = [p.next()??, p.next()??, p.next()??];
    p.next().is_none().then_some(r)
}

/// Lee `version.txt`: versión, huella, firma para las copias de cuando se llamaba Grabador (hasta la
/// 0.7.1) y firma, una por línea. `None` si no es más nueva.
fn read(text: &str, now: &str, key: &[u8]) -> Result<Option<New>> {
    let bad = || fail("La información de la versión no se entiende");
    let mut l = text.lines().map(str::trim);
    let (version, hash, sign) = (l.next().ok_or_else(bad)?, l.next().ok_or_else(bad)?, l.nth(1).ok_or_else(bad)?);
    let new = numbers(version).ok_or_else(bad)?;
    signed(&format!("Oxido {version} {hash}"), &hex(sign).ok_or_else(bad)?, key)?;
    if new <= numbers(now).ok_or_else(bad)? {
        return Ok(None);
    }
    let hash = hex(hash).and_then(|h| h.try_into().ok()).ok_or_else(bad)?;
    Ok(Some(New { version: version.into(), hash, notes: String::new() }))
}

/// Si la versión `a` es más nueva que `b`. Lo que no se entienda no es más nuevo.
pub fn newer(a: &str, b: &str) -> bool {
    matches!((numbers(a), numbers(b)), (Some(a), Some(b)) if a > b)
}

/// La primera línea con texto, sin caracteres raros y corta: cabe en la franja de la ventana.
fn summary(text: &str) -> String {
    let line = text.trim_start_matches('\u{feff}').lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let clean: String = line.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() > 120 {
        clean.chars().take(119).collect::<String>().trim_end().to_string() + "…"
    } else {
        clean
    }
}

pub fn check() -> Result<Option<New>> {
    let text = get(&url("latest/download/version.txt"), 4096)?;
    let mut new = read(&String::from_utf8_lossy(&text), env!("CARGO_PKG_VERSION"), &hex(KEY).unwrap_or_default())?;
    // Opcional: si no está o falla, el aviso sale igual.
    if let Some(n) = new.as_mut() {
        if let Ok(t) = get(&url(&format!("download/v{}/novedades.txt", n.version)), 4096) {
            n.notes = summary(&String::from_utf8_lossy(&t));
        }
    }
    Ok(new)
}

/// Descarga la versión nueva, comprueba que es la firmada y la pone en lugar de `exe`.
pub fn apply(new: &New, exe: &Path) -> Result<()> {
    let data = get(&url(&format!("download/v{}/{FILE}", new.version)), 30 << 20)?;
    if sha256(&data)? != new.hash {
        return Err(fail("Lo descargado no coincide con la firma; no se ha tocado nada"));
    }
    crate::instalar::swap(exe, |to| std::fs::write(to, &data))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Clave solo para estas pruebas; su parte privada no se guardó.
    const LINES: &str = include_str!("../pruebas/version_firmada.txt");

    #[test]
    fn firma_y_version() {
        let (key, text) = LINES.split_once('\n').unwrap();
        let key = hex(key).unwrap();
        assert_eq!(read(text, "0.4.0", &key).unwrap().unwrap().version, "1.2.3");
        assert!(read(text, "1.2.3", &key).unwrap().is_none());
        assert!(read(text, "1.10.0", &key).unwrap().is_none());
        // Cualquier cambio la invalida.
        assert!(read(&text.replacen("1.2.3", "1.2.4", 1), "0.4.0", &key).is_err());
        assert!(read(&text.replacen("ab", "ac", 1), "0.4.0", &key).is_err());
        assert!(read(text, "0.4.0", &hex(KEY).unwrap()).is_err());
        assert!(read("1.2.3\n", "0.4.0", &key).is_err());
        assert!(read("", "0.4.0", &key).is_err());
    }

    #[test]
    fn versiones() {
        assert!(numbers("0.10.0") > numbers("0.9.9"));
        assert_eq!(numbers("1.2"), None);
        assert_eq!(numbers("1.2.3.4"), None);
        assert_eq!(numbers("v1.2.3"), None);
        assert!(newer("0.10.0", "0.9.1"));
        assert!(!newer("0.9.1", "0.9.1"));
        assert!(!newer("0.9.1", "0.10.0"));
        assert!(!newer("0.10.0", ""));
    }

    #[test]
    fn resumen() {
        assert_eq!(summary("\u{feff}\n  Avisos nuevos\r\nSegunda línea\n"), "Avisos nuevos");
        assert_eq!(summary("a\u{7}b"), "ab");
        assert_eq!(summary(""), "");
        let long = summary(&"x".repeat(300));
        assert_eq!(long.chars().count(), 120);
        assert!(long.ends_with('…'));
    }
}
