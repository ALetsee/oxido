//! Instalador y desinstalador. Es el mismo programa: si su archivo se llama «Instalar…», se instala.
//! Todo va en la carpeta del usuario, sin pedir permisos de administrador.
//! Nunca cierra un Oxido abierto: podría estar grabando.

use std::path::{Path, PathBuf};
use windows::core::{w, Error, Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const NAME: &str = "Oxido";
const EXE: &str = "Oxido.exe";
const LINK: &str = "Oxido.lnk";

/// Lo único que se borra al desinstalar.
const FILES: [&str; 6] = ["Oxido.nuevo", "ajustes.ini", "ajustes.tmp", "fallo.txt", "Oxido.viejo", EXE];
/// Hasta la 0.7.1 se llamaba Grabador. Esto es lo que dejó aquella instalación.
const OLD_EXE: &str = "Grabador.exe";
const OLD_FILES: [&str; 6] = ["Grabador.nuevo", "Grabador.viejo", "grabador.ico", "ajustes.ini", "ajustes.tmp", "fallo.txt"];

/// Dónde está este programa. Se apunta al arrancar: al actualizarse cambia de nombre en marcha y
/// Windows puede dar después la ruta de la versión vieja.
pub fn me() -> &'static Path {
    static ME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ME.get_or_init(|| std::env::current_exe().unwrap_or_default())
}

/// La ventana de Oxido, si está abierto; también la de cuando se llamaba Grabador.
pub unsafe fn window() -> Option<HWND> {
    [w!("OxidoLigero"), w!("GrabadorLigero")].into_iter().find_map(|c| FindWindowW(c, None).ok())
}

struct Places {
    dir: PathBuf,
    links: [PathBuf; 2],
    key: HSTRING,
    /// Los de cuando se llamaba Grabador.
    old_dir: PathBuf,
    old_links: [PathBuf; 2],
    old_key: HSTRING,
    /// Las pruebas no enseñan nada ni tocan lo de verdad.
    test: bool,
}

unsafe fn known(id: &windows::core::GUID) -> Result<PathBuf> {
    let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as _));
    Ok(s.into())
}

unsafe fn places() -> Result<Places> {
    let key = |name: &str| HSTRING::from(format!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{name}"));
    if let Some(d) = std::env::var_os("OXIDO_PRUEBA").map(PathBuf::from) {
        return Ok(Places {
            dir: d.join("programa"),
            links: [d.join("escritorio.lnk"), d.join("menu.lnk")],
            key: key("OxidoPrueba"),
            old_dir: d.join("programa_viejo"),
            old_links: [d.join("escritorio_viejo.lnk"), d.join("menu_viejo.lnk")],
            old_key: key("GrabadorPrueba"),
            test: true,
        });
    }
    let (desk, menu) = (known(&FOLDERID_Desktop)?, known(&FOLDERID_Programs)?);
    let programs = known(&FOLDERID_LocalAppData)?.join("Programs");
    Ok(Places {
        dir: programs.join("Oxido"),
        links: [desk.join(LINK), menu.join(LINK)],
        key: key("Oxido"),
        old_dir: programs.join("Grabador"),
        old_links: [desk.join("Grabador.lnk"), menu.join("Grabador.lnk")],
        old_key: key("Grabador"),
        test: false,
    })
}

/// Cuadro de Windows. Con icono propio no suena.
unsafe fn ask(text: &str, buttons: MESSAGEBOX_STYLE) -> bool {
    let text = HSTRING::from(text);
    let r = MessageBoxIndirectW(&MSGBOXPARAMSW {
        cbSize: std::mem::size_of::<MSGBOXPARAMSW>() as u32,
        hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
        lpszText: PCWSTR(text.as_ptr()),
        lpszCaption: w!("Oxido"),
        dwStyle: buttons | MB_USERICON | MB_SETFOREGROUND,
        lpszIcon: PCWSTR(1 as _),
        ..Default::default()
    });
    r == IDYES || r == IDOK
}

unsafe fn shortcut(link: &Path, exe: &Path) -> Result<()> {
    let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
    l.SetPath(&HSTRING::from(exe.as_os_str()))?;
    l.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap().as_os_str()))?;
    l.SetDescription(w!("Graba tus partidas sin gastar casi nada"))?;
    l.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)
}

unsafe fn set(key: &HSTRING, name: PCWSTR, value: &str) -> Result<()> {
    let v = HSTRING::from(value);
    // Con el cero final.
    RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_SZ.0, Some(v.as_ptr() as _), (v.len() as u32 + 1) * 2).ok()
}

fn io(what: &str, e: std::io::Error) -> Error {
    Error::new(E_FAIL, format!("{what}: {e}"))
}

/// Cambia `exe` por una versión nueva. Si falla, deja la anterior en su sitio.
/// Un programa abierto no se puede pisar, pero sí cambiar de nombre: sigue funcionando.
pub fn swap(exe: &Path, write: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<()> {
    let (new, old) = (exe.with_file_name("Oxido.nuevo"), exe.with_file_name("Oxido.viejo"));
    if let Err(e) = write(&new) {
        let _ = std::fs::remove_file(&new);
        return Err(io("No se pudo copiar el programa", e));
    }
    let _ = std::fs::remove_file(&old);
    if exe.exists() {
        std::fs::rename(exe, &old).map_err(|e| io("No se pudo cambiar la versión anterior", e))?;
    }
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(io("No se pudo poner la versión nueva", e));
    }
    let _ = std::fs::remove_file(&old);
    Ok(())
}

/// Primer arranque tras actualizarse: espera a que se cierre la versión anterior y la borra.
/// Devuelve `true` si se ha mudado a la carpeta nueva y ya ha abierto el programa allí.
pub unsafe fn after_update(pid: u32) -> bool {
    if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
        WaitForSingleObject(h, 20_000);
        let _ = CloseHandle(h);
    }
    for old in ["Oxido.viejo", "Grabador.viejo"] {
        let _ = std::fs::remove_file(me().with_file_name(old));
    }
    if let Ok(p) = places() {
        if me().parent() == Some(p.dir.as_path()) {
            let _ = set(&p.key, w!("DisplayVersion"), env!("CARGO_PKG_VERSION"));
        } else if me().parent() == Some(p.old_dir.as_path()) {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if let Ok(exe) = copy_all(&p, false) {
                let me = std::process::id().to_string();
                if std::process::Command::new(exe).arg("--esperar").arg(me).spawn().is_ok() {
                    return true;
                }
            }
        }
    }
    refresh_icons();
    false
}

/// Quita la instalación de cuando se llamaba Grabador, si ya hay una nueva. Nunca una abierta ni
/// con una grabación por recuperar: se intentará otra vez al volver a abrir.
pub unsafe fn leave_old() {
    let Ok(p) = places() else { return };
    let old = &p.old_dir;
    if !old.exists() || !p.dir.join(EXE).exists() || old.join("grabando.txt").exists() {
        return;
    }
    let exe = old.join(OLD_EXE);
    // Windows no deja borrar un programa abierto.
    if exe.exists() && std::fs::remove_file(&exe).is_err() {
        return;
    }
    for f in OLD_FILES {
        let _ = std::fs::remove_file(old.join(f));
    }
    let _ = std::fs::remove_dir(old); // solo si quedó vacía
    let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &p.old_key);
}

/// Windows guarda los iconos: sin avisarle seguiría enseñando el de la versión anterior.
unsafe fn refresh_icons() {
    SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
}

/// Con `links` crea los accesos directos; sin él, solo cambia los que el usuario conserve.
unsafe fn copy_all(p: &Places, links: bool) -> Result<PathBuf> {
    let me = me();
    std::fs::create_dir_all(&p.dir).map_err(|e| io("No se pudo crear la carpeta", e))?;
    let exe = p.dir.join(EXE);
    swap(&exe, |to| std::fs::copy(me, to).map(|_| ()))?;
    // Conserva las escenas: las ya instaladas, las de cuando se llamaba Grabador o, si no hay, las
    // que estén junto al instalador.
    let ini = p.dir.join("ajustes.ini");
    let near = [p.old_dir.join("ajustes.ini"), me.with_file_name("ajustes.ini")];
    if let Some(near) = near.iter().find(|n| !ini.exists() && n.exists()) {
        std::fs::copy(near, &ini).map_err(|e| io("No se pudieron copiar los ajustes", e))?;
    }

    for (old, new) in p.old_links.iter().zip(&p.links) {
        if links || old.exists() || new.exists() {
            shortcut(new, &exe)?;
            let _ = std::fs::remove_file(old);
        }
    }
    set(&p.key, w!("DisplayName"), NAME)?;
    set(&p.key, w!("DisplayVersion"), env!("CARGO_PKG_VERSION"))?;
    set(&p.key, w!("DisplayIcon"), &exe.to_string_lossy())?;
    set(&p.key, w!("InstallLocation"), &p.dir.to_string_lossy())?;
    set(&p.key, w!("UninstallString"), &format!("\"{}\" --desinstalar", exe.display()))?;
    let one = 1u32;
    for n in [w!("NoModify"), w!("NoRepair")] {
        RegSetKeyValueW(HKEY_CURRENT_USER, &p.key, n, REG_DWORD.0, Some(&one as *const _ as _), 4).ok()?;
    }
    refresh_icons();
    Ok(exe)
}

pub fn wanted() -> bool {
    me().file_stem().is_some_and(|s| s.to_string_lossy().to_lowercase().starts_with("instalar"))
}

pub unsafe fn install() -> Result<()> {
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let p = places()?;
    let again = p.dir.join(EXE).exists() || p.old_dir.join(OLD_EXE).exists();
    let q = if again {
        "¿Actualizar Oxido?\n\nTus escenas, ajustes y vídeos se quedan como están."
    } else {
        "¿Instalar Oxido?\n\nSe instala solo para tu usuario y tendrás un acceso directo en el escritorio y en el menú Inicio."
    };
    if !p.test && !ask(q, MB_YESNO) {
        return Ok(());
    }
    let exe = copy_all(&p, true)?;
    leave_old();
    if p.test {
        return Ok(());
    }
    if window().is_some() {
        ask("Instalado.\n\nYa tienes Oxido abierto. Cuando termines de grabar, ciérralo y abre el del escritorio.", MB_OK);
    } else {
        ShellExecuteW(None, w!("open"), &HSTRING::from(exe.as_os_str()), None, None, SW_SHOW);
    }
    Ok(())
}

pub unsafe fn uninstall() -> Result<()> {
    let p = places()?;
    // Solo se borra a sí mismo si está donde lo puso el instalador.
    if me().parent() != Some(p.dir.as_path()) {
        return Err(Error::new(E_FAIL, "Este Oxido no se puso con el instalador: basta con borrar su carpeta."));
    }
    if p.dir.join("grabando.txt").exists() || (!p.test && window().is_some()) {
        return Err(Error::new(E_FAIL, "Oxido está abierto. Ciérralo y vuelve a intentarlo."));
    }
    if !p.test && !ask("¿Quitar Oxido?\n\nSe borran el programa y sus ajustes. Tus vídeos no se tocan.", MB_YESNO) {
        return Ok(());
    }
    for l in p.links.iter().chain(&p.old_links) {
        let _ = std::fs::remove_file(l);
    }
    let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &p.key);
    for f in FILES {
        let _ = std::fs::remove_file(p.dir.join(f));
    }
    // El programa no puede borrarse mientras corre: lo termina Windows un momento después. La
    // carpeta solo se quita si quedó vacía.
    use std::os::windows::process::CommandExt;
    let d = p.dir.display();
    let _ = std::process::Command::new("cmd.exe")
        .raw_arg(format!("/d /c \"ping -n 3 127.0.0.1 >nul & del /q \"{d}\\Oxido.exe\" & rmdir \"{d}\"\""))
        .current_dir(std::env::temp_dir())
        .creation_flags(0x0800_0000) // sin ventana
        .spawn();
    if !p.test {
        ask("Oxido se ha quitado.", MB_OK);
    }
    Ok(())
}
