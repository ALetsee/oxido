//! Prueba la vista en vivo en la pantalla de verdad, unos segundos y sin quitar el foco al terminar.
//! prueba_vista.exe <carpeta con una copia de oxido.exe>
//! Hace de juego (una ventana tapada por el Oxido) y de escritorio (una marca en la esquina).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::time::{Duration, Instant};
use windows::core::{w, Interface, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static GAME: AtomicU32 = AtomicU32::new(0x0000FF);
static MARK: AtomicU32 = AtomicU32::new(0xFF00FF);

extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if m == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let c = if GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 { &MARK } else { &GAME };
            let b = CreateSolidBrush(COLORREF(c.load(SeqCst)));
            FillRect(dc, &ps.rcPaint, b);
            let _ = DeleteObject(b);
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        DefWindowProcW(h, m, wp, lp)
    }
}

/// Windows solo cede el primer plano a quien acaba de recibir una tecla: se pulsa Alt.
unsafe fn to_front(h: HWND) {
    keybd_event(0x12, 0, KEYBD_EVENT_FLAGS(0), 0);
    let _ = SetForegroundWindow(h);
    keybd_event(0x12, 0, KEYEVENTF_KEYUP, 0);
}

fn wait(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// Ocupa la captura de pantalla: Windows solo admite unas pocas a la vez.
unsafe fn hold(ms: u64) {
    let f: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
    let a = f.EnumAdapters1(0).unwrap();
    let out: IDXGIOutput1 = a.EnumOutputs(0).unwrap().cast().unwrap();
    let mut dev = None;
    D3D11CreateDevice(&a, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), None, D3D11_SDK_VERSION, Some(&mut dev), None, None).unwrap();
    let _dup = out.DuplicateOutput(dev.as_ref().unwrap());
    wait(ms);
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if std::env::args().nth(1).as_deref() == Some("ocupar") {
            return hold(std::env::args().nth(2).unwrap().parse().unwrap());
        }
        let dir = PathBuf::from(std::env::args().nth(1).expect("carpeta"));
        let before = GetForegroundWindow();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: w!("PruebaVista"), ..Default::default() });
            let make = |ex, x, y, w, h| {
                CreateWindowExW(ex | WS_EX_NOACTIVATE, w!("PruebaVista"), w!("Juego de prueba"), WS_POPUP, x, y, w, h, None, None, HINSTANCE::default(), None).unwrap()
            };
            let game = make(WINDOW_EX_STYLE(0), 700, 300, 640, 360);
            let mark = make(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, 0, 0, 160, 160);
            for h in [game, mark] {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            tx.send((game.0 as isize, mark.0 as isize)).unwrap();
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                DispatchMessageW(&m);
            }
        });
        let (game, mark) = rx.recv().map(|(a, b)| (HWND(a as _), HWND(b as _))).unwrap();
        std::env::set_var("OXIDO_ZONAS", &dir);
        let mut child = std::process::Command::new(dir.join("oxido.exe")).spawn().unwrap();
        let t = Instant::now();
        let mut h = HWND::default();
        while h.0.is_null() && t.elapsed().as_secs() < 5 {
            wait(50);
            h = FindWindowW(w!("OxidoLigero"), None).ok().filter(|h| IsWindowVisible(*h).as_bool()).unwrap_or_default();
        }
        let _ = SetWindowPos(h, None, 350, 120, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
        to_front(h);
        wait(900);
        println!("delante: {}", GetForegroundWindow() == h);
        if GetForegroundWindow() != h {
            // Lo que se mida no valdría.
            let _ = child.kill();
            return;
        }
        let view = FindWindowExW(h, None, w!("OxidoVista"), None).unwrap();
        let mut r = RECT::default();
        GetWindowRect(view, &mut r).unwrap();
        let screen = GetDC(None);
        // En la escena de escritorio, la marca sale reducida en la esquina de la vista.
        let k = GetSystemMetrics(SM_CXSCREEN) as f32 / (r.right - r.left) as f32;
        let corner = (r.left + (80.0 / k) as i32, r.top + (80.0 / k) as i32);
        let center = ((r.left + r.right) / 2, r.top + (r.bottom - r.top) / 4);
        let near = |c: u32, at: (i32, i32)| {
            let p = GetPixel(screen, at.0, at.1).0;
            (0..3).all(|i| ((p >> (i * 8) & 0xFF) as i32 - (c >> (i * 8) & 0xFF) as i32).abs() < 40)
        };
        let until = |c: u32, at, ms: u128| -> Option<u128> {
            let t = Instant::now();
            while t.elapsed().as_millis() < ms {
                if near(c, at) {
                    return Some(t.elapsed().as_millis());
                }
            }
            None
        };
        let click = |name: &str| {
            let z = std::fs::read_to_string(dir.join("zonas0.txt")).unwrap_or_default();
            let Some(l) = z.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')) else { return println!("sin {name}") };
            let (x, y) = l.split_once(' ').unwrap();
            let at = LPARAM(y.parse::<isize>().unwrap() << 16 | x.parse::<isize>().unwrap());
            PostMessageW(h, WM_LBUTTONDOWN, WPARAM(1), at).unwrap();
            PostMessageW(h, WM_LBUTTONUP, WPARAM(0), at).unwrap();
        };
        let paint = |c: &AtomicU32, w: HWND, v: u32| {
            c.store(v, SeqCst);
            let _ = InvalidateRect(w, None, false);
        };
        let delays = |c: &AtomicU32, w: HWND, at| {
            let mut v = Vec::new();
            for i in 0..12 {
                let color = [0x00FF00, 0xFF0000, 0x0000FF][i % 3];
                paint(c, w, color);
                v.push(until(color, at, 1000));
                wait(90 + i as u64 * 7);
            }
            v
        };

        // Si otra ventana se pone delante, lo que se mida no vale.
        let front = |when: &str| {
            let f = GetForegroundWindow();
            let mut c = [0u16; 64];
            let n = GetClassNameW(f, &mut c) as usize;
            let z = std::fs::read_to_string(dir.join("zonas0.txt")).unwrap_or_default();
            println!("    [{when}] delante={} ({}) mensaje={:?}", f == h, String::from_utf16_lossy(&c[..n]), z.lines().last());
        };
        println!("juego tapado, en vivo: {:?} ms", until(GAME.load(SeqCst), center, 1500));
        println!("  retrasos: {:?}", delays(&GAME, game, center));
        let _ = ShowWindow(game, SW_SHOWMINNOACTIVE);
        wait(500);
        println!("  minimizado deja de verse: {}", !near(GAME.load(SeqCst), center));
        let _ = ShowWindow(game, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(game, h, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        front("tras restaurar");
        println!("  al volver: {:?} ms", until(GAME.load(SeqCst), center, 2500));

        let short = std::env::args().nth(2).is_some();
        for _ in 0..if short { 6 } else { 3 } {
            to_front(h);
            click("Scene(1)");
            println!("cambio a Escritorio: {:?} ms", until(MARK.load(SeqCst), corner, 4000));
            front("escritorio");
            wait(400);
            click("Scene(0)");
            wait(700);
        }
        if short {
            // Volver del juego a pantalla completa a la escena de escritorio.
            click("Scene(1)");
            wait(600);
            let (w, hh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            for i in 0..4 {
                let _ = SetWindowPos(game, HWND_TOP, 0, 0, w, hh, SWP_NOACTIVATE);
                to_front(game);
                wait(1100 + i * 130);
                // Color nuevo: así no vale una imagen vieja.
                paint(&MARK, mark, [0x00FF00, 0xFF00FF][i as usize % 2]);
                wait(50);
                to_front(h);
                println!("volver del juego: {:?} ms", until(MARK.load(SeqCst), corner, 3000));
                wait(200);
            }
            PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
            wait(1000);
            let _ = child.kill();
            to_front(before);
            return;
        }
        click("Scene(1)");
        wait(1200);
        println!("  retrasos: {:?}", delays(&MARK, mark, corner));

        // Clic derecho sobre la imagen: menú de una línea.
        let right = || {
            PostMessageW(view, WM_RBUTTONUP, WPARAM(0), LPARAM(50 << 16 | 50)).unwrap();
            wait(300);
            if FindWindowW(w!("#32768"), None).is_ok_and(|m| IsWindowVisible(m).as_bool()) {
                PostMessageW(h, WM_KEYDOWN, WPARAM(0x28), LPARAM(1)).unwrap();
                wait(60);
                PostMessageW(h, WM_KEYDOWN, WPARAM(0x0D), LPARAM(1)).unwrap();
            }
            wait(500);
        };
        right();
        println!("clic derecho la quita: {}", !near(MARK.load(SeqCst), corner));
        right();
        println!("clic derecho la pone: {:?} ms", until(MARK.load(SeqCst), corner, 2000));

        // Con la captura ocupada por otros al cambiar: debe aparecer en cuanto quede libre.
        paint(&MARK, mark, 0xFF00FF);
        to_front(h);
        click("Scene(0)");
        wait(600);
        let me = std::env::current_exe().unwrap();
        let busy: Vec<_> = (0..6).map(|_| std::process::Command::new(&me).args(["ocupar", "2500"]).spawn().unwrap()).collect();
        wait(900);
        click("Scene(1)");
        println!("con la captura ocupada: {:?} ms", until(MARK.load(SeqCst), corner, 6000));
        for mut b in busy {
            let _ = b.wait();
        }

        // Gasto con cada escena a la vista.
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, child.id()).unwrap();
        for i in [0, 1] {
            click(&format!("Scene({i})"));
            wait(1000);
            let used = || {
                let (mut c, mut e, mut k, mut u) = Default::default();
                GetProcessTimes(p, &mut c, &mut e, &mut k, &mut u).unwrap();
                let v = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
                v(k) + v(u)
            };
            let (a, t) = (used(), Instant::now());
            for n in 0..100 {
                paint(&GAME, game, n * 0x020202);
                wait(50);
            }
            println!("gasto en la escena {i}: {:.1} % de un nucleo", (used() - a) as f64 / 1e5 / t.elapsed().as_secs_f64());
        }
        PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        wait(1500);
        println!("cierra bien: {:?}", child.try_wait().unwrap().map(|c| c.success()));
        let _ = child.kill();
        to_front(before);
        let _ = HSTRING::new();
    }
}
