//! Decide cuándo se puede grabar la imagen: solo si el juego elegido está delante y llena la pantalla.
//! Solo consulta la posición de las ventanas; no abre el proceso del juego ni le envía nada.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Cada proceso, sin abrir ninguno: (número, padre, ejecutable).
fn processes() -> Vec<(u32, u32, String)> {
    let mut v = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return v };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            v.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    v
}

pub fn process_names() -> HashMap<u32, String> {
    processes().into_iter().map(|p| (p.0, p.2)).collect()
}

/// El proceso principal de un programa. Los navegadores y Discord suenan desde un proceso hijo.
pub fn main_process(exe: &str) -> Option<u32> {
    let all = processes();
    let mine = roots(&all, exe);
    if mine.len() > 1 {
        // Abierto varias veces: el que tiene la ventana.
        if let Some(pid) = window_of(exe).map(|h| unsafe { pid_of(h) }).filter(|p| mine.contains(p)) {
            return Some(pid);
        }
    }
    mine.first().copied()
}

fn roots(all: &[(u32, u32, String)], exe: &str) -> Vec<u32> {
    let same = |pid: u32| all.iter().any(|p| p.0 == pid && p.2.eq_ignore_ascii_case(exe));
    all.iter().filter(|p| p.2.eq_ignore_ascii_case(exe) && !same(p.1)).map(|p| p.0).collect()
}
unsafe fn pid_of(h: HWND) -> u32 {
    let mut pid = 0;
    GetWindowThreadProcessId(h, Some(&mut pid));
    pid
}

unsafe fn shown(h: HWND) -> bool {
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
    IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && cloaked == 0
}

/// Programas con ventana abierta: (título, ejecutable), sin repetir ejecutable.
pub fn list_apps() -> Vec<(String, String)> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let v = &mut *(l.0 as *mut Vec<(u32, String)>);
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
        if IsWindowVisible(h).as_bool() && cloaked == 0 {
            let mut t = [0u16; 200];
            let n = GetWindowTextW(h, &mut t) as usize;
            if n > 0 {
                v.push((pid_of(h), String::from_utf16_lossy(&t[..n]).trim().to_string()));
            }
        }
        true.into()
    }
    let mut v: Vec<(u32, String)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    let names = process_names();
    let mut out: Vec<(String, String)> = Vec::new();
    for (pid, title) in v {
        let Some(exe) = names.get(&pid) else { continue };
        let hidden = ["explorer.exe", "textinputhost.exe", "applicationframehost.exe", "nvidia overlay.exe"];
        if pid != std::process::id()
            && !hidden.contains(&exe.to_lowercase().as_str())
            && !out.iter().any(|(_, e)| e.eq_ignore_ascii_case(exe))
        {
            out.push((title, exe.clone()));
        }
    }
    out
}

/// La ventana más grande de un programa, aunque esté tapada o minimizada.
pub fn window_of(exe: &str) -> Option<HWND> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let v = &mut *(l.0 as *mut Vec<(u32, HWND, i64)>);
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
        if IsWindowVisible(h).as_bool() && cloaked == 0 {
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            v.push((pid_of(h), h, (r.right - r.left) as i64 * (r.bottom - r.top) as i64));
        }
        true.into()
    }
    let mut v: Vec<(u32, HWND, i64)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    let names = process_names();
    v.retain(|w| names.get(&w.0).is_some_and(|n| n.eq_ignore_ascii_case(exe)));
    v.into_iter().max_by_key(|w| w.2).map(|w| w.1)
}

fn contains(a: &RECT, b: &RECT) -> bool {
    a.left <= b.left && a.top <= b.top && a.right >= b.right && a.bottom >= b.bottom
}

/// Si `b` tapa al menos la cuarta parte de `a`. Un aviso pequeño no corta la grabación.
fn covers_much(a: &RECT, b: &RECT) -> bool {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0) as i64;
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0) as i64;
    w * h * 4 >= (a.right - a.left) as i64 * (a.bottom - a.top) as i64
}

unsafe fn owned_by(mut h: HWND, owner: HWND) -> bool {
    for _ in 0..8 {
        match GetWindow(h, GW_OWNER) {
            Ok(o) if o == owner => return true,
            Ok(o) => h = o,
            Err(_) => return false,
        }
    }
    false
}

/// `Ok` con la ventana del juego si se puede grabar; si no, el motivo.
unsafe fn check(exe: &str, known: &mut (u32, bool)) -> Result<HWND, String> {
    // El juego puede haber cambiado la resolución de la pantalla.
    let screen = &RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) };
    let label = exe.strip_suffix(".exe").unwrap_or(exe).split('-').next().unwrap_or(exe).to_string();
    let game = GetForegroundWindow();
    if game.0.is_null() {
        return Err(format!("esperando a {label}"));
    }
    let pid = pid_of(game);
    if known.0 != pid {
        *known = (pid, process_names().get(&pid).is_some_and(|n| n.eq_ignore_ascii_case(exe)));
    }
    if !known.1 {
        return Err(format!("esperando a que {label} esté delante"));
    }
    let mut r = RECT::default();
    if !shown(game) || GetWindowRect(game, &mut r).is_err() || !contains(&r, screen) {
        return Err(format!("{label} no está en pantalla completa"));
    }
    let mut above = GetWindow(game, GW_HWNDPREV);
    let mut left = 2000;
    while let Ok(o) = above {
        let ex = GetWindowLongW(o, GWL_EXSTYLE) as u32;
        let through = ex & WS_EX_TRANSPARENT.0 != 0 && ex & WS_EX_LAYERED.0 != 0;
        let mut q = RECT::default();
        if !through && shown(o) && GetWindowRect(o, &mut q).is_ok() && covers_much(screen, &q) && !owned_by(o, game) {
            let who = process_names().remove(&pid_of(o)).unwrap_or_default();
            return Err(format!("hay una ventana encima: {who}"));
        }
        left -= 1;
        if left == 0 {
            break;
        }
        above = GetWindow(o, GW_HWNDPREV);
    }
    Ok(game)
}

/// Vigila un juego, que puede cambiar en marcha. Cada juego pedido tiene su número: así nunca vale
/// para uno lo que se comprobó para otro.
#[derive(Default)]
pub struct Gate {
    want: Mutex<(u64, String)>,
    /// Número del juego que está delante; 0, ninguno.
    open: AtomicU64,
}

impl Gate {
    /// Pasa a vigilar `exe` (vacío: nada) y devuelve su número.
    pub fn set(&self, exe: &str) -> u64 {
        let mut w = self.want.lock().unwrap();
        *w = (w.0 + 1, exe.into());
        w.0
    }

    pub fn is_open(&self, id: u64) -> bool {
        id != 0 && self.open.load(Ordering::SeqCst) == id
    }

    /// Lo comprueba otra vez en este momento.
    pub fn confirm(&self, id: u64) -> bool {
        let exe = self.want.lock().unwrap().1.clone();
        self.is_open(id) && unsafe { check(&exe, &mut (0, false)).is_ok() }
    }

    /// Se mantiene al día hasta que `stop`. Qué ventana está delante se mira cada 16 ms; el resto,
    /// cada 40 ms.
    pub fn watch(&self, reason: &Mutex<String>, stop: &AtomicBool) {
        let mut want = (0, String::new());
        let mut known = (0, false);
        let mut game: Option<HWND> = None;
        let long_ago = Instant::now() - Duration::from_secs(1);
        let mut last = long_ago;
        while !stop.load(Ordering::Relaxed) {
            {
                let w = self.want.lock().unwrap();
                if w.0 != want.0 {
                    want = w.clone();
                    (known, game, last) = ((0, false), None, long_ago);
                }
            }
            unsafe {
                let lost = game.is_some_and(|g| GetForegroundWindow() != g);
                if lost {
                    self.open.store(0, Ordering::SeqCst);
                }
                if lost || last.elapsed() >= Duration::from_millis(40) {
                    last = Instant::now();
                    let r = if want.1.is_empty() { Err(String::new()) } else { check(&want.1, &mut known) };
                    self.open.store(if r.is_ok() { want.0 } else { 0 }, Ordering::SeqCst);
                    let text = r.as_ref().err().cloned().unwrap_or_default();
                    let mut old = reason.lock().unwrap();
                    if *old != text {
                        *old = text;
                    }
                    game = r.ok();
                }
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };

    #[test]
    fn pantalla_completa() {
        assert!(contains(&S, &S));
        assert!(contains(&RECT { left: -8, top: -8, right: 1928, bottom: 1088 }, &S));
        assert!(!contains(&RECT { left: 0, top: 0, right: 1920, bottom: 1040 }, &S));
    }

    #[test]
    fn proceso_principal() {
        let p = |a, b, n: &str| (a, b, n.to_string());
        let all = [p(1, 0, "explorer.exe"), p(9, 7, "chrome.exe"), p(7, 1, "Chrome.exe"), p(8, 7, "chrome.exe"), p(20, 1, "chrome.exe")];
        assert_eq!(roots(&all, "chrome.exe"), [7, 20]);
        assert!(roots(&all, "otro.exe").is_empty());
    }

    #[test]
    fn solo_corta_lo_grande() {
        let toast = RECT { left: 1540, top: 900, right: 1904, bottom: 1020 };
        let app = RECT { left: 300, top: 100, right: 1500, bottom: 900 };
        let other_monitor = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert!(!covers_much(&S, &toast));
        assert!(covers_much(&S, &app));
        assert!(!covers_much(&S, &other_monitor));
    }
}
