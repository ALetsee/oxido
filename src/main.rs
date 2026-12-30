#![windows_subsystem = "windows"]
//! Oxido ligero con el aspecto de OBS: escenas, fuentes, mezclador y vista previa.
//! Modo de prueba, sin ventana:
//!   oxido.exe --probar <segundos> <salida.mp4> [exe=juego.exe] [fps=120] [alto=720] [calidad=60 | mbps=24] [pausa=2-4] [nomic] [nopc] [app=programa.exe] [vista]
//!     [escenas=3:pantalla,6:negro,9:juego.exe] [fundido=300]

mod actualizar;
mod audio;
mod config;
mod gate;
mod instalar;
mod mp4;
mod remiendo;
mod timeline;
mod ui;
mod video;

use config::{Channel, Config, Scene, HEIGHTS, LIGHT, VALORANT};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use ui::{glyph, Act, Fonts, Painter, Skin, Zone, R};
use video::{record, Live, Look, Options, Stats, Target};
use windows::core::{w, Result, HSTRING, PCSTR, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_DONE: u32 = WM_APP + 1;
/// Terminó algo de las actualizaciones: `lParam` lleva un `Box<News>`.
const WM_NEWS: u32 = WM_APP + 2;
/// El ratón sobre el icono de junto al reloj.
const WM_TRAY: u32 = WM_APP + 3;
const WM_MOUSELEAVE: u32 = 0x02A3;
const KEY_REC: i32 = 1;
const KEY_PAUSE: i32 = 2;
/// Ctrl+Alt+F1 a F9: cada escena. Con números chocaría con AltGr, que escribe @ y #.
const KEY_SCENE: i32 = 10;
/// Escenas que caben a la vista en su panel.
const ROOM: usize = 6;
/// Altos y separaciones fijos de la ventana principal.
const TOP: f32 = 4.0;
const BAR_H: f32 = 44.0;
const DOCK_H: f32 = 236.0;
const STATUS_H: f32 = 28.0;
/// Reloj, disco, CPU y FPS: lo que cambia cada segundo en la barra de estado.
const FIGURES_W: f32 = 476.0;
const GAP: f32 = 4.0;
/// Franja de arriba cuando hay una versión nueva.
const BANNER_H: f32 = 40.0;
/// Icono de junto al reloj que solo está mientras se enseña el aviso de versión nueva.
const NOTE_ID: u32 = 2;
/// Temporizador que vuelve a buscar actualizaciones con el programa abierto.
const TIMER_UPDATES: usize = 3;
const EVERY: u32 = 6 * 3600 * 1000;
/// Lo que manda Windows al icono cuando se pulsa su aviso o este se va solo.
const NIN_BALLOONTIMEOUT: u32 = WM_USER + 4;
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;

/// Lo que cuenta el hilo de las actualizaciones.
enum News {
    /// Si lo pidió el usuario, se le contesta aunque no haya nada.
    Checked(Result<Option<actualizar::New>>, bool),
    Applied(Result<()>),
}

/// En qué punto está la actualización.
#[derive(Clone, PartialEq)]
enum Update {
    None,
    Found(actualizar::New),
    Loading(String),
    /// Ya instalada mientras se grababa: se verá al volver a abrir. No se busca más.
    Done(String),
}

struct Job {
    thread: JoinHandle<Result<Stats>>,
    path: PathBuf,
}

/// Algo que se quitó y se puede devolver.
enum Removed {
    Scene(usize, Scene),
    /// Escena, tipo de fuente y cómo estaba.
    Source(usize, usize, Scene),
}

/// Copia de la vista previa anterior, que se va aclarando encima de la nueva.
struct Overlay {
    hwnd: HWND,
    dc: HDC,
    bmp: HBITMAP,
    size: SIZE,
    ms: u32,
    born: Instant,
    started: Option<Instant>,
}

/// La ventana del juego en vivo dentro de la nuestra. La dibuja Windows, como las miniaturas de la
/// barra de tareas: aquí no se captura ni se copia nada.
struct Mirror {
    exe: String,
    src: HWND,
    /// 0 mientras el juego está minimizado: entonces no hay imagen.
    id: isize,
    rect: RECT,
}

struct App {
    mirror: Option<Mirror>,
    /// Última vez que se buscó la ventana del juego.
    looked: Option<Instant>,
    overlay: Option<Overlay>,
    /// Primera escena que se ve en la lista.
    scroll: usize,
    /// Lo último que se quitó, al final. Solo dura mientras el programa está abierto.
    removed: Vec<Removed>,
    cfg: Config,
    ini: PathBuf,
    /// Lo comparten la ventana y lo que esté en marcha: la grabación o la vista previa.
    live: Arc<Live>,
    job: Option<Job>,
    /// Vista previa y medidores mientras no se graba, y si incluye imagen.
    idle: Option<(JoinHandle<()>, bool)>,
    closing: bool,
    /// En 2do plano: sin ventana ni botón en la barra de tareas, solo el icono junto al reloj.
    tray: bool,
    /// Mensaje con el que Windows avisa de que la barra de tareas se ha vuelto a crear.
    taskbar: u32,
    main: HWND,
    view: HWND,
    settings: HWND,
    fonts: Fonts,
    zones: [Vec<Zone>; 2],
    hover: Option<Act>,
    pressed: Option<Act>,
    /// Cuadro para renombrar una escena.
    edit: Option<HWND>,
    source: usize,
    levels: [f32; 3],
    meters: Vec<(usize, RECT)>,
    /// Píxeles encendidos la última vez que se dibujó cada medidor.
    lit: [i32; 3],
    /// Último segundo del reloj, y último estado que enseñaron la barra y la vista previa.
    second: u64,
    shown: (u8, bool, String, bool, bool, bool),
    message: String,
    /// Disco, CPU y FPS, a la derecha de la barra de estado.
    figures: [String; 3],
    /// Bytes libres donde se guardan los vídeos.
    free: u64,
    update: Update,
    /// Resultado de «Buscar ahora», para Ajustes.
    checked: String,
    /// Hora, CPU usada y fotogramas en la última medida.
    sample: (Instant, u64, u64),
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// Nunca se debe llamar a Windows desde dentro si puede devolver un mensaje: volvería a entrar aquí.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> R {
    APP.with(|a| f(a.borrow_mut().as_mut().expect("iniciada")))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    instalar::me();
    if args.get(1).map(String::as_str) == Some("--probar") {
        probe(&args[2..]);
        return;
    }
    if args.get(1).map(String::as_str) == Some("--reparar") {
        let _ = std::fs::write(format!("{}.txt", args[2]), format!("{:?}", mp4::finish(args[2].as_ref())));
        return;
    }
    // Para probar las actualizaciones sin ventana.
    if args.get(1).map(String::as_str) == Some("--buscar") {
        let r = match actualizar::check() {
            Ok(Some(n)) => format!("{} {:?}", n.version, actualizar::apply(&n, instalar::me())),
            r => format!("{r:?}"),
        };
        let _ = std::fs::write(&args[2], r);
        return;
    }
    if args.get(1).map(String::as_str) == Some("--esperar") {
        if unsafe { instalar::after_update(args.get(2).and_then(|p| p.parse().ok()).unwrap_or(0)) } {
            return;
        }
    }
    let start = if args.get(1).map(String::as_str) == Some("--desinstalar") {
        instalar::uninstall
    } else if instalar::wanted() {
        instalar::install
    } else {
        gui
    };
    if let Err(e) = unsafe { start() } {
        // Las pruebas del instalador no enseñan nada.
        if std::env::var_os("OXIDO_PRUEBA").is_some() {
            std::process::exit(1);
        }
        unsafe { MessageBoxW(None, &HSTRING::from(e.message()), w!("Oxido"), MB_ICONERROR) };
    }
}

fn probe(a: &[String]) {
    let secs: f64 = a[0].parse().expect("segundos");
    let get = |k: &str| a.iter().find_map(|s| s.strip_prefix(k).and_then(|s| s.strip_prefix('=')));
    let opt = Options {
        fps: get("fps").map_or(120, |v| v.parse().expect("fps")),
        height: get("alto").map_or(0, |v| v.parse().expect("alto")),
        bitrate: get("mbps").map_or(24, |v| v.parse::<u32>().expect("mbps")) * 1_000_000,
        reserve: get("reserva").map_or(0, |v| v.parse::<u64>().expect("reserva") << 20),
        quality: get("calidad").map_or(if get("mbps").is_some() { 0 } else { 60 }, |v| v.parse().expect("calidad")),
    };
    let look = |s: &str| match s {
        "negro" => Look::Black,
        "" | "pantalla" => Look::Screen,
        e => Look::Game(e.into()),
    };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let live = Arc::new(Live::default());
    if a.iter().any(|s| s == "todos") {
        live.all_cores.store(true, Relaxed);
    }
    live.audio.on[0].store(!a.iter().any(|s| s == "nopc"), Relaxed);
    if let Some(app) = get("app") {
        *live.audio.id[2].lock().unwrap() = app.into();
        live.audio.on[2].store(true, Relaxed);
    }
    live.audio.on[1].store(!a.iter().any(|s| s == "nomic"), Relaxed);
    for v in &live.audio.volume {
        v.store(100, Relaxed);
    }
    live.target.lock().unwrap().look = look(get("exe").unwrap_or(""));
    let fade_ms = get("fundido").map_or(300, |v| v.parse().expect("fundido"));
    let steps: Vec<(f64, Look)> = get("escenas")
        .map(|v| v.split(',').map(|p| p.split_once(':').unwrap()).map(|(t, s)| (t.parse().unwrap(), look(s))).collect())
        .unwrap_or_default();
    let l = live.clone();
    std::thread::spawn(move || {
        let t0 = Instant::now();
        for (t, look) in steps {
            std::thread::sleep(Duration::from_secs_f64(t).saturating_sub(t0.elapsed()));
            *l.target.lock().unwrap() = Target { look, fade_ms };
            l.turn.fetch_add(1, Relaxed);
        }
    });
    let l = live.clone();
    let pause = get("pausa").and_then(|v| v.split_once('-')).map(|(a, b)| (a.parse::<f64>().unwrap(), b.parse::<f64>().unwrap()));
    std::thread::spawn(move || {
        let mut t = 0.0;
        if let Some((from, to)) = pause {
            std::thread::sleep(Duration::from_secs_f64(from));
            l.paused.store(true, Relaxed);
            std::thread::sleep(Duration::from_secs_f64(to - from));
            l.paused.store(false, Relaxed);
            t = to;
        }
        std::thread::sleep(Duration::from_secs_f64(secs - t));
        l.stop.store(true, Relaxed);
    });
    // Con «vista», la vista previa se dibuja en una ventana que nunca se muestra.
    let view = a.iter().any(|s| s == "vista").then(|| unsafe {
        live.show.store(true, Relaxed);
        CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 0, 0, 800, 450, None, None, HINSTANCE::default(), None,
        )
        .expect("ventana")
        .0 as isize
    });
    let (l, path) = (live.clone(), PathBuf::from(&a[1]));
    let r = unsafe { join(std::thread::spawn(move || record(&path, &opt, l, view))) }.expect("hilo");
    let _ = std::fs::write(
        format!("{}.txt", a[1]),
        format!("{r:?}\nms={} motivo={:?} vista={}", live.ms.load(Relaxed), live.reason.lock().unwrap(), live.presented.load(Relaxed)),
    );
}

fn default_folder() -> PathBuf {
    unsafe {
        SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None)
            .ok()
            .and_then(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as _));
                s
            })
            .map_or_else(std::env::temp_dir, PathBuf::from)
    }
}

/// Pide a Windows menús oscuros. La función no está documentada: si falta, salen claros.
unsafe fn dark_menus() {
    if let Ok(lib) = LoadLibraryW(w!("uxtheme.dll")) {
        if let Some(f) = GetProcAddress(lib, PCSTR(135 as _)) {
            let f: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            f(2);
        }
        if let Some(f) = GetProcAddress(lib, PCSTR(136 as _)) {
            let f: extern "system" fn() = std::mem::transmute(f);
            f();
        }
    }
}

unsafe fn dark_title(h: HWND) {
    let on = BOOL(1);
    let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &on as *const _ as _, 4);
}

unsafe fn gui() -> Result<()> {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
    let class = w!("OxidoLigero");
    if let Some(other) = instalar::window() {
        let _ = ShowWindow(other, SW_RESTORE);
        let _ = SetForegroundWindow(other);
        return Ok(());
    }
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    dark_menus();
    instalar::leave_old();
    let exe = instalar::me();
    let ini = exe.with_file_name("ajustes.ini");
    // Si algo falla y el programa se cierra, deja escrito dónde fue.
    let log = exe.with_file_name("fallo.txt");
    std::panic::set_hook(Box::new(move |e| {
        let _ = std::fs::write(&log, format!("{} {e}\n", env!("CARGO_PKG_VERSION")));
    }));
    // Ajustes de antes y de una versión más vieja (o de una anterior a la 0.10, que no lo apuntaba):
    // se acaba de actualizar, con el botón o con el instalador.
    let had = ini.exists();
    let mut cfg = Config::load(&ini, default_folder());
    let now = env!("CARGO_PKG_VERSION");
    let updated = had && (cfg.last.is_empty() || actualizar::newer(now, &cfg.last));
    let seen = cfg.last != now;
    cfg.last = now.into();
    let dpi = GetDpiForSystem();
    let fonts = Fonts::new(dpi);
    APP.with(|a| {
        *a.borrow_mut() = Some(App {
            mirror: None,
            looked: None,
            overlay: None,
            scroll: 0,
            removed: Vec::new(),
            cfg,
            ini,
            live: Arc::default(),
            job: None,
            idle: None,
            closing: false,
            tray: false,
            taskbar: RegisterWindowMessageW(w!("TaskbarCreated")),
            main: HWND::default(),
            view: HWND::default(),
            settings: HWND::default(),
            fonts,
            zones: Default::default(),
            hover: None,
            pressed: None,
            edit: None,
            source: 0,
            levels: [0.0; 3],
            meters: Vec::new(),
            lit: [0; 3],
            second: 0,
            shown: Default::default(),
            message: String::new(),
            figures: Default::default(),
            free: 0,
            update: Update::None,
            checked: String::new(),
            sample: (Instant::now(), cpu_time(), 0),
        })
    });

    let inst: HINSTANCE = GetModuleHandleW(None)?.into();
    // El que lleva dentro el .exe.
    let icon = LoadImageW(inst, PCWSTR(1 as _), IMAGE_ICON, 0, 0, LR_DEFAULTSIZE)
        .map(|h| HICON(h.0))
        .or_else(|_| LoadIconW(None, IDI_APPLICATION))?;
    let register = |name: PCWSTR, proc: WNDPROC| -> Result<()> {
        RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: proc,
            hInstance: inst,
            lpszClassName: name,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: icon,
            ..Default::default()
        });
        Ok(())
    };
    register(class, Some(wndproc))?;
    register(w!("OxidoAjustes"), Some(wndproc))?;
    register(w!("OxidoVista"), Some(viewproc))?;
    let mut r = RECT { left: 0, top: 0, right: fonts.px(1080.0), bottom: fonts.px(770.0) };
    let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
    AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi)?;
    let mut work = RECT::default();
    let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut _ as _), Default::default());
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0), class, w!("Oxido"), style, CW_USEDEFAULT, CW_USEDEFAULT,
        (r.right - r.left).min(work.right - work.left), (r.bottom - r.top).min(work.bottom - work.top),
        None, None, inst, None,
    )?;
    dark_title(hwnd);
    let view = CreateWindowExW(
        WINDOW_EX_STYLE(0), w!("OxidoVista"), w!(""), WS_CHILD | WS_VISIBLE, 0, 0, 16, 9, hwnd, None, inst, None,
    )?;
    with(|a| (a.main, a.view) = (hwnd, view));
    push_audio();
    place_view();
    let mut taken = Vec::new();
    for (id, key, name) in [(KEY_REC, 'R', "Ctrl+Alt+R"), (KEY_PAUSE, 'P', "Ctrl+Alt+P")] {
        if RegisterHotKey(hwnd, id, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, key as u32).is_err() {
            taken.push(name);
        }
    }
    scene_keys();
    show_scene();
    let recovered = recover();
    let first = match recovered {
        Some(m) => Some(m),
        None if taken.is_empty() => None,
        None => Some(format!("Otro programa usa {} (¿OBS Lite?). Ciérralo y vuelve a abrir Oxido.", taken.join(" y "))),
    };
    // Lo de haberse actualizado se dice una vez: queda apuntada la versión.
    match (updated, first) {
        (true, Some(m)) => say(&format!("Actualizado a la {now}. {m}")),
        (true, None) => say(&format!("Actualizado a la {now}")),
        (false, Some(m)) => say(&m),
        (false, None) => say("Listo"),
    }
    if seen {
        save();
    }
    // Las pruebas de cierre la dejan sin mostrar para no molestar.
    if std::env::var_os("OXIDO_OCULTA").is_none() {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    figures(true);
    if with(|a| a.cfg.updates) {
        look_for_update(false);
    }
    // Y luego cada 6 horas, si sigue abierto; el interruptor se mira cada vez.
    SetTimer(hwnd, TIMER_UPDATES, EVERY, None);
    tick();
    let mut m = MSG::default();
    while GetMessageW(&mut m, None, 0, 0).as_bool() {
        if m.message == WM_KEYDOWN && key(m.hwnd, VIRTUAL_KEY(m.wParam.0 as u16)) {
            continue;
        }
        let _ = TranslateMessage(&m);
        DispatchMessageW(&m);
    }
    Ok(())
}

/// Hace `f` en otro hilo y manda el resultado a la ventana.
unsafe fn news(f: impl FnOnce() -> News + Send + 'static) {
    let main = with(|a| a.main).0 as isize;
    std::thread::spawn(move || {
        let p = Box::into_raw(Box::new(f()));
        if PostMessageW(HWND(main as _), WM_NEWS, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    });
}

/// Nunca mientras se graba ni mientras se instala una. Con una ya encontrada se sigue mirando, por
/// si sale otra más nueva.
unsafe fn look_for_update(asked: bool) {
    if actualizar::enabled() && with(|a| a.job.is_none() && matches!(a.update, Update::None | Update::Found(_))) {
        news(move || News::Checked(actualizar::check(), asked));
    }
}

/// Aviso de Windows de que hay versión nueva, con un icono junto al reloj que se quita al pulsarlo
/// o cuando el aviso se va. Pulsarlo abre Oxido.
unsafe fn notify(version: &str) -> bool {
    let main = with(|a| a.main);
    let mut d = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: main,
        uID: NOTE_ID,
        uFlags: NIF_MESSAGE | NIF_TIP | NIF_INFO,
        uCallbackMessage: WM_TRAY,
        dwInfoFlags: NIIF_INFO | NIIF_RESPECT_QUIET_TIME,
        ..Default::default()
    };
    let put = |to: &mut [u16], s: &str| {
        let n = to.len() - 1;
        for (t, c) in to[..n].iter_mut().zip(s.encode_utf16()) {
            *t = c;
        }
    };
    put(&mut d.szTip, &format!("Oxido {version} disponible"));
    put(&mut d.szInfoTitle, &format!("Oxido {version} disponible"));
    put(&mut d.szInfo, "Haz clic para abrir Oxido y actualizar.");
    let inst = GetModuleHandleW(None).unwrap_or_default();
    let (w, h) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
    if let Ok(i) = LoadImageW(inst, PCWSTR(1 as _), IMAGE_ICON, w, h, LR_DEFAULTCOLOR) {
        d.uFlags |= NIF_ICON;
        d.hIcon = HICON(i.0);
    }
    // Si quedó uno de antes, se cambia en vez de poner otro.
    let ok = Shell_NotifyIconW(NIM_MODIFY, &d).as_bool() || Shell_NotifyIconW(NIM_ADD, &d).as_bool();
    if !d.hIcon.is_invalid() {
        let _ = DestroyIcon(d.hIcon);
    }
    ok
}

unsafe fn drop_note() {
    let d = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: with(|a| a.main),
        uID: NOTE_ID,
        ..Default::default()
    };
    let _ = Shell_NotifyIconW(NIM_DELETE, &d);
}

unsafe fn on_news(n: News) {
    match n {
        // Si mientras buscaba se pulsó «Actualizar», eso sigue.
        News::Checked(Ok(Some(_)), _) if with(|a| matches!(a.update, Update::Loading(_) | Update::Done(_))) => {}
        News::Checked(Ok(Some(v)), _) => {
            let version = v.version.clone();
            with(|a| {
                a.checked = format!("Hay una nueva: {version}");
                a.update = Update::Found(v);
            });
            place_view();
            // Una sola vez por versión, y nunca en mitad de una grabación: ya se avisará la
            // próxima vez que busque.
            if with(|a| a.cfg.notified != version && a.job.is_none()) && notify(&version) {
                with(|a| a.cfg.notified = version);
                save();
            }
        }
        News::Checked(Ok(None), true) => {
            with(|a| a.checked = "Ya tienes la última".into());
            say("Ya tienes la última versión.");
        }
        News::Checked(Err(e), true) => {
            with(|a| a.checked = "No se pudo buscar".into());
            say(&format!("No se pudo buscar: {}", e.message().trim()));
        }
        // Sin internet no se molesta.
        News::Checked(_, false) => {}
        News::Applied(Err(e)) => {
            with(|a| a.update = Update::None);
            place_view();
            say(&format!("No se pudo actualizar: {}", e.message().trim()));
        }
        News::Applied(Ok(())) => {
            // Si mientras tanto empezó a grabar, no se le corta.
            if with(|a| a.job.is_some() || a.closing) {
                with(|a| {
                    if let Update::Loading(v) = &a.update {
                        a.update = Update::Done(v.clone());
                    }
                });
                say("Actualizado. Verás la versión nueva la próxima vez que abras Oxido.");
                return;
            }
            if std::process::Command::new(instalar::me()).arg("--esperar").arg(std::process::id().to_string()).spawn().is_ok() {
                let _ = PostMessageW(with(|a| a.main), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Nota con el vídeo que se está grabando; si sigue ahí al abrir, la grabación se cortó.
fn marker() -> PathBuf {
    with(|a| a.ini.with_file_name("grabando.txt"))
}

/// Repara la grabación que se quedó a medias, si la hay.
fn recover() -> Option<String> {
    let m = marker();
    let path = PathBuf::from(std::fs::read_to_string(&m).ok()?);
    // Se borra antes: si algo va mal, no se repite en cada arranque.
    let _ = std::fs::remove_file(&m);
    let name = path.file_name()?.to_string_lossy().to_string();
    if !path.exists() {
        return None;
    }
    Some(match mp4::finish(&path) {
        Ok(s) => format!("Recuperada la grabación que se cortó ({}): {name}", clock((s * 1000.0) as u64)),
        Err(e) => format!("La grabación {name} se cortó y no se pudo recuperar: {e}"),
    })
}

/// Teclas propias; devuelve si ya se atendió.
unsafe fn key(target: HWND, k: VIRTUAL_KEY) -> bool {
    let (edit, settings, busy) = with(|a| (a.edit, a.settings, a.job.is_some()));
    if edit == Some(target) {
        match k {
            VK_RETURN => end_rename(true),
            VK_ESCAPE => end_rename(false),
            _ => return false,
        }
        return true;
    }
    match k {
        VK_ESCAPE if !settings.0.is_null() => act(Act::CloseSettings),
        VK_Z if settings.0.is_null() && !busy && GetKeyState(VK_CONTROL.0 as i32) < 0 => act(Act::Undo),
        VK_F2 if settings.0.is_null() && !busy => start_rename(),
        _ => return false,
    }
    true
}

unsafe fn say(text: &str) {
    with(|a| a.message = text.into());
    redraw();
}

unsafe fn redraw() {
    let (m, s) = with(|a| (a.main, a.settings));
    let _ = InvalidateRect(m, None, false);
    if !s.0.is_null() {
        let _ = InvalidateRect(s, None, false);
    }
}

unsafe fn save() {
    if let Err(e) = with(|a| a.cfg.save(&a.ini)) {
        say(&format!("No se pudieron guardar los ajustes: {e}"));
    }
}

fn scene() -> Scene {
    with(|a| a.cfg.scenes[a.cfg.current].clone())
}

fn edit_scene(f: impl FnOnce(&mut Scene)) {
    with(|a| f(&mut a.cfg.scenes[a.cfg.current]));
}

/// La imagen que corresponde a la escena, contando con el ojo.
fn look_of(s: &Scene) -> Look {
    if !s.video || s.hidden {
        Look::Black
    } else if s.exe.is_empty() {
        Look::Screen
    } else {
        Look::Game(s.exe.clone())
    }
}

/// Pasa la imagen de la escena a la grabación, si cambió.
fn push_look(fade_ms: u32) {
    with(|a| {
        let look = look_of(&a.cfg.scenes[a.cfg.current]);
        let mut t = a.live.target.lock().unwrap();
        if t.look != look {
            *t = Target { look, fade_ms };
            a.live.turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
}

/// Un atajo por escena. Si otro programa ya usa alguno, ese no funciona.
unsafe fn scene_keys() {
    let (main, n) = with(|a| (a.main, a.cfg.scenes.len()));
    for i in 0..9 {
        let _ = UnregisterHotKey(main, KEY_SCENE + i);
        if (i as usize) < n {
            let _ = RegisterHotKey(main, KEY_SCENE + i, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_F1.0 as u32 + i as u32);
        }
    }
}

/// Mueve la lista lo justo para que se vea la escena elegida.
fn show_scene() {
    with(|a| {
        let c = a.cfg.current;
        a.scroll = a.scroll.min(c).max((c + 1).saturating_sub(ROOM));
    });
}

/// Fotografía la vista previa y la pone encima, para fundirla con la escena nueva.
unsafe fn start_fade(ms: u32) {
    end_fade();
    let (main, view) = with(|a| (a.main, a.view));
    let mut r = RECT::default();
    if ms == 0 || !on_screen(main) || GetWindowRect(view, &mut r).is_err() {
        return;
    }
    let size = SIZE { cx: r.right - r.left, cy: r.bottom - r.top };
    let Ok(hwnd) = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("STATIC"), w!(""), WS_POPUP,
        r.left, r.top, size.cx, size.cy, main, None, GetModuleHandleW(None).unwrap_or_default(), None,
    ) else {
        return;
    };
    let screen = GetDC(None);
    let dc = CreateCompatibleDC(screen);
    let bmp = CreateCompatibleBitmap(screen, size.cx, size.cy);
    SelectObject(dc, bmp);
    let _ = BitBlt(dc, 0, 0, size.cx, size.cy, screen, r.left, r.top, SRCCOPY);
    ReleaseDC(None, screen);
    with(|a| a.overlay = Some(Overlay { hwnd, dc, bmp, size, ms, born: Instant::now(), started: None }));
    step_fade();
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    SetTimer(main, 2, 15, None);
}

unsafe fn step_fade() {
    let Some((hwnd, dc, size, left)) = with(|a| {
        let ready = look_of(&a.cfg.scenes[a.cfg.current]) != Look::Screen || !a.cfg.preview || a.live.presented.load(Relaxed);
        let o = a.overlay.as_mut()?;
        // Espera a que la escena nueva tenga imagen, pero no para siempre.
        if o.started.is_none() && o.born.elapsed().as_millis() > 30 && (ready || o.born.elapsed().as_millis() > 900) {
            o.started = Some(Instant::now());
        }
        let at = o.started.map_or(0.0, |t| t.elapsed().as_secs_f32() * 1000.0 / o.ms as f32);
        Some((o.hwnd, o.dc, o.size, 1.0 - at))
    }) else {
        return;
    };
    if left <= 0.0 {
        end_fade();
        return;
    }
    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: (left * 255.0) as u8, ..Default::default() };
    let _ = UpdateLayeredWindow(hwnd, None, None, Some(&size), dc, Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
}

unsafe fn end_fade() {
    let Some((o, main)) = with(|a| a.overlay.take().map(|o| (o, a.main))) else { return };
    let _ = KillTimer(main, 2);
    let _ = DestroyWindow(o.hwnd);
    let _ = DeleteDC(o.dc);
    let _ = DeleteObject(o.bmp);
}

/// Pasa el audio de la escena a lo que esté en marcha; vale también mientras graba.
fn push_audio() {
    with(|a| {
        let c = &a.live.audio;
        for i in 0..3 {
            let now = a.cfg.channel(i).cloned();
            c.on[i].store(now.as_ref().is_some_and(|n| !n.mute), Relaxed);
            let now = now.unwrap_or_default();
            c.volume[i].store(now.vol, Relaxed);
            *c.id[i].lock().unwrap() = now.id;
        }
    })
}

/// Las fuentes de la escena: 0 imagen; 1 y 2, audio del PC y micrófono solo si son propios de ella;
/// 3, el de un solo programa.
fn sources(s: &Scene) -> Vec<(usize, &'static str, String)> {
    let mut v = Vec::new();
    if s.video {
        if s.exe.is_empty() {
            v.push((0, glyph::SCREEN, "Captura de pantalla".to_string()));
        } else {
            v.push((0, glyph::GAME, format!("Juego: {}", short(&s.exe))));
        }
    }
    if s.audio[0].is_some() {
        v.push((1, glyph::SPEAKER, "Audio de escritorio".to_string()));
    }
    if s.audio[1].is_some() {
        v.push((2, glyph::MIC, "Mic/Aux".to_string()));
    }
    if let Some(a) = &s.audio[2] {
        v.push((3, glyph::MUSIC, format!("Audio: {}", nice(&a.id))));
    }
    v
}

/// "VALORANT-Win64-Shipping.exe" -> "VALORANT".
fn short(exe: &str) -> &str {
    exe.strip_suffix(".exe").unwrap_or(exe).split('-').next().unwrap_or(exe)
}

/// "chrome.exe" -> "Chrome".
fn nice(exe: &str) -> String {
    let s = short(exe);
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// Si algo de la ventana puede verse: ni minimizada ni tapada por un juego.
unsafe fn on_screen(hwnd: HWND) -> bool {
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return false;
    }
    let fg = GetForegroundWindow();
    if fg.0.is_null() || fg == hwnd {
        return true;
    }
    let (mut pid, mut a, mut b) = (0, RECT::default(), RECT::default());
    GetWindowThreadProcessId(fg, Some(&mut pid));
    if pid == std::process::id() || GetWindowRect(fg, &mut a).is_err() || GetWindowRect(hwnd, &mut b).is_err() {
        return true;
    }
    !(a.left <= b.left && a.top <= b.top && a.right >= b.right && a.bottom >= b.bottom)
}

/// Espera a un hilo sin dejar de atender a Windows: al cerrar la vista previa puede necesitarlo.
unsafe fn join<T>(h: JoinHandle<T>) -> std::thread::Result<T> {
    let mut m = MSG::default();
    while !h.is_finished() {
        let _ = PeekMessageW(&mut m, HWND(-1isize as _), 0, 0, PM_NOREMOVE);
        std::thread::sleep(Duration::from_millis(1));
    }
    h.join()
}

unsafe fn stop_idle() {
    if let Some((h, _)) = with(|a| a.idle.take()) {
        with(|a| a.live.stop.store(true, Relaxed));
        let _ = join(h);
        with(|a| {
            a.live = Arc::default();
            a.levels = [0.0; 3];
        });
        push_audio();
        let _ = InvalidateRect(with(|a| a.view), None, false);
    }
}

/// Sin grabar, la vista previa y los medidores solo funcionan si la ventana se ve: jugando no
/// gastan nada.
unsafe fn refresh_idle(visible: bool) {
    let s = scene();
    // El juego lo enseña `reflect`; aquí solo hace falta captar la pantalla entera.
    let image = look_of(&s) == Look::Screen && with(|a| a.cfg.preview);
    let (busy, now) = with(|a| (a.job.is_some() || a.closing, a.idle.as_ref().map(|i| i.1)));
    let want = visible && !busy;
    if now.is_some_and(|i| !want || i != image) {
        stop_idle();
    }
    if want && with(|a| a.idle.is_none()) {
        let (live, view) = with(|a| (a.live.clone(), a.view.0 as isize));
        let h = std::thread::spawn(move || {
            let l = live.clone();
            let sound = std::thread::spawn(move || audio::monitor(&l.audio, &l.stop));
            // Windows puede negar la captura un momento, por ejemplo al salir de un juego: se insiste.
            while image && !live.stop.load(Relaxed) {
                let _ = video::preview(view, &live);
                if live.presented.swap(false, Relaxed) {
                    let _ = InvalidateRect(HWND(view as _), None, false);
                }
                for _ in 0..10 {
                    if !live.stop.load(Relaxed) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            }
            let _ = sound.join();
        });
        with(|a| a.idle = Some((h, image)));
    }
}

/// Pone, mueve o quita la imagen en vivo del juego. Con la ventana tapada no hay ninguna.
unsafe fn reflect(visible: bool) {
    let s = scene();
    let want = match look_of(&s) {
        Look::Game(e) if visible && with(|a| a.cfg.preview && !a.closing) => Some(e),
        _ => None,
    };
    let (main, view, now) = with(|a| (a.main, a.view, a.mirror.as_ref().map(|m| (m.exe.clone(), m.src, m.id, m.rect))));
    let keep = now.as_ref().is_some_and(|m| want.as_ref() == Some(&m.0) && IsWindow(m.1).as_bool() && IsWindowVisible(m.1).as_bool());
    if now.is_some() && !keep {
        drop_mirror();
    }
    let Some(exe) = want else { return };
    if !keep {
        // Buscar la ventana cuesta algo: como mucho, una vez por segundo.
        if with(|a| a.looked.is_some_and(|t| t.elapsed() < Duration::from_secs(1))) {
            return;
        }
        let src = gate::window_of(&exe);
        with(|a| {
            a.looked = Some(Instant::now());
            a.mirror = src.map(|src| Mirror { exe, src, id: 0, rect: RECT::default() });
        });
    }
    let Some((src, mut id, old)) = with(|a| a.mirror.as_ref().map(|m| (m.src, m.id, m.rect))) else { return };
    if IsIconic(src).as_bool() {
        if id != 0 {
            let _ = DwmUnregisterThumbnail(id);
            with(|a| a.mirror.as_mut().unwrap().id = 0);
        }
        if id != 0 || !keep {
            let _ = InvalidateRect(view, None, false);
        }
        return;
    }
    let fresh = id == 0;
    if fresh {
        let Ok(new) = DwmRegisterThumbnail(main, src) else { return };
        id = new;
        with(|a| a.mirror.as_mut().unwrap().id = id);
        let _ = InvalidateRect(view, None, false);
    }
    // Centrada y sin deformar.
    let (mut r, mut c) = (RECT::default(), RECT::default());
    let _ = GetWindowRect(view, &mut r);
    let mut p = POINT { x: r.left, y: r.top };
    let _ = ScreenToClient(main, &mut p);
    let _ = GetClientRect(src, &mut c);
    let (w, h, sw, sh) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32, c.right.max(1) as f32, c.bottom.max(1) as f32);
    let k = (w / sw).min(h / sh);
    let (dw, dh) = ((sw * k) as i32, (sh * k) as i32);
    let (x, y) = (p.x + (w as i32 - dw) / 2, p.y + (h as i32 - dh) / 2);
    let rect = RECT { left: x, top: y, right: x + dw, bottom: y + dh };
    if rect != old || fresh {
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: rect,
            opacity: 255,
            fVisible: true.into(),
            fSourceClientAreaOnly: true.into(),
            ..Default::default()
        };
        if DwmUpdateThumbnailProperties(id, &props).is_ok() {
            with(|a| a.mirror.as_mut().unwrap().rect = rect);
        }
    }
}

unsafe fn drop_mirror() {
    if let Some(m) = with(|a| {
        a.looked = None;
        a.mirror.take()
    }) {
        if m.id != 0 {
            let _ = DwmUnregisterThumbnail(m.id);
        }
        with(|a| a.live.dirty.store(true, Relaxed));
        let _ = InvalidateRect(with(|a| a.view), None, false);
    }
}

unsafe fn tick() {
    let main = with(|a| a.main);
    let visible = on_screen(main);
    refresh_idle(visible);
    reflect(visible);
    with(|a| {
        // Con el juego en vivo no hace falta dibujar además la última imagen.
        a.live.show.store(visible && a.cfg.preview && !a.mirror.as_ref().is_some_and(|m| m.id != 0), Relaxed);
        for i in 0..3 {
            // Sube al instante y baja unos 40 dB por segundo, como en OBS.
            let p = a.live.audio.peak[i].swap(0, Relaxed) as f32 / 1e6;
            a.levels[i] = p.max(a.levels[i] * 0.79);
        }
    });
    if visible {
        let mut clock = with(|a| a.sample.0.elapsed() >= Duration::from_secs(1));
        if clock {
            figures(false);
        }
        let mut r = RECT::default();
        let _ = GetClientRect(main, &mut r);
        let f = with(|a| a.fonts);
        // Solo se redibuja lo que ha cambiado: en silencio, ni los medidores.
        let (meters, state) = with(|a| {
            let l = &a.live;
            let reason = l.reason.lock().unwrap().clone();
            let hidden = a.mirror.as_ref().is_some_and(|m| m.id == 0);
            let now = (l.active.load(Relaxed) as u8 + 2 * l.seen.load(Relaxed) as u8, l.paused.load(Relaxed), reason, l.presented.load(Relaxed), a.job.is_some(), hidden);
            let state = now != a.shown;
            a.shown = now;
            let second = l.ms.load(Relaxed) / 1000;
            clock |= second != a.second;
            a.second = second;
            let mut meters = a.meters.clone();
            meters.retain(|(i, m)| {
                let mute = a.cfg.channel(*i).is_none_or(|c| c.mute);
                let lit = ui::lit(m, if mute { 0.0 } else { a.levels[*i] });
                std::mem::replace(&mut a.lit[*i], lit) != lit
            });
            (meters, state)
        });
        for (_, m) in &meters {
            let _ = InvalidateRect(main, Some(m), false);
        }
        if clock || state {
            r.top = r.bottom - f.px(STATUS_H);
            if !state {
                r.left = r.right - f.px(FIGURES_W);
            }
            let _ = InvalidateRect(main, Some(&r), false);
        }
        if state {
            let _ = InvalidateRect(with(|a| a.view), None, false);
        }
    }
    SetTimer(main, 1, if visible { 50 } else { 500 }, None);
}

fn cpu_time() -> u64 {
    let (mut c, mut e, mut k, mut u) = Default::default();
    unsafe {
        let _ = GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
    }
    let v = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    v(k) + v(u)
}

/// CPU, FPS y espacio libre para la barra de estado.
unsafe fn figures(first: bool) {
    let folder = with(|a| a.cfg.folder.clone());
    let mut free = 0u64;
    let space = match GetDiskFreeSpaceExW(&HSTRING::from(folder.as_os_str()), None, None, Some(&mut free)) {
        Ok(()) => {
            let hours = with(|a| free as f64 / GB / gb_hour(&a.cfg, a.cfg.quality));
            format!("{} GB libres ({hours:.0} h)", free >> 30)
        }
        Err(_) => "Carpeta no disponible".into(),
    };
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    with(|a| {
        let (now, cpu, frames) = (Instant::now(), cpu_time(), a.live.frames.load(Relaxed));
        let secs = now.duration_since(a.sample.0).as_secs_f64();
        let used = if first { 0.0 } else { (cpu - a.sample.1) as f64 / 1e5 / secs / cores };
        let fps = if a.live.active.load(Relaxed) && !first {
            frames.saturating_sub(a.sample.2) as f64 / secs
        } else {
            a.cfg.fps as f64
        };
        a.sample = (now, cpu, frames);
        a.free = free;
        a.figures = [space, format!("CPU {used:.1} %").replace('.', ","), format!("{fps:.0} FPS")];
    });
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Rectángulo 16:9 de la vista previa dentro de la ventana, en medidas lógicas.
fn view_rect(w: f32, h: f32, top: f32) -> R {
    let (aw, ah) = (w - GAP * 2.0, h - top - BAR_H - DOCK_H - STATUS_H - GAP * 2.0);
    let vw = aw.min(ah * 16.0 / 9.0).max(16.0);
    let vh = vw * 9.0 / 16.0;
    R((w - vw) / 2.0, top + (ah - vh) / 2.0, vw, vh)
}

/// Donde empieza la vista previa: más abajo si está la franja de la versión nueva.
fn stage_top() -> f32 {
    if with(|a| a.update == Update::None) { TOP } else { TOP + BANNER_H + GAP }
}

unsafe fn logical_size(hwnd: HWND, f: &Fonts) -> (f32, f32) {
    let mut r = RECT::default();
    let _ = GetClientRect(hwnd, &mut r);
    (r.right as f32 / f.scale, r.bottom as f32 / f.scale)
}

unsafe fn place_view() {
    let (main, view, f) = with(|a| (a.main, a.view, a.fonts));
    let (w, h) = logical_size(main, &f);
    let v = view_rect(w, h, stage_top());
    let _ = MoveWindow(view, f.px(v.0), f.px(v.1), f.px(v.2), f.px(v.3), true);
    with(|a| a.live.dirty.store(true, Relaxed));
    reflect(on_screen(main));
    let _ = InvalidateRect(main, None, false);
}

/// Dibuja en memoria y lo copia de una vez, para que no parpadee.
unsafe fn paint(hwnd: HWND, which: Option<usize>) {
    // Antes de BeginPaint, que lo da por dibujado.
    let dirty = CreateRectRgn(0, 0, 0, 0);
    GetUpdateRgn(hwnd, dirty, false);
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let mut r = RECT::default();
    let _ = GetClientRect(hwnd, &mut r);
    let mem = CreateCompatibleDC(dc);
    // Solo la parte que hay que redibujar.
    let c = ps.rcPaint;
    let bmp = CreateCompatibleBitmap(dc, (c.right - c.left).max(1), (c.bottom - c.top).max(1));
    let old = SelectObject(mem, bmp);
    let _ = SetWindowOrgEx(mem, c.left, c.top, None);
    // El trozo exacto y no su rectángulo: con los dos medidores entraría todo lo que hay entre ellos.
    OffsetRgn(dirty, -c.left, -c.top);
    SelectClipRgn(mem, dirty);
    let _ = DeleteObject(dirty);
    let (fonts, hover, pressed) = with(|a| (a.fonts, a.hover, a.pressed));
    let mut zones = Vec::new();
    let mut p = Painter { dc: mem, fonts, zones: &mut zones, hover, pressed, meters: Vec::new() };
    let (w, h) = (r.right as f32 / fonts.scale, r.bottom as f32 / fonts.scale);
    match which {
        // Minimizada mide cero: se calcula como si tuviera su tamaño mínimo.
        Some(0) => draw_main(&mut p, w.max(880.0), h.max(530.0)),
        Some(_) => draw_settings(&mut p, w, h),
        None => draw_view(&mut p, w, h),
    }
    let meters = std::mem::take(&mut p.meters);
    let _ = BitBlt(dc, c.left, c.top, c.right - c.left, c.bottom - c.top, mem, c.left, c.top, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteObject(bmp);
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
    if let Some(i) = which {
        // Para las pruebas automáticas: dónde está cada botón.
        if let Some(path) = std::env::var_os("OXIDO_ZONAS") {
            let t: String = zones
                .iter()
                .map(|z| format!("{:?} {} {}\n", z.act, (z.rect.left + z.rect.right) / 2, (z.rect.top + z.rect.bottom) / 2))
                .collect();
            let message = with(|a| a.message.clone());
            let _ = std::fs::write(PathBuf::from(path).join(format!("zonas{i}.txt")), format!("{t}# {message}\n"));
        }
        with(|a| {
            a.zones[i] = zones;
            if i == 0 {
                a.meters = meters;
            }
        });
    }
}

fn draw_view(p: &mut Painter, w: f32, h: f32) {
    p.fill(R(0.0, 0.0, w + 1.0, h + 1.0), 0x000000);
    let s = scene();
    let (preview, busy, live) = with(|a| (a.cfg.preview, a.job.is_some(), a.live.clone()));
    let hidden = with(|a| a.mirror.as_ref().is_some_and(|m| m.id == 0));
    let (title, detail) = if !preview {
        ("Vídeo quitado de aquí".to_string(), "Clic derecho para volver a ponerlo. Esto no cambia lo que se graba.")
    } else if !s.video {
        ("Esta escena no tiene imagen".to_string(), "Pulsa + en Fuentes y elige un juego o la pantalla.")
    } else if s.hidden {
        ("La imagen está oculta".to_string(), "Pulsa el ojo en Fuentes para volver a mostrarla.")
    } else if s.exe.is_empty() {
        ("Cargando la vista previa…".to_string(), "")
    } else if busy && live.paused.load(Relaxed) {
        ("Grabación en pausa".to_string(), "")
    } else if busy && live.seen.load(Relaxed) {
        (format!("Grabando {}", short(&s.exe)), "")
    } else if busy {
        ("Grabando en negro, con audio".to_string(), "La imagen vuelve sola cuando tengas el juego delante a pantalla completa.")
    } else if hidden {
        (format!("{} está minimizado", short(&s.exe)), "Para verlo aquí en vivo, pon el juego en «Ventana completa» en sus opciones de vídeo.")
    } else {
        (format!("Captura de juego: {}", short(&s.exe)), "Cuando abras el juego lo verás aquí en vivo.")
    };
    p.text(R(20.0, h / 2.0 - 30.0, w - 40.0, 24.0), &title, p.fonts.bold, ui::TEXT, DT_CENTER);
    p.text(R(20.0, h / 2.0 - 2.0, w - 40.0, 40.0), detail, p.fonts.normal, ui::DIM, DT_CENTER | DT_WORDBREAK);
}

fn draw_main(p: &mut Painter, w: f32, h: f32) {
    let s = scene();
    let (names, cur, sel, levels, message, figures, scroll, fade, fade_ms) = with(|a| {
        let names: Vec<String> = a.cfg.scenes.iter().map(|s| s.name.clone()).collect();
        (names, a.cfg.current, a.source, a.levels, a.message.clone(), a.figures.clone(), a.scroll, a.cfg.fade, a.cfg.fade_ms)
    });
    let (live, busy) = with(|a| (a.live.clone(), a.job.is_some()));
    let (paused, saving, active) = (live.paused.load(Relaxed), live.stop.load(Relaxed), live.active.load(Relaxed));

    p.fill(R(0.0, 0.0, w + 1.0, h + 1.0), ui::BG);
    let top = stage_top();
    p.fill(R(GAP, top, w - GAP * 2.0, h - top - BAR_H - DOCK_H - STATUS_H - GAP * 2.0), ui::STAGE);

    // Versión nueva: franja a lo ancho, encima de la vista previa.
    let update = with(|a| a.update.clone());
    if update != Update::None {
        let r = R(GAP, TOP, w - GAP * 2.0, BANNER_H);
        p.fill(r, ui::DOCK);
        p.fill(R(r.0, r.1, 3.0, r.3), ui::ACCENT);
        let (title, notes, button, on) = match &update {
            Update::Found(n) => (
                format!("Oxido {} disponible", n.version),
                if busy { "Podrás actualizar cuando termines de grabar.".to_string() } else { n.notes.clone() },
                format!("Actualizar a la {}", n.version),
                !busy,
            ),
            Update::Done(v) => (
                format!("Oxido {v} instalado"),
                "Lo verás la próxima vez que abras Oxido.".to_string(),
                "Instalado".to_string(),
                false,
            ),
            _ => ("Actualizando Oxido…".to_string(), "Se volverá a abrir solo.".to_string(), "Actualizando…".to_string(), false),
        };
        let bw = p.width(&button, p.fonts.bold) + 60.0;
        let tw = p.width(&title, p.fonts.bold) + 8.0;
        p.text(R(r.0 + 16.0, r.1, tw, r.3), &title, p.fonts.bold, ui::TEXT, DT_LEFT);
        let nx = r.0 + 16.0 + tw + 10.0;
        p.text(R(nx, r.1, (r.0 + r.2 - bw - 16.0 - nx).max(0.0), r.3), &notes, p.fonts.normal, ui::DIM, DT_LEFT);
        p.button(R(r.0 + r.2 - bw - 6.0, r.1 + 5.0, bw, r.3 - 10.0), Some(glyph::DOWN), &button, Act::Update, on, Skin::On);
    }
    // Barra de la fuente elegida y de la calidad, bajo la vista previa.
    let list = sources(&s);
    let sel = sel.min(list.len().saturating_sub(1));
    let y = h - STATUS_H - DOCK_H - GAP - BAR_H;
    p.fill(R(GAP, y, w - GAP * 2.0, BAR_H), ui::DOCK);
    let (by, bh) = (y + 7.0, BAR_H - 14.0);
    match list.get(sel) {
        Some((kind, g, name)) => {
            p.icon(R(GAP + 12.0, y, 20.0, BAR_H), g, ui::DIM);
            let nw = p.width(name, p.fonts.normal).min(w - 700.0);
            p.label(R(GAP + 40.0, y, nw + 4.0, BAR_H), name);
            if !busy || *kind > 0 {
                p.button(R(GAP + 54.0 + nw, by, 100.0, bh), None, ["Propiedades", "Dispositivo", "Dispositivo", "Programa"][*kind], Act::SourceProps, true, Skin::Plain);
            }
        }
        None => p.text(R(GAP + 12.0, y, 400.0, BAR_H), "Ninguna fuente seleccionada", p.fonts.normal, ui::DIM, DT_LEFT),
    }
    let cfg = with(|a| a.cfg.clone());
    let mut x = w - GAP - 8.0;
    for (cw, text, act) in [
        (96.0, quality_name(&cfg, cfg.quality), Act::Quality),
        (96.0, format!("{} FPS", cfg.fps), Act::Fps),
        (96.0, format!("{}p", lines(cfg.height)), Act::Size),
    ] {
        x -= cw;
        p.combo(R(x, by, cw, bh), &text, act, !busy);
        x -= 6.0;
    }
    p.text(R(x - 150.0, y, 142.0, BAR_H), "Calidad del vídeo", p.fonts.normal, ui::DIM, DT_RIGHT);

    let y = h - STATUS_H - DOCK_H;
    let total = w - GAP * 6.0;
    let widths = [0.16, 0.23, 0.28, 0.15, 0.18].map(|k| total * k);
    let bar = y + DOCK_H - 38.0;
    let card = DOCK_H - 4.0;

    let mut x = GAP;
    p.dock(R(x, y, widths[0], card), "Escenas");
    // Si no caben todas, la lista se mueve con la rueda y se ve una barra.
    let first = scroll.min(names.len().saturating_sub(ROOM));
    let more = names.len() > ROOM;
    for (k, i) in (first..names.len().min(first + ROOM)).enumerate() {
        let rw = widths[0] - if more { 20.0 } else { 12.0 };
        p.row(R(x + 6.0, y + 34.0 + k as f32 * 26.0, rw, 25.0), None, &names[i], Act::Scene(i), i == cur, None);
    }
    if more {
        let (n, all) = (names.len() as f32, ROOM as f32 * 26.0);
        p.round(R(x + widths[0] - 9.0, y + 34.0 + all * first as f32 / n, 4.0, all * ROOM as f32 / n), 2.0, ui::HOVER, None);
    }
    p.fill(R(x, bar - 5.0, widths[0], 1.0), ui::LINE);
    p.icon_button(R(x + 6.0, bar, 26.0, 26.0), glyph::ADD, Act::SceneAdd, !busy);
    p.icon_button(R(x + 34.0, bar, 26.0, 26.0), glyph::REMOVE, Act::SceneDel, !busy && names.len() > 1);
    p.icon_button(R(x + 62.0, bar, 26.0, 26.0), glyph::UP, Act::SceneUp, !busy && cur > 0);
    p.icon_button(R(x + 90.0, bar, 26.0, 26.0), glyph::DOWN, Act::SceneDown, !busy && cur + 1 < names.len());

    x += widths[0] + GAP;
    p.dock(R(x, y, widths[1], card), "Fuentes");
    if list.is_empty() {
        p.text(
            R(x + 14.0, y + 92.0, widths[1] - 28.0, 60.0), "No hay fuentes.\nCon + puedes elegir otras.",
            p.fonts.normal, ui::DIM, DT_CENTER | DT_WORDBREAK,
        );
    }
    for (i, (kind, g, name)) in list.iter().enumerate() {
        let r = R(x + 6.0, y + 34.0 + i as f32 * 26.0, widths[1] - 12.0, 25.0);
        p.row(r, Some(g), name, Act::Source(i), i == sel, Some((*kind, if *kind == 0 { s.hidden } else { s.audio[kind - 1].as_ref().unwrap().mute })));
    }
    if !s.video && !busy {
        let by = y + 42.0 + list.len() as f32 * 26.0;
        p.button(R(x + 12.0, by, widths[1] - 24.0, 30.0), Some(glyph::ADD), "Agregar VALORANT", Act::Restore(0), true, Skin::Plain);
    }
    let kind = list.get(sel).map(|l| l.0);
    p.fill(R(x, bar - 5.0, widths[1], 1.0), ui::LINE);
    p.icon_button(R(x + 6.0, bar, 26.0, 26.0), glyph::ADD, Act::SourceAdd, !busy);
    p.icon_button(R(x + 34.0, bar, 26.0, 26.0), glyph::REMOVE, Act::SourceDel, !busy && kind.is_some());
    p.icon_button(R(x + 62.0, bar, 26.0, 26.0), glyph::GEAR, Act::SourceProps, kind.is_some_and(|k| k > 0 || !busy));

    // Siempre a la vista y también grabando: es audio.
    let left = widths[1] - 100.0;
    let bw = left.min(126.0);
    p.button(R(x + widths[1] - bw - 6.0, bar, bw, 26.0), (bw > 118.0).then_some(glyph::MUSIC), "Aislar audio", Act::Isolate, true, Skin::Plain);

    x += widths[1] + GAP;
    p.dock(R(x, y, widths[2], card), if s.own_audio() { "Audio solo de esta escena" } else { "Mezclador de audio" });
    // Con el tercer canal van más juntos y sin los números del medidor.
    let app = cfg.channel(2).map(|c| nice(&c.id));
    let tight = app.is_some();
    let (first, step, my_meter, my_slider) = if tight { (33.0, 65.0, 21.0, 30.0) } else { (38.0, 94.0, 23.0, 48.0) };
    let mut my = y + first;
    let mut channels = vec![("Audio de escritorio", glyph::SPEAKER), ("Mic/Aux", glyph::MIC)];
    if let Some(name) = &app {
        channels.push((name, glyph::MUSIC));
    }
    for (i, (name, g)) in channels.into_iter().enumerate() {
        let Some(Channel { vol, mute, .. }) = cfg.channel(i).cloned() else {
            let what = ["Agregar audio de escritorio", "Agregar micrófono"][i];
            p.button(R(x + 12.0, my + if tight { 12.0 } else { 22.0 }, widths[2] - 24.0, 32.0), Some(glyph::ADD), what, Act::Restore(i + 1), true, Skin::Plain);
            my += step;
            continue;
        };
        let (mx, mw) = (x + 12.0, widths[2] - 24.0);
        p.label(R(mx, my, mw - 80.0, 18.0), name);
        let db = if vol == 0 { "-inf dB".into() } else { format!("{:.1} dB", 20.0 * (vol as f32 / 100.0).log10()).replace('.', ",") };
        p.text(R(mx + mw - 80.0, my, 80.0, 18.0), &db, p.fonts.normal, ui::DIM, DT_RIGHT);
        p.meter(i, R(mx, my + my_meter, mw, 6.0), if mute { 0.0 } else { levels[i] }, !tight);
        p.slider(R(mx, my + my_slider, mw - 68.0, 24.0), vol as f32 / 200.0, Act::Volume(i));
        p.icon_button(R(mx + mw - 26.0, my + my_slider - 1.0, 26.0, 26.0), glyph::GEAR, Act::Device(i), true);
        let b = R(mx + mw - 56.0, my + my_slider - 1.0, 26.0, 26.0);
        let hot = p.zone(b, Act::Mute(i));
        if hot {
            p.round(b, 4.0, ui::HOVER, None);
        }
        p.icon(b, if mute { glyph::MUTED } else { g }, if mute { ui::RED_MARK } else if hot { ui::TEXT } else { ui::DIM });
        my += step;
    }

    x += widths[2] + GAP;
    p.dock(R(x, y, widths[3], card), "Transición");
    let (bx, bw) = (x + 10.0, widths[3] - 20.0);
    p.combo(R(bx, y + 38.0, bw, 30.0), if fade { "Fundido" } else { "Corte" }, Act::Transition, true);
    if fade {
        p.text(R(bx + 2.0, y + 78.0, bw, 18.0), "Duración", p.fonts.normal, ui::DIM, DT_LEFT);
        p.combo(R(bx, y + 100.0, bw, 30.0), &format!("{fade_ms} ms"), Act::Duration, true);
    }

    x += widths[3] + GAP;
    p.dock(R(x, y, widths[4], card), "Controles");
    let (bx, bw) = (x + 10.0, widths[4] - 20.0);
    let narrow = bw < 150.0;
    let rec = if !busy { if narrow { "Grabar" } else { "Iniciar grabación" } } else if saving { "Guardando…" } else { "Detener" };
    p.record(R(bx, y + 36.0, bw, 40.0), rec, !(busy && saving), busy);
    let (g, t) = if paused { (glyph::PLAY, "Reanudar") } else { (glyph::PAUSE, "Pausar") };
    p.button(R(bx, y + 83.0, bw, 30.0), Some(g), t, Act::Pause, busy && !saving, if paused { Skin::On } else { Skin::Plain });
    p.button(R(bx, y + 119.0, bw, 30.0), Some(glyph::FOLDER), if narrow { "Vídeos" } else { "Ver grabaciones" }, Act::Folder, true, Skin::Plain);
    p.button(R(bx, y + 155.0, bw, 30.0), Some(glyph::GEAR), "Ajustes", Act::Settings, !busy, Skin::Plain);
    p.button(R(bx, y + 191.0, bw, 30.0), Some(glyph::LEAVE), "Salir", Act::Exit, true, Skin::Plain);

    let y = h - STATUS_H;
    let reason = live.reason.lock().unwrap().clone();
    let text = if !busy || saving {
        message
    } else if paused {
        "Grabación en pausa".into()
    } else if active && live.look.load(Relaxed) == 2 && !live.seen.load(Relaxed) && !reason.is_empty() {
        format!("Grabando en negro, con audio: {reason}")
    } else if active {
        "Grabando".into()
    } else {
        "Preparando…".into()
    };
    let right = FIGURES_W;
    p.text(R(GAP + 6.0, y, (w - right - 24.0).max(60.0), STATUS_H), &text, p.fonts.normal, ui::DIM, DT_LEFT);
    p.round(R(w - right, y + 9.0, 10.0, 10.0), 5.0, if active { ui::RED_MARK } else { ui::OFF }, None);
    p.text(
        R(w - right + 18.0, y, 100.0, STATUS_H), &clock(if busy { live.ms.load(Relaxed) } else { 0 }),
        p.fonts.bold, if active { ui::TEXT } else { ui::DIM }, DT_LEFT,
    );
    // Cada dato en su sitio: así no se mueven al cambiar los números.
    for (text, (x, tw)) in figures.iter().zip([(342.0, 156.0), (170.0, 78.0), (76.0, 60.0)]) {
        if x < 300.0 {
            p.fill(R(w - x - 8.0, y + 8.0, 1.0, 12.0), ui::LINE);
        }
        p.text(R(w - x, y, tw, STATUS_H), text, p.fonts.normal, ui::DIM, DT_RIGHT);
    }
}

const GB: f64 = 1073741824.0;

/// Líneas que tendrá de verdad el vídeo: nunca más que la pantalla.
fn lines(height: u32) -> u32 {
    height.min(unsafe { GetSystemMetrics(SM_CYSCREEN) } as u32)
}

/// Lo que pesa una hora, en GB. Medido con partidas reales; depende de cuánto movimiento haya.
fn gb_hour(c: &Config, q: usize) -> f64 {
    if q == LIGHT {
        // Peso fijo: 8 Mbps de imagen y 0,2 de sonido.
        return 3.4;
    }
    let size = match c.height {
        1080 => 1.0,
        900 => 0.7,
        720 => 0.48,
        _ => 0.25,
    };
    [7.0, 9.0, 12.0][q] * size * if c.fps == 60 { 0.7 } else { 1.0 }
}

/// Lo que se enseña: de medio en medio, porque es orientativo, salvo el de peso fijo.
fn shown_gb(c: &Config, q: usize) -> f64 {
    let gb = gb_hour(c, q);
    if q == LIGHT { gb } else { (gb * 2.0).round() / 2.0 }
}

fn quality_name(c: &Config, q: usize) -> String {
    format!("{} GB/h", shown_gb(c, q)).replacen('.', ",", 1)
}

/// Las calidades como salen en el menú, de menos a más peso.
fn quality_order(c: &Config) -> [usize; 4] {
    let mut order = [LIGHT, 0, 1, 2];
    order.sort_by(|a, b| shown_gb(c, *a).total_cmp(&shown_gb(c, *b)));
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cada_calidad_tiene_un_numero_distinto() {
        let mut c = Config::load("no existe".as_ref(), PathBuf::new());
        for h in HEIGHTS {
            for fps in [60, 120] {
                (c.height, c.fps) = (h, fps);
                let names = quality_order(&c).map(|q| quality_name(&c, q));
                println!("{h}p {fps}: {names:?}");
                assert!((1..4).all(|i| names[i] != names[i - 1]), "{names:?}");
            }
        }
    }
}
fn draw_settings(p: &mut Painter, w: f32, h: f32) {
    let (c, free) = with(|a| (a.cfg.clone(), a.free));
    p.fill(R(0.0, 0.0, w + 1.0, h + 1.0), ui::BG);
    let (x, cw) = (12.0, w - 24.0);
    let (lx, fx, fw) = (x + 14.0, x + 130.0, cw - 144.0);

    p.dock(R(x, 12.0, cw, 184.0), "Vídeo");
    for (i, (name, value, act)) in [
        ("Resolución", format!("{}p", c.height), Act::Size),
        ("Imágenes", format!("{} FPS", c.fps), Act::Fps),
        ("Calidad", quality_name(&c, c.quality), Act::Quality),
    ]
    .into_iter()
    .enumerate()
    {
        let y = 48.0 + i as f32 * 37.0;
        p.label(R(lx, y, 110.0, 30.0), name);
        p.combo(R(fx, y, fw, 30.0), &value, act, true);
    }
    let hours = free as f64 / GB / gb_hour(&c, c.quality);
    p.text(R(fx, 161.0, fw, 24.0), &format!("Te caben unas {hours:.0} horas en el disco."), p.fonts.normal, ui::DIM, DT_LEFT);

    p.dock(R(x, 204.0, cw, 84.0), "Dónde se guarda");
    let r = R(lx, 242.0, cw - 28.0 - 108.0, 30.0);
    p.round(r, 4.0, ui::FIELD, Some(ui::EDGE));
    p.label(R(r.0 + 10.0, r.1, r.2 - 20.0, r.3), &c.folder.to_string_lossy());
    p.button(R(x + cw - 114.0, 242.0, 100.0, 30.0), None, "Explorar", Act::Browse, true, Skin::Plain);

    p.dock(R(x, 296.0, cw, if actualizar::enabled() { 132.0 } else { 100.0 }), "Opciones");
    p.switch(R(lx, 328.0, cw - 28.0, 28.0), "Sonido al empezar y al guardar", Act::Sounds, c.sounds);
    p.switch(R(lx, 360.0, cw - 28.0, 28.0), "Vista previa", Act::Preview, c.preview);
    if actualizar::enabled() {
        p.switch(R(lx, 392.0, cw - 28.0, 28.0), "Buscar actualizaciones al abrir", Act::Updates, c.updates);
        let t = with(|a| a.checked.clone());
        p.button(R(lx + 250.0, 393.0, 170.0, 26.0), None, if t.is_empty() { "Buscar ahora" } else { &t }, Act::CheckNow, true, Skin::Plain);
    }
    p.text(
        R(x + 4.0, h - 50.0, w - 150.0, 40.0),
        "Ctrl+Alt+R graba o detiene, Ctrl+Alt+P pausa.\nCtrl+Alt+F1 a F9 cambian de escena.",
        p.fonts.normal, ui::DIM, DT_LEFT | DT_WORDBREAK,
    );
    p.button(R(w - 124.0, h - 46.0, 112.0, 32.0), None, "Aceptar", Act::CloseSettings, true, Skin::Plain);
}

/// Dónde sale un menú que está en las dos ventanas.
fn owner() -> HWND {
    with(|a| if a.settings.0.is_null() { a.main } else { a.settings })
}

/// Menú emergente. Cada línea: (identificador, texto, marcada); con identificador 0, separador.
unsafe fn popup(owner: HWND, at: Option<Act>, lines: &[(usize, String, bool)]) -> usize {
    let lines: Vec<_> = lines.iter().map(|(id, text, on)| (*id, "", text.clone(), *on)).collect();
    popup_icons(owner, at, &lines)
}

/// Lo mismo, con un icono en cada línea.
unsafe fn popup_icons(owner: HWND, at: Option<Act>, lines: &[(usize, &str, String, bool)]) -> usize {
    let Ok(m) = CreatePopupMenu() else { return 0 };
    let fonts = with(|a| a.fonts);
    let mut icons = Vec::new();
    for (id, icon, text, on) in lines {
        if *id == 0 {
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        } else {
            let flags = if *on { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(m, flags, *id, &HSTRING::from(text.replace('&', "&&")));
            if !icon.is_empty() {
                let bmp = ui::menu_icon(&fonts, icon);
                let info = MENUITEMINFOW { cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_BITMAP, hbmpItem: bmp, ..Default::default() };
                let _ = SetMenuItemInfoW(m, *id as u32, false, &info);
                icons.push(bmp);
            }
        }
    }
    // Debajo de la zona pulsada.
    let which = (owner != with(|a| a.main)) as usize;
    let rect = at.and_then(|act| with(|a| a.zones[which].iter().find(|z| z.act == act).map(|z| z.rect)));
    let mut pt = POINT::default();
    match rect {
        Some(r) => {
            pt = POINT { x: r.left, y: r.bottom };
            let _ = ClientToScreen(owner, &mut pt);
        }
        None => {
            let _ = GetCursorPos(&mut pt);
        }
    }
    let _ = SetForegroundWindow(owner);
    let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTALIGN | TPM_TOPALIGN, pt.x, pt.y, 0, owner, None);
    let _ = DestroyMenu(m);
    for b in icons {
        let _ = DeleteObject(b);
    }
    with(|a| (a.hover, a.pressed) = (None, None));
    redraw();
    r.0 as usize
}

const PICK_SCREEN: usize = 1;
const PICK_SYSTEM: usize = 2;
const PICK_APP: usize = 1000;
const PICK_MIC: usize = 3;
const PICK_ISOLATE: usize = 4;

/// Elige los altavoces (0) o el micrófono (1) del canal que suena en esta escena.
unsafe fn pick_device(i: usize, at: Act) {
    let Some(now) = with(|a| a.cfg.channel(i).map(|c| c.id.clone())) else { return };
    let list = audio::devices(i);
    let mut lines = vec![(1, "Predeterminado de Windows".to_string(), now.is_empty())];
    lines.extend(list.iter().enumerate().map(|(k, (id, name))| (k + 2, name.clone(), *id == now)));
    let r = popup(with(|a| a.main), Some(at), &lines);
    if r > 0 {
        let id = if r == 1 { String::new() } else { list[r - 2].0.clone() };
        with(|a| {
            if let Some(c) = a.cfg.channel_mut(i) {
                (c.id, c.mute) = (id, false);
            }
        });
        save();
        push_audio();
    }
}

/// Elige el programa cuyo audio sale en un canal aparte. Se suma a los otros dos: el usuario decide
/// cuáles silencia.
unsafe fn pick_app(at: Act) {
    let old = scene().audio[2].clone();
    let is = |e: &str| old.as_ref().is_some_and(|c| c.id.eq_ignore_ascii_case(e));
    let mut apps = vec![VALORANT.to_string()];
    let mut lines = vec![(1, glyph::GAME, "VALORANT".to_string(), is(VALORANT))];
    for (title, exe) in gate::list_apps() {
        if !exe.eq_ignore_ascii_case(VALORANT) {
            let t: String = title.chars().take(40).collect();
            apps.push(exe.clone());
            lines.push((apps.len(), glyph::APP, format!("{}  ({t})", nice(&exe)), is(&exe)));
        }
    }
    // El elegido puede estar cerrado ahora.
    if let Some(c) = old.as_ref().filter(|c| !apps.iter().any(|a| a.eq_ignore_ascii_case(&c.id))) {
        apps.push(c.id.clone());
        lines.push((apps.len(), glyph::APP, format!("{}  (cerrado)", nice(&c.id)), true));
    }
    let r = popup_icons(with(|a| a.main), Some(at), &lines);
    if r == 0 {
        return;
    }
    let exe = apps[r - 1].clone();
    let name = nice(&exe);
    edit_scene(|s| s.audio[2] = Some(Channel { id: exe, mute: false, ..old.unwrap_or_default() }));
    select_source(3);
    changed();
    let both = with(|a| a.cfg.channel(0).is_some_and(|c| !c.mute));
    say(&format!("Audio de {name} aparte.{}", if both { " Silencia el de escritorio para grabar solo ese." } else { "" }));
}

/// Elige una fuente. `kind`: solo de imagen (0) o todas las que falten.
unsafe fn pick_source(at: Act, kind: Option<usize>) {
    let s = scene();
    let mut lines = Vec::new();
    let mut apps = vec![VALORANT.to_string()];
    {
        let is = |e: &str| kind.is_some() && s.video && s.exe.eq_ignore_ascii_case(e);
        lines.push((PICK_APP, glyph::GAME, "Captura de juego: VALORANT".to_string(), is(VALORANT)));
        for (title, exe) in gate::list_apps() {
            if !exe.eq_ignore_ascii_case(VALORANT) {
                let t: String = title.chars().take(40).collect();
                lines.push((PICK_APP + apps.len(), glyph::APP, format!("Captura de juego: {t} ({exe})"), is(&exe)));
                apps.push(exe);
            }
        }
        lines.push((0, "", String::new(), false));
        lines.push((PICK_SCREEN, glyph::SCREEN, "Captura de pantalla (todo)".to_string(), is("")));
    }
    if kind.is_none() {
        lines.push((0, "", String::new(), false));
        for (i, id, icon, name) in [(0, PICK_SYSTEM, glyph::SPEAKER, "Audio de escritorio"), (1, PICK_MIC, glyph::MIC, "Micrófono")] {
            if s.audio[i].is_none() {
                lines.push((id, icon, format!("{name}, solo para esta escena"), false));
            }
        }
        lines.push((PICK_ISOLATE, glyph::MUSIC, "Aislar el audio de un programa…".to_string(), false));
    }
    let r = popup_icons(with(|a| a.main), Some(at), &lines);
    if r == PICK_ISOLATE {
        return pick_app(at);
    }
    // Con el menú abierto siguen los atajos: pudo empezar una grabación.
    if r == 0 || with(|a| a.job.is_some()) {
        return;
    }
    if r == PICK_SYSTEM || r == PICK_MIC {
        act(Act::Restore(if r == PICK_SYSTEM { 1 } else { 2 }));
        return;
    }
    edit_scene(|s| match r {
        PICK_SCREEN => (s.video, s.exe) = (true, String::new()),
        _ => (s.video, s.exe) = (true, apps[r - PICK_APP].clone()),
    });
    // Lo recién elegido se ve.
    if kind.is_none() {
        edit_scene(|s| s.hidden = false);
    }
    select_source(0);
    changed();
}

fn select_source(kind: usize) {
    let i = sources(&scene()).iter().position(|l| l.0 == kind).unwrap_or(0);
    with(|a| a.source = i);
}

/// Tras cambiar la escena: guarda, actualiza el audio y la vista previa, y redibuja.
unsafe fn changed() {
    save();
    push_audio();
    push_look(0);
    scene_keys();
    show_scene();
    let (main, view) = with(|a| (a.main, a.view));
    refresh_idle(on_screen(main));
    with(|a| a.looked = None);
    reflect(on_screen(main));
    let _ = InvalidateRect(view, None, false);
    redraw();
}

unsafe fn start_rename() {
    end_rename(true);
    let (cur, main, f) = with(|a| (a.cfg.current, a.main, a.fonts));
    // La zona de la escena se conoce al dibujarla.
    let _ = InvalidateRect(main, None, false);
    let _ = UpdateWindow(main);
    let Some(r) = with(|a| a.zones[0].iter().find(|z| z.act == Act::Scene(cur)).map(|z| z.rect)) else { return };
    let Ok(e) = CreateWindowExW(
        WINDOW_EX_STYLE(0), w!("EDIT"), &HSTRING::from(scene().name), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        r.left + f.px(6.0), r.top + f.px(3.0), r.right - r.left - f.px(12.0), r.bottom - r.top - f.px(6.0),
        main, None, GetModuleHandleW(None).unwrap_or_default(), None,
    ) else {
        return;
    };
    SendMessageW(e, WM_SETFONT, WPARAM(f.normal.0 as usize), LPARAM(1));
    SendMessageW(e, 0xB1, WPARAM(0), LPARAM(-1)); // EM_SETSEL: todo
    with(|a| a.edit = Some(e));
    let _ = SetFocus(e);
}

unsafe fn end_rename(keep: bool) {
    // Se retira antes de cerrarlo: al cerrarse pierde el foco y volvería a llamar aquí.
    let Some(e) = with(|a| a.edit.take()) else { return };
    let mut b = [0u16; 200];
    let n = GetWindowTextW(e, &mut b) as usize;
    let t = String::from_utf16_lossy(&b[..n]).trim().to_string();
    let _ = DestroyWindow(e);
    if keep && !t.is_empty() {
        edit_scene(|s| s.name = t);
        save();
    }
    redraw();
}

unsafe fn open_settings() -> Result<()> {
    if !with(|a| a.settings).0.is_null() {
        return Ok(());
    }
    with(|a| a.checked.clear());
    let (main, f) = with(|a| (a.main, a.fonts));
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
    let mut r = RECT { left: 0, top: 0, right: f.px(520.0), bottom: f.px(if actualizar::enabled() { 488.0 } else { 456.0 }) };
    AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), GetDpiForSystem())?;
    let mut m = RECT::default();
    GetWindowRect(main, &mut m)?;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let s = CreateWindowExW(
        WS_EX_DLGMODALFRAME, w!("OxidoAjustes"), w!("Ajustes"), style,
        (m.left + m.right - w) / 2, (m.top + m.bottom - h) / 2, w, h, main, None, GetModuleHandleW(None)?, None,
    )?;
    dark_title(s);
    with(|a| a.settings = s);
    let _ = EnableWindow(main, false);
    let _ = ShowWindow(s, SW_SHOW);
    Ok(())
}

unsafe fn close_settings() {
    let (s, main) = with(|a| (std::mem::take(&mut a.settings), a.main));
    if !s.0.is_null() {
        // Antes de cerrarla: si no, Windows pasaría el foco a otro programa.
        let _ = EnableWindow(main, true);
        let _ = DestroyWindow(s);
        with(|a| (a.hover, a.pressed) = (None, None));
        redraw();
    }
}

unsafe fn act(what: Act) {
    end_rename(true);
    let busy = with(|a| a.job.is_some());
    match what {
        Act::Record => toggle(),
        Act::Pause => toggle_pause(),
        Act::Exit if busy && !with(|a| a.closing) => ask_close(Some(what)),
        Act::Exit => {
            let _ = PostMessageW(with(|a| a.main), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        Act::Folder => {
            let d = with(|a| a.cfg.folder.clone());
            let _ = std::fs::create_dir_all(&d);
            ShellExecuteW(with(|a| a.main), w!("open"), &HSTRING::from(d.as_os_str()), None, None, SW_SHOW);
        }
        Act::Mute(i) => {
            with(|a| {
                if let Some(c) = a.cfg.channel_mut(i) {
                    c.mute ^= true;
                }
            });
            save();
            push_audio();
        }
        Act::Isolate | Act::Device(2) => pick_app(what),
        Act::Device(i) => pick_device(i, what),
        Act::Source(i) => with(|a| a.source = i),
        Act::Preview => {
            with(|a| a.cfg.preview ^= true);
            changed();
        }
        Act::SourceProps => {
            let list = sources(&scene());
            if let Some((kind, ..)) = list.get(with(|a| a.source).min(list.len().saturating_sub(1))) {
                match *kind {
                    0 if !busy => pick_source(what, Some(0)),
                    0 => {}
                    3 => pick_app(what),
                    k => pick_device(k - 1, what),
                }
            }
        }
        Act::CloseSettings => close_settings(),
        Act::Volume(_) => {}
        // El audio se puede agregar también mientras graba; la imagen no.
        Act::Restore(k) if k < 3 && (k > 0 || !busy) => {
            // El audio propio empieza con el volumen y el dispositivo del general.
            let general = with(|a| a.cfg.audio.clone());
            edit_scene(|s| match k {
                0 => (s.video, s.exe, s.hidden) = (true, VALORANT.into(), false),
                _ => s.audio[k - 1] = Some(Channel { mute: false, ..general[k - 1].clone() }),
            });
            select_source(k);
            changed();
        }
        Act::Eye(k) => {
            edit_scene(|s| match k {
                0 => s.hidden ^= true,
                _ => {
                    if let Some(c) = &mut s.audio[k - 1] {
                        c.mute ^= true;
                    }
                }
            });
            changed();
        }
        Act::Scene(i) if i < with(|a| a.cfg.scenes.len()) => {
            if i != with(|a| a.cfg.current) {
                let ms = with(|a| if a.cfg.fade { a.cfg.fade_ms } else { 0 });
                start_fade(ms);
                with(|a| (a.cfg.current, a.source) = (i, 0));
                push_look(ms);
                changed();
            }
        }
        Act::Scene(_) => {}
        Act::Transition => {
            let now = with(|a| a.cfg.fade);
            let r = popup(with(|a| a.main), Some(what), &[(1, "Corte".into(), !now), (2, "Fundido".into(), now)]);
            if r > 0 {
                with(|a| a.cfg.fade = r == 2);
                save();
            }
        }
        Act::Duration => {
            let now = with(|a| a.cfg.fade_ms);
            let r = popup(with(|a| a.main), Some(what), &[150, 300, 500, 1000, 2000].map(|t| (t, format!("{t} ms"), t as u32 == now)));
            if r > 0 {
                with(|a| a.cfg.fade_ms = r as u32);
                save();
            }
        }
        // Lo demás no se puede cambiar mientras se graba.
        _ if busy => {}
        Act::SceneAdd => {
            with(|a| {
                let name = (1..)
                    .map(|i| if i == 1 { "Escena".to_string() } else { format!("Escena {i}") })
                    .find(|n| a.cfg.scenes.iter().all(|s| s.name != *n))
                    .unwrap();
                a.cfg.scenes.push(Scene { video: false, exe: String::new(), ..Scene::new(&name) });
                a.cfg.current = a.cfg.scenes.len() - 1;
                a.source = 0;
            });
            changed();
            start_rename();
        }
        Act::SceneDel => {
            if with(|a| a.cfg.scenes.len()) < 2 {
                return;
            }
            // Con un menú y no con un cuadro de Windows, que siempre suena.
            let q = format!("Quitar la escena «{}» (los vídeos no se tocan)", scene().name);
            let yes = popup(with(|a| a.main), Some(what), &[(1, q, false), (2, "Cancelar".into(), false)]) == 1;
            // Con el menú abierto sigue activo el atajo: pudo empezar una grabación.
            if yes && with(|a| a.job.is_none()) {
                with(|a| {
                    let old = a.cfg.scenes.remove(a.cfg.current);
                    a.message = format!("Quitaste la escena {}. Ctrl+Z la devuelve.", old.name);
                    a.removed.push(Removed::Scene(a.cfg.current, old));
                    a.cfg.current = a.cfg.current.min(a.cfg.scenes.len() - 1);
                    a.source = 0;
                });
                changed();
            }
        }
        Act::SceneUp | Act::SceneDown => {
            with(|a| {
                let c = a.cfg.current;
                let to = if what == Act::SceneUp { c.wrapping_sub(1) } else { c + 1 };
                if to < a.cfg.scenes.len() {
                    a.cfg.scenes.swap(c, to);
                    a.cfg.current = to;
                    // Las posiciones anotadas ya no valdrían.
                    a.removed.clear();
                }
            });
            changed();
        }
        Act::SourceAdd => pick_source(what, None),
        Act::Undo => {
            with(|a| match a.removed.pop() {
                Some(Removed::Scene(i, s)) => {
                    a.message = format!("Escena {} de vuelta.", s.name);
                    a.cfg.scenes.insert(i.min(a.cfg.scenes.len()), s);
                    a.cfg.current = i.min(a.cfg.scenes.len() - 1);
                }
                Some(Removed::Source(i, kind, old)) => {
                    a.cfg.current = i.min(a.cfg.scenes.len() - 1);
                    let s = &mut a.cfg.scenes[a.cfg.current];
                    match kind {
                        0 => (s.video, s.exe) = (true, old.exe),
                        k => s.audio[k - 1] = old.audio[k - 1].clone(),
                    }
                    a.message = "Fuente de vuelta.".into();
                }
                None => a.message = "No hay nada que deshacer.".into(),
            });
            with(|a| a.source = 0);
            changed();
        }
        Act::Restore(_) => {}
        Act::SourceDel => {
            let list = sources(&scene());
            if let Some((kind, _, name)) = list.get(with(|a| a.source).min(list.len().saturating_sub(1))) {
                with(|a| {
                    let old = a.cfg.scenes[a.cfg.current].clone();
                    a.removed.push(Removed::Source(a.cfg.current, *kind, old));
                    a.message = format!("Quitaste {name}. Ctrl+Z lo devuelve.");
                });
                edit_scene(|s| match kind {
                    0 => s.video = false,
                    k => s.audio[k - 1] = None,
                });
                with(|a| a.source = 0);
                changed();
            }
        }
        Act::Settings => {
            let _ = open_settings();
        }
        Act::Quality => {
            let c = with(|a| a.cfg.clone());
            let lines = quality_order(&c).map(|q| (q + 1, quality_name(&c, q), q == c.quality));
            let r = popup(owner(), Some(what), &lines);
            if r > 0 && with(|a| a.job.is_none()) {
                with(|a| a.cfg.quality = r - 1);
                save();
                figures(false);
            }
        }
        Act::Size => {
            let now = with(|a| a.cfg.height);
            let r = popup(owner(), Some(what), &HEIGHTS.map(|h| (h as usize, format!("{h}p"), h == now)));
            if r > 0 && with(|a| a.job.is_none()) {
                with(|a| a.cfg.height = r as u32);
                save();
                figures(false);
            }
        }
        Act::Fps => {
            let now = with(|a| a.cfg.fps);
            let r = popup(owner(), Some(what), &[60, 120].map(|f| (f, format!("{f} FPS"), f as u32 == now)));
            if r > 0 && with(|a| a.job.is_none()) {
                with(|a| a.cfg.fps = r as u32);
                save();
                figures(false);
            }
        }
        Act::Browse => {
            if let Ok(p) = pick_folder(with(|a| a.settings)) {
                if with(|a| a.job.is_none()) {
                    with(|a| a.cfg.folder = p);
                    save();
                }
            }
        }
        Act::Update => {
            if let Update::Found(n) = with(|a| a.update.clone()) {
                with(|a| a.update = Update::Loading(n.version.clone()));
                drop_note();
                news(move || News::Applied(actualizar::apply(&n, instalar::me())));
            }
        }
        Act::CheckNow => {
            let found = with(|a| a.update != Update::None);
            with(|a| a.checked = if found { "Hay una nueva" } else { "Buscando…" }.into());
            look_for_update(true);
        }
        Act::Updates => {
            with(|a| a.cfg.updates ^= true);
            save();
        }
        Act::Sounds => {
            with(|a| a.cfg.sounds ^= true);
            save();
        }
    }
    redraw();
}

unsafe fn toggle() {
    let busy = with(|a| {
        if a.job.is_some() {
            a.live.stop.store(true, Relaxed);
        }
        a.job.is_some()
    });
    if busy {
        say("Guardando…");
        return;
    }
    end_rename(true);
    let s = scene();
    if look_of(&s) == Look::Black {
        say(if s.video {
            "La imagen está oculta: pulsa el ojo en Fuentes para mostrarla y poder grabar."
        } else {
            "Esta escena no tiene imagen: pulsa + en Fuentes y elige un juego o la pantalla."
        });
        if with(|a| a.cfg.sounds) {
            let _ = MessageBeep(MB_ICONERROR);
        }
        return;
    }
    close_settings();
    let (dir, sounds, view) = with(|a| (a.cfg.folder.clone(), a.cfg.sounds, a.view.0 as isize));
    let opt = with(|a| Options { fps: a.cfg.fps, height: a.cfg.height, reserve: video::RESERVE, bitrate: a.cfg.bitrate(), quality: a.cfg.level() });
    if let Err(e) = std::fs::create_dir_all(&dir) {
        say(&format!("No se puede usar la carpeta: {e}"));
        return;
    }
    if video::free_space(&dir).is_some_and(|b| b < video::RESERVE * 2) {
        say("No queda sitio en el disco: libera al menos 1 GB para grabar.");
        return;
    }
    let t = GetLocalTime();
    let stem = format!(
        "{} {:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        config::file_stem(&s.name), t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    );
    // Nunca se pisa un vídeo que ya exista.
    let path = (1..)
        .map(|i| dir.join(if i == 1 { format!("{stem}.mp4") } else { format!("{stem} ({i}).mp4") }))
        .find(|p| !p.exists())
        .unwrap();
    let _ = std::fs::write(marker(), path.to_string_lossy().as_bytes());
    // La vista previa ocupa la captura de la pantalla: hay que soltarla antes.
    stop_idle();
    if sounds {
        let _ = MessageBeep(MB_OK);
    }
    with(|a| a.live = Arc::default());
    push_audio();
    push_look(0);
    let (live, p2, raw) = with(|a| (a.live.clone(), path.clone(), a.main.0 as isize));
    let thread = std::thread::spawn(move || {
        let r = record(&p2, &opt, live, Some(view));
        let _ = PostMessageW(HWND(raw as _), WM_DONE, WPARAM(0), LPARAM(0));
        r
    });
    with(|a| {
        a.job = Some(Job { thread, path });
        a.sample.2 = 0;
    });
    let _ = InvalidateRect(HWND(view as _), None, false);
    tick();
    redraw();
}

unsafe fn toggle_pause() {
    with(|a| {
        if a.job.is_some() && !a.live.stop.load(Relaxed) {
            a.live.paused.fetch_xor(true, Relaxed);
        }
    });
    redraw();
}

unsafe fn done() {
    let Some(job) = with(|a| a.job.take()) else { return };
    let name = job.path.file_name().unwrap_or_default().to_string_lossy().to_string();
    let result = join(job.thread);
    let _ = std::fs::remove_file(marker());
    let (ms, reason, closing, sounds) = with(|a| {
        let r = a.live.reason.lock().unwrap().clone();
        (a.live.ms.load(Relaxed), r, a.closing, a.cfg.sounds)
    });
    let mut good = false;
    let msg = match result {
        Ok(Ok(s)) if s.frames == 0 => {
            // El archivo quedó vacío: lo creó esta grabación y no contiene nada.
            let _ = std::fs::remove_file(&job.path);
            format!("No se grabó nada: {}", if reason.is_empty() { "estaba en pausa" } else { &reason })
        }
        Ok(Ok(s)) => {
            good = true;
            let mut m = format!("Guardado ({}): {name}", clock(ms));
            if s.dropped > 0 {
                m += &format!(". {} fotogramas perdidos de {}", s.dropped, s.frames + s.dropped);
            }
            if !s.notes.is_empty() {
                m += &format!(". {}", s.notes.join(". "));
            }
            m
        }
        Ok(Err(e)) => format!("Error al grabar: {}", e.message().trim()),
        Err(_) => "Error inesperado al grabar".into(),
    };
    with(|a| {
        a.live = Arc::default();
        a.sample.2 = 0;
    });
    push_audio();
    if sounds {
        let _ = MessageBeep(if good { MB_ICONASTERISK } else { MB_ICONERROR });
    }
    say(&msg);
    let (main, view) = with(|a| (a.main, a.view));
    let _ = InvalidateRect(view, None, false);
    if closing {
        let _ = DestroyWindow(main);
    }
}

/// Pone, cambia o quita el icono de junto al reloj. Solo existe en 2do plano.
unsafe fn tray_icon(what: NOTIFY_ICON_MESSAGE) -> bool {
    let (main, text) = with(|a| {
        let time = clock(a.live.ms.load(Relaxed));
        let text = match (&a.job, a.live.paused.load(Relaxed)) {
            (Some(_), false) => format!("Oxido: grabando {time}"),
            (Some(_), true) => format!("Oxido: en pausa {time}"),
            _ => format!("Oxido: {}", a.message),
        };
        (a.main, text)
    });
    let mut d = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: main,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };
    let mut tip = [0u16; 128];
    for (to, c) in tip[..127].iter_mut().zip(text.encode_utf16()) {
        *to = c;
    }
    d.szTip = tip;
    if what == NIM_ADD {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let (w, h) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        if let Ok(i) = LoadImageW(inst, PCWSTR(1 as _), IMAGE_ICON, w, h, LR_DEFAULTCOLOR) {
            d.uFlags |= NIF_ICON;
            d.hIcon = HICON(i.0);
        }
    }
    let ok = Shell_NotifyIconW(what, &d).as_bool();
    if !d.hIcon.is_invalid() {
        // Windows se queda con una copia.
        let _ = DestroyIcon(d.hIcon);
    }
    ok
}

/// Cerrar mientras se graba: se pregunta con un menú, que no suena.
unsafe fn ask_close(at: Option<Act>) {
    let main = with(|a| a.main);
    let r = popup_icons(main, at, &[
        (1, glyph::DOWN, "Pasar a 2do plano (sigue grabando)".into(), false),
        (2, glyph::STOP, "Parar, guardar y cerrar".into(), false),
        (0, "", String::new(), false),
        (3, "", "Cancelar".into(), false),
    ]);
    match r {
        1 => to_tray(),
        2 => {
            let _ = PostMessageW(main, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        _ => {}
    }
}

unsafe fn to_tray() {
    if with(|a| a.tray) {
        return;
    }
    end_rename(true);
    end_fade();
    close_settings();
    // Sin icono no habría cómo volver: entonces no se esconde.
    if !tray_icon(NIM_ADD) {
        say("Windows no dejó poner el icono junto al reloj.");
        return;
    }
    with(|a| a.tray = true);
    let _ = ShowWindow(with(|a| a.main), SW_HIDE);
    tick();
}

/// Al volver a verse, `WM_SHOWWINDOW` quita el icono.
unsafe fn from_tray() {
    let main = with(|a| a.main);
    let _ = ShowWindow(main, if IsIconic(main).as_bool() { SW_RESTORE } else { SW_SHOW });
    let _ = SetForegroundWindow(main);
}

unsafe fn tray_menu() {
    let (main, busy, paused) = with(|a| (a.main, a.job.is_some(), a.live.paused.load(Relaxed)));
    let line = |id, icon, text: &str| (id, icon, text.to_string(), false);
    let mut lines = vec![line(1, glyph::SCREEN, "Abrir Oxido"), line(0, "", "")];
    if busy {
        lines.push(if paused { line(2, glyph::PLAY, "Reanudar") } else { line(2, glyph::PAUSE, "Pausar") });
        lines.push(line(3, glyph::STOP, "Parar y guardar"));
        lines.push(line(4, glyph::LEAVE, "Parar, guardar y cerrar"));
    } else {
        lines.push(line(4, glyph::LEAVE, "Cerrar Oxido"));
    }
    let r = popup_icons(main, None, &lines);
    // Con el menú abierto pudo terminar o empezar una grabación con el atajo.
    let same = with(|a| a.job.is_some()) == busy;
    match r {
        1 => from_tray(),
        2 if same => toggle_pause(),
        3 if same => toggle(),
        4 => {
            let _ = PostMessageW(main, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        _ => {}
    }
}

unsafe fn pick_folder(hwnd: HWND) -> Result<PathBuf> {
    let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
    d.SetOptions(d.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
    d.Show(hwnd)?;
    let raw = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
    let p = raw.to_string().unwrap_or_default();
    CoTaskMemFree(Some(raw.0 as _));
    Ok(p.into())
}

unsafe fn set_volume(i: usize, x: i32) {
    let Some(r) = with(|a| a.zones[0].iter().find(|z| z.act == Act::Volume(i)).map(|z| z.rect)) else { return };
    let mut v = ((x - r.left) as f32 / (r.right - r.left).max(1) as f32 * 200.0).clamp(0.0, 200.0) as u32;
    // Es fácil volver al volumen original.
    if v.abs_diff(100) <= 3 {
        v = 100;
    }
    with(|a| {
        if let Some(c) = a.cfg.channel_mut(i) {
            c.vol = v;
        }
    });
    push_audio();
    redraw();
}

/// Cambia lo señalado con el ratón y redibuja solo eso.
unsafe fn hover(hwnd: HWND, which: usize, now: Option<Act>) {
    let rects: Vec<RECT> = with(|a| {
        let old = std::mem::replace(&mut a.hover, now);
        let changed = |z: &&Zone| old != now && (Some(z.act) == old || Some(z.act) == now);
        a.zones[which].iter().filter(changed).map(|z| z.rect).collect()
    });
    for r in &rects {
        let _ = InvalidateRect(hwnd, Some(r), false);
    }
}

extern "system" fn viewproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                if with(|a| a.live.presented.load(Relaxed) && a.cfg.preview) {
                    // La imagen la pone el hilo de la vista previa; se le pide que la repita.
                    let _ = ValidateRect(hwnd, None);
                    with(|a| a.live.dirty.store(true, Relaxed));
                } else {
                    paint(hwnd, None);
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                let on = with(|a| a.cfg.preview);
                let text = if on { "Quitar el vídeo de aquí" } else { "Poner el vídeo" };
                let main = with(|a| a.main);
                let top = GetWindowLongW(main, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
                match popup(main, None, &[(1, text.into(), false), (2, "Ventana siempre visible".into(), top)]) {
                    1 => act(Act::Preview),
                    2 => {
                        let to = if top { HWND_NOTOPMOST } else { HWND_TOPMOST };
                        let _ = SetWindowPos(main, to, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let which = with(|a| (a.settings == hwnd && !hwnd.0.is_null()) as usize);
        let point = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
        let hit = || {
            with(|a| {
                a.zones[which]
                    .iter()
                    .rev()
                    .find(|z| point.0 >= z.rect.left && point.0 < z.rect.right && point.1 >= z.rect.top && point.1 < z.rect.bottom)
                    .map(|z| z.act)
            })
        };
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => paint(hwnd, Some(which)),
            WM_MOUSEMOVE => {
                let h = hit();
                let pressed = with(|a| a.pressed);
                if let Some(Act::Volume(i)) = pressed {
                    set_volume(i, point.0);
                }
                hover(hwnd, which, h);
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                });
            }
            WM_MOUSELEAVE => {
                hover(hwnd, which, None);
            }
            WM_LBUTTONDOWN => {
                let h = hit();
                let _ = SetFocus(hwnd);
                with(|a| (a.pressed, a.hover) = (h, h));
                SetCapture(hwnd);
                if let Some(Act::Volume(i)) = h {
                    set_volume(i, point.0);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            WM_LBUTTONUP => {
                let p = with(|a| a.pressed.take());
                let _ = ReleaseCapture();
                if let Some(Act::Volume(_)) = p {
                    save();
                } else if let Some(p) = p.filter(|p| hit() == Some(*p)) {
                    act(p);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            WM_LBUTTONDBLCLK => match hit() {
                Some(Act::Scene(_)) if with(|a| a.job.is_none()) => start_rename(),
                Some(Act::Source(_)) => act(Act::SourceProps),
                // Dos pulsaciones seguidas en un botón son dos pulsaciones.
                Some(_) => return wndproc(hwnd, WM_LBUTTONDOWN, wp, lp),
                None => {}
            },
            // Pulsar la ventana con Ajustes abierto: Windows pitaría.
            WM_SETCURSOR if lp.0 as i16 == -2 => return LRESULT(1),
            WM_CAPTURECHANGED => with(|a| a.pressed = None),
            WM_COMMAND if (wp.0 >> 16) as u32 == EN_KILLFOCUS => end_rename(true),
            WM_CTLCOLOREDIT => {
                let dc = HDC(wp.0 as _);
                SetTextColor(dc, COLORREF(0xE9E7E6));
                SetBkColor(dc, COLORREF(0x141312));
                SetDCBrushColor(dc, COLORREF(0x141312));
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            WM_SIZE if which == 0 && wp.0 as u32 == SIZE_MINIMIZED => {
                end_rename(true);
                end_fade();
            }
            WM_SIZE if which == 0 && !with(|a| a.main).0.is_null() => {
                end_rename(true);
                end_fade();
                place_view();
                tick();
            }
            WM_GETMINMAXINFO if which == 0 => {
                let f = with(|a| a.fonts);
                let m = &mut *(lp.0 as *mut MINMAXINFO);
                m.ptMinTrackSize = POINT { x: f.px(900.0), y: f.px(580.0) };
            }
            WM_MOUSEWHEEL if which == 0 => {
                let up = (wp.0 >> 16) as i16 > 0;
                with(|a| {
                    let max = a.cfg.scenes.len().saturating_sub(ROOM);
                    a.scroll = if up { a.scroll.saturating_sub(1) } else { (a.scroll + 1).min(max) };
                });
                end_rename(true);
                redraw();
            }
            WM_HOTKEY => match wp.0 as i32 {
                k @ KEY_SCENE.. => act(Act::Scene((k - KEY_SCENE) as usize)),
                KEY_REC => toggle(),
                KEY_PAUSE => toggle_pause(),
                _ => {}
            },
            // Al volver a la ventana no se espera al siguiente repaso, que tapada es cada medio segundo.
            WM_ACTIVATE if which == 0 && hwnd == with(|a| a.main) => {
                SetTimer(hwnd, 1, 10, None);
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_TIMER if wp.0 == 2 => step_fade(),
            WM_TIMER if wp.0 == TIMER_UPDATES => {
                if with(|a| a.cfg.updates) {
                    look_for_update(false);
                }
            }
            WM_TIMER => tick(),
            WM_MOVE => end_fade(),
            WM_DONE => done(),
            WM_NEWS => on_news(*Box::from_raw(lp.0 as *mut News)),
            // La X, Alt+F4 y «Cerrar ventana» de la barra de tareas. Lo que manda WM_CLOSE directo
            // (el instalador, el Administrador de tareas) guarda y cierra sin preguntar.
            WM_SYSCOMMAND if which == 0 && wp.0 as u32 & 0xFFF0 == SC_CLOSE && with(|a| a.job.is_some() && !a.closing) => {
                ask_close(None)
            }
            // El aviso de versión nueva: pulsarlo, o su icono, abre Oxido.
            WM_TRAY if wp.0 as u32 == NOTE_ID => match lp.0 as u32 {
                NIN_BALLOONUSERCLICK | WM_LBUTTONUP | WM_RBUTTONUP => {
                    drop_note();
                    from_tray();
                }
                NIN_BALLOONTIMEOUT => drop_note(),
                _ => {}
            },
            WM_TRAY => match lp.0 as u32 {
                WM_LBUTTONUP => from_tray(),
                WM_RBUTTONUP => tray_menu(),
                // El tiempo solo se pone al día cuando alguien va a leerlo.
                WM_MOUSEMOVE => {
                    tray_icon(NIM_MODIFY);
                }
                _ => {}
            },
            // Se abrió otra vez desde el icono o con el acceso directo.
            WM_SHOWWINDOW if wp.0 != 0 && which == 0 && with(|a| std::mem::take(&mut a.tray)) => {
                tray_icon(NIM_DELETE);
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            // El Explorador se reinició y se llevó el icono.
            _ if with(|a| a.tray && msg == a.taskbar) => {
                tray_icon(NIM_ADD);
            }
            WM_CLOSE if which == 1 => close_settings(),
            WM_CLOSE => {
                end_rename(true);
                end_fade();
                // Si se cierra grabando, primero termina el archivo.
                let busy = with(|a| {
                    a.closing = true;
                    if a.job.is_some() {
                        a.live.stop.store(true, Relaxed);
                    }
                    a.job.is_some()
                });
                if busy {
                    say("Guardando…");
                } else {
                    stop_idle();
                    let _ = DestroyWindow(hwnd);
                }
            }
            // Windows se apaga: se espera a que el archivo quede bien cerrado.
            WM_ENDSESSION if wp.0 != 0 => {
                if let Some(j) = with(|a| {
                    a.live.stop.store(true, Relaxed);
                    a.job.take()
                }) {
                    let _ = join(j.thread);
                    let _ = std::fs::remove_file(marker());
                }
            }
            WM_DESTROY if which == 0 && hwnd == with(|a| a.main) => {
                if with(|a| std::mem::take(&mut a.tray)) {
                    tray_icon(NIM_DELETE);
                }
                drop_note();
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}