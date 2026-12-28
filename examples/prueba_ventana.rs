//! Prueba la ventana en un escritorio de Windows oculto: no aparece nada en la pantalla.
//! prueba_ventana.exe <carpeta con una copia de oxido.exe>

use std::path::Path;
use std::time::Duration;
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::SetKeyboardState;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe fn shot(h: HWND, file: &Path) {
    let mut r = RECT::default();
    GetWindowRect(h, &mut r).unwrap();
    let (w, hh) = (r.right - r.left, r.bottom - r.top);
    let screen = GetDC(None);
    let dc = CreateCompatibleDC(screen);
    let bmp = CreateCompatibleBitmap(screen, w, hh);
    SelectObject(dc, bmp);
    println!("captura {w}x{hh}: {}", PrintWindow(h, dc, PRINT_WINDOW_FLAGS(0)).as_bool());
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: 40, biWidth: w, biHeight: hh, biPlanes: 1, biBitCount: 32, ..Default::default()
    };
    let mut px = vec![0u8; (w * hh * 4) as usize];
    GetDIBits(dc, bmp, 0, hh as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
    let mut out = b"BM".to_vec();
    out.extend((54 + px.len() as u32).to_le_bytes());
    out.extend([0u8; 4]);
    out.extend(54u32.to_le_bytes());
    out.extend(std::slice::from_raw_parts(&bi.bmiHeader as *const _ as *const u8, 40));
    out.extend(px);
    std::fs::write(file, out).unwrap();
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("carpeta"));
    let wait = |ms| std::thread::sleep(Duration::from_millis(ms));
    let ini = || std::fs::read_to_string(dir.join("ajustes.ini")).unwrap_or_default();
    unsafe {
        let desk = CreateDesktopW(w!("OxidoPrueba"), None, None, DESKTOP_CONTROL_FLAGS(0), 0x1FF, None).unwrap();
        SetThreadDesktop(desk).unwrap();
        std::env::set_var("OXIDO_ZONAS", &dir);
        let exe = HSTRING::from(dir.join("oxido.exe").as_os_str());
        let mut name: Vec<u16> = "OxidoPrueba\0".encode_utf16().collect();
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(name.as_mut_ptr()),
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        CreateProcessW(&exe, PWSTR::null(), None, None, false, PROCESS_CREATION_FLAGS(0), None, PCWSTR::null(), &si, &mut pi).unwrap();
        let mut h = HWND::default();
        for _ in 0..50 {
            wait(100);
            if let Ok(f) = FindWindowW(w!("OxidoLigero"), None) {
                if IsWindowVisible(f).as_bool() {
                    h = f;
                    break;
                }
            }
        }
        assert!(!h.0.is_null(), "la ventana no aparece");
        // Con «actualizar»: pulsa el botón, espera al reinicio y mira que siga con sus ajustes.
        if std::env::args().nth(2).as_deref() == Some("actualizar") {
            wait(2500);
            let read = || std::fs::read_to_string(dir.join("zonas0.txt")).unwrap_or_default();
            shot(h, &dir.join("actualizar.bmp"));
            let z = read();
            let Some(l) = z.lines().find_map(|l| l.strip_prefix("Update ")) else {
                println!("FALLO no hay botón de actualizar");
                TerminateProcess(pi.hProcess, 1).unwrap();
                return;
            };
            let (x, y) = l.split_once(' ').unwrap();
            let at = LPARAM(y.parse::<isize>().unwrap() << 16 | x.parse::<isize>().unwrap());
            PostMessageW(h, WM_LBUTTONDOWN, WPARAM(1), at).unwrap();
            PostMessageW(h, WM_LBUTTONUP, WPARAM(0), at).unwrap();
            println!("la vieja se cierra: {}", WaitForSingleObject(pi.hProcess, 15000) == WAIT_OBJECT_0);
            wait(3000);
            let n = FindWindowW(w!("OxidoLigero"), None).unwrap_or_default();
            println!("la nueva se abre: {}", !n.0.is_null() && n != h && IsWindowVisible(n).as_bool());
            println!("viejo borrado: {}", !dir.join("Oxido.viejo").exists());
            println!("mensaje: {}", read().lines().last().unwrap_or(""));
            let mut pid = 0;
            GetWindowThreadProcessId(n, Some(&mut pid));
            let p = OpenProcess(PROCESS_SYNCHRONIZE, false, pid).unwrap();
            PostMessageW(n, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
            println!("y se cierra bien: {}", WaitForSingleObject(p, 5000) == WAIT_OBJECT_0);
            return;
        }
        // Con «medir»: solo el gasto con la ventana a la vista, sin grabar.
        if std::env::args().nth(2).as_deref() == Some("foto") {
            wait(2500);
            shot(h, &dir.join("foto.bmp"));
            PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
            WaitForSingleObject(pi.hProcess, 5000);
            return;
        }
        if std::env::args().nth(2).is_some() {
            wait(2000);
            let used = || {
                let (mut c, mut e, mut k, mut u) = Default::default();
                GetProcessTimes(pi.hProcess, &mut c, &mut e, &mut k, &mut u).unwrap();
                let v = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
                v(k) + v(u)
            };
            let (a, t) = (used(), std::time::Instant::now());
            wait(8000);
            println!("{:.1} % de un nucleo", (used() - a) as f64 / 1e5 / t.elapsed().as_secs_f64());
            PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
            WaitForSingleObject(pi.hProcess, 5000);
            return;
        }
        wait(700);
        let zones = |w: u32| std::fs::read_to_string(dir.join(format!("zonas{w}.txt"))).unwrap_or_default();
        let find = |w: u32, name: &str| -> Option<(i32, i32)> {
            zones(w).lines().find_map(|l| {
                let mut p = l.strip_prefix(name)?.strip_prefix(' ')?.split(' ');
                Some((p.next()?.parse().ok()?, p.next()?.parse().ok()?))
            })
        };
        let mouse = |target: HWND, msg: u32, (x, y): (i32, i32)| {
            PostMessageW(target, msg, WPARAM(1), LPARAM((y as isize) << 16 | (x as isize & 0xFFFF))).unwrap();
        };
        let click_in = |target: HWND, w: u32, name: &str| -> bool {
            wait(120);
            let Some(p) = find(w, name) else { return false };
            mouse(target, WM_LBUTTONDOWN, p);
            mouse(target, WM_LBUTTONUP, p);
            wait(180);
            true
        };
        let click = |name: &str| click_in(h, 0, name);
        let keys = |list: &[u16]| {
            for k in list {
                PostMessageW(h, WM_KEYDOWN, WPARAM(*k as usize), LPARAM(1)).unwrap();
                wait(40);
            }
            wait(200);
        };
        let menu_open = || FindWindowW(w!("#32768"), None).is_ok_and(|m| IsWindowVisible(m).as_bool());
        const DOWN: u16 = 0x28;
        const ENTER: u16 = 0x0D;
        const ESC: u16 = 0x1B;
        let mut fails = 0;
        let mut check = |what: &str, ok: bool| {
            println!("{} {what}", if ok { "BIEN " } else { "FALLO" });
            fails += !ok as u32;
        };
        let scenes = || ini().matches("[escena]").count();

        check("empieza con la escena de Valorant", find(0, "Scene(0)").is_some() && find(0, "Scene(1)").is_none());
        check("en la escena solo el juego", find(0, "Source(0)").is_some() && find(0, "Source(1)").is_none());
        check("sin menús arriba", find(0, "Menu(0)").is_none());
        check("Quitar escena apagado con una sola", find(0, "SceneDel").is_none());
        check("Pausar apagado sin grabar", find(0, "Pause").is_none());
        shot(h, &dir.join("ventana1.bmp"));

        click("Mute(1)");
        check("silenciar el micro", ini().contains("silencio_micro=1"));
        click("Mute(1)");
        check("quitar el silencio", ini().contains("silencio_micro=0"));
        let v = find(0, "Volume(0)").unwrap();
        mouse(h, WM_LBUTTONDOWN, v);
        mouse(h, WM_MOUSEMOVE, (v.0 - 60, v.1));
        mouse(h, WM_LBUTTONUP, (v.0 - 60, v.1));
        wait(200);
        let vol: u32 = ini().lines().find_map(|l| l.strip_prefix("volumen_pc=")?.parse().ok()).unwrap();
        check(&format!("arrastrar el volumen ({vol})"), vol > 10 && vol < 95);

        click("SceneAdd");
        wait(200);
        let edit = FindWindowExW(h, None, w!("EDIT"), None).unwrap_or_default();
        check("Agregar abre el cuadro del nombre", scenes() == 2 && !edit.0.is_null());
        let t = HSTRING::from("Práctica ñ");
        SendMessageW(edit, WM_SETTEXT, WPARAM(0), LPARAM(t.as_ptr() as isize));
        PostMessageW(edit, WM_KEYDOWN, WPARAM(ENTER as usize), LPARAM(1)).unwrap();
        wait(250);
        check("el nombre se guarda", ini().contains("nombre=Práctica ñ"));
        check("la escena nueva no tiene imagen", ini().contains("nombre=Práctica ñ\nimagen=0"));
        click("Record");
        check("sin imagen avisa y no graba", zones(0).contains("no tiene imagen") && find(0, "Pause").is_none());

        click("SourceAdd");
        check("+ en Fuentes abre el menú", menu_open());
        shot(FindWindowW(w!("#32768"), None).unwrap(), &dir.join("menu.bmp"));
        keys(&[DOWN, ENTER]);
        check("elegir la primera: VALORANT", ini().contains("nombre=Práctica ñ\nimagen=1\nprograma=VALORANT-Win64-Shipping.exe"));
        click("SourceDel");
        check("quitar la fuente de imagen", ini().contains("nombre=Práctica ñ\nimagen=0"));
        click("SourceAdd");
        keys(&[ESC]);
        check("Escape cierra el menú sin cambios", !menu_open() && ini().contains("nombre=Práctica ñ\nimagen=0"));
        click("Scene(0)");
        click("SourceAdd");
        keys(&[ESC]);
        // Ctrl+Z de verdad: se comparte el estado del teclado con la ventana.
        let undo = || {
            let (me, it) = (GetCurrentThreadId(), GetWindowThreadProcessId(h, None));
            let _ = AttachThreadInput(me, it, true);
            let mut k = [0u8; 256];
            k[0x11] = 0x80;
            let _ = SetKeyboardState(&k);
            keys(&[0x5A]);
            let _ = SetKeyboardState(&[0u8; 256]);
            let _ = AttachThreadInput(me, it, false);
        };
        let v0 = ini();
        check("el audio general no está en la escena", !v0.contains("audio_propio") && find(0, "Device(0)").is_some() && find(0, "Device(1)").is_some());
        click("SourceAdd");
        keys(&[DOWN, DOWN, DOWN, ENTER]);
        check("audio del PC propio: solo se graba ese", ini().contains("audio_propio=pc") && find(0, "Volume(1)").is_none() && find(0, "Restore(2)").is_some());
        shot(h, &dir.join("ventana5.bmp"));
        click("Restore(2)");
        check("y el micro propio", ini().contains("audio_propio=micro") && find(0, "Source(2)").is_some());
        click("Eye(2)");
        check("el ojo silencia el micro de la escena", ini().matches("silencio_micro=1").count() == 1 && ini().starts_with(v0.split("\n[escena]").next().unwrap()));
        for _ in 0..2 {
            click("Source(1)");
            click("SourceDel");
        }
        check("quitarlo vuelve al audio general", ini() == v0);
        click("Source(0)");
        click("SourceDel");
        check("quitar el juego", ini().matches("imagen=0").count() == 2 && find(0, "Restore(0)").is_some());
        undo();
        check("Ctrl+Z lo devuelve", ini() == v0);
        for i in 0..2 {
            click(&format!("Device({i})"));
            check(&format!("el engranaje {i} abre los dispositivos"), menu_open());
            keys(&[DOWN, DOWN, ENTER]);
            let key = ["\npc_id={", "\nmicro_id={"][i];
            check("se elige uno", ini().contains(key));
            click(&format!("Device({i})"));
            keys(&[DOWN, ENTER]);
            check("y se vuelve al de Windows", ini() == v0);
        }
        // Aislar un programa: se suma a los dos generales.
        click("Isolate");
        check("Aislar audio abre la lista", menu_open());
        keys(&[DOWN, ENTER]);
        check("sale el tercer canal", ini().contains("audio_aislado=VALORANT-Win64-Shipping.exe") && (0..3).all(|i| find(0, &format!("Volume({i})")).is_some()));
        check("y en Fuentes", find(0, "Source(1)").is_some() && find(0, "Eye(3)").is_some());
        click("Mute(0)");
        check("silenciar solo el escritorio", ini().contains("silencio_pc=1") && ini().contains("silencio_micro=0") && ini().contains("silencio_aislado=0"));
        shot(h, &dir.join("ventana10.bmp"));
        click("Mute(0)");
        click("Mute(2)");
        check("silenciar solo el programa", ini().contains("silencio_pc=0") && ini().contains("silencio_aislado=1"));
        click("Eye(3)");
        check("el ojo lo devuelve", ini().contains("silencio_aislado=0"));
        click("SourceDel");
        check("quitarlo deja todo como estaba", ini() == v0 && find(0, "Volume(2)").is_none());
        undo();
        check("Ctrl+Z lo trae", ini().contains("audio_aislado="));
        click("Source(1)");
        click("SourceDel");
        click("SourceAdd");
        keys(&[DOWN; 5]);
        keys(&[ENTER]);
        check("desde + también se llega a la lista", menu_open());
        keys(&[ESC]);
        check("y Escape no cambia nada", ini() == v0);
        click("Source(0)");
        click("Eye(0)");
        check("el ojo oculta la imagen", ini().contains("imagen_oculta=1"));
        shot(h, &dir.join("ventana6.bmp"));
        click("Record");
        check("con la imagen oculta avisa y no graba", zones(0).contains("está oculta") && find(0, "Pause").is_none());
        click("Eye(0)");
        check("el ojo la vuelve a mostrar", ini() == v0);
        click("Transition");
        keys(&[DOWN, ENTER]);
        check("transición: corte", ini().contains("\nfundido=0") && find(0, "Duration").is_none());
        click("Transition");
        keys(&[DOWN, DOWN, ENTER]);
        click("Duration");
        keys(&[DOWN, DOWN, DOWN, ENTER]);
        check("fundido de 500 ms", ini().contains("\nfundido=1\nfundido_ms=500\n"));
        let overlay = || FindWindowW(w!("STATIC"), None).is_ok_and(|o| IsWindowVisible(o).as_bool());
        click("Scene(1)");
        check("al cambiar de escena hay un fundido", overlay());
        wait(900);
        check("y termina solo", ini().contains("actual=1") && !overlay());
        // Win+D: minimiza todo; también en mitad de un fundido.
        let alive = || WaitForSingleObject(pi.hProcess, 0) == WAIT_TIMEOUT;
        for (what, order) in [("minimizar", SC_MINIMIZE), ("en mitad de un fundido", SC_MINIMIZE)] {
            if what != "minimizar" {
                click("Scene(0)");
                click("Scene(1)");
            }
            PostMessageW(h, WM_SYSCOMMAND, WPARAM(order as usize), LPARAM(0)).unwrap();
            wait(1200);
            check(&format!("{what}: sigue abierto"), alive() && IsIconic(h).as_bool());
            if !alive() {
                return;
            }
            PostMessageW(h, WM_SYSCOMMAND, WPARAM(SC_RESTORE as usize), LPARAM(0)).unwrap();
            wait(800);
            check(&format!("{what}: vuelve"), alive() && !IsIconic(h).as_bool() && find(0, "Scene(1)").is_some());
        }
        PostMessageW(h, WM_HOTKEY, WPARAM(10), LPARAM(0)).unwrap();
        wait(1000);
        check("atajo de la primera escena", ini().contains("actual=0"));
        for _ in 0..6 {
            click("SceneAdd");
            click("Record");
        }
        check("ocho escenas, se ve la última", scenes() == 8 && find(0, "Scene(7)").is_some() && find(0, "Scene(0)").is_none());
        for _ in 0..9 {
            PostMessageW(h, WM_MOUSEWHEEL, WPARAM(120 << 16), LPARAM(0)).unwrap();
        }
        wait(200);
        check("la rueda sube la lista", find(0, "Scene(0)").is_some() && find(0, "Scene(7)").is_none());
        shot(h, &dir.join("ventana7.bmp"));
        for _ in 0..6 {
            click("SceneDel");
            keys(&[DOWN, ENTER]);
        }
        check("quitarlas otra vez", scenes() == 2);
        click("Scene(0)");
        wait(900);
        click("Scene(1)");
        click("SceneUp");
        check("subir la escena", ini().find("Práctica").unwrap() < ini().find("nombre=Valorant").unwrap());
        shot(h, &dir.join("ventana2.bmp"));

        // Lo mismo desde la ventana principal, sin abrir Ajustes.
        for (name, downs, mark) in [("Size", 3, "altura=720"), ("Quality", 1, "calidad=3"), ("Fps", 1, "fps=60")] {
            click(name);
            let mut k = vec![DOWN; downs];
            k.push(ENTER);
            keys(&k);
            check(&format!("en la principal: {mark}"), ini().contains(mark));
        }
        shot(h, &dir.join("ventana8.bmp"));

        click("Settings");
        let set = FindWindowW(w!("OxidoAjustes"), None).unwrap_or_default();
        check("Ajustes se abre", !set.0.is_null());
        wait(300);
        for (name, downs, mark) in [("Quality", 3, "calidad=3"), ("Quality", 1, "calidad=0"), ("Quality", 4, "calidad=2"), ("Quality", 2, "calidad=1"),
            ("Size", 2, "altura=900"), ("Size", 4, "altura=480"), ("Size", 1, "altura=1080"), ("Fps", 1, "fps=60"), ("Fps", 2, "fps=120")] {
            click_in(set, 1, name);
            let mut k = vec![DOWN; downs];
            k.push(ENTER);
            keys(&k);
            check(mark, ini().contains(mark));
        }
        check("de serie no suena", ini().contains("pitidos=0"));
        click_in(set, 1, "Sounds");
        check("se puede activar", ini().contains("pitidos=1"));
        click_in(set, 1, "Sounds");
        check("sin sonidos", ini().contains("pitidos=0"));
        click_in(set, 1, "Preview");
        check("vista previa apagada", ini().contains("vista_previa=0"));
        click_in(set, 1, "Preview");
        check("vista previa encendida", ini().contains("vista_previa=1"));
        shot(set, &dir.join("ventana3.bmp"));
        click_in(set, 1, "CloseSettings");
        check("Ajustes se cierra", FindWindowW(w!("OxidoAjustes"), None).is_err());

        // Aquí Windows no deja captar la pantalla: se comprueba que avisa y no se cuelga.
        click(if find(0, "Scene(1)").is_some() { "Scene(1)" } else { "Scene(0)" });
        let p = find(0, "Record").unwrap();
        mouse(h, WM_LBUTTONDOWN, p);
        mouse(h, WM_LBUTTONUP, p);
        wait(15);
        shot(h, &dir.join("ventana9.bmp"));
        wait(1500);
        check("si no puede captar, lo dice", zones(0).contains("Error al grabar") && find(0, "Record").is_some());
        check("y no deja archivos", std::fs::read_dir(dir.join("videos")).unwrap().count() == 0);

        click("SceneUp");
        click("Scene(1)");
        click("SceneDel");
        check("pregunta antes de quitar", menu_open() && scenes() == 2);
        keys(&[DOWN, ENTER]);
        wait(400);
        check("Quitar escena", scenes() == 1 && ini().contains("nombre=Valorant"));
        undo();
        check("Deshacer devuelve la escena", scenes() == 2 && ini().contains("Práctica"));
        SetWindowPos(h, None, 0, 0, 900, 580, SWP_NOMOVE | SWP_NOZORDER).unwrap();
        wait(300);
        shot(h, &dir.join("ventana4.bmp"));
        PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        let closed = WaitForSingleObject(pi.hProcess, 5000) == WAIT_OBJECT_0;
        let mut code = 9u32;
        let _ = GetExitCodeProcess(pi.hProcess, &mut code);
        check("se cierra bien", closed && code == 0);
        if !closed {
            let _ = TerminateProcess(pi.hProcess, 1);
        }
        println!("fallos: {fails}");
    }
}
