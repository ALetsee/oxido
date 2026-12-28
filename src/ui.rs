//! Dibujo de la ventana: colores, textos, iconos y zonas que se pueden pulsar.
//! Las medidas son píxeles a 96 ppp; `Fonts::scale` las adapta a la pantalla.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;

pub const BG: u32 = 0x121314;
/// Detrás de la vista previa.
pub const STAGE: u32 = 0x0B0C0D;
/// Paneles y barras.
pub const DOCK: u32 = 0x1B1C1E;
/// Cabecera de un panel.
pub const HEAD: u32 = 0x232527;
pub const FIELD: u32 = 0x121314;
pub const BUTTON: u32 = 0x2A2C2F;
pub const HOVER: u32 = 0x35373B;
pub const LINE: u32 = 0x303236;
/// Borde de lo que guarda un valor.
pub const EDGE: u32 = 0x3C3F44;
/// El óxido del icono. Solo para marcar lo elegido o lo encendido, nunca detrás de un texto.
pub const ACCENT: u32 = 0xC8682F;
/// Fila elegida.
pub const PICKED: u32 = 0x34373C;
/// Botón encendido.
pub const ON: u32 = 0x3A2A20;
pub const ON_HOT: u32 = 0x4A3526;
pub const TEXT: u32 = 0xE6E7E9;
pub const DIM: u32 = 0xA0A3A9;
pub const FAINT: u32 = 0x8A8E95;
/// Solo lo apagado.
pub const OFF: u32 = 0x62666D;
pub const RED: u32 = 0xC93A3A;
pub const RED_HOT: u32 = 0xD0403D;
/// Rojo para marcas pequeñas sobre fondo oscuro.
pub const RED_MARK: u32 = 0xE05A55;
pub mod glyph {
    pub const ADD: &str = "\u{E710}";
    pub const REMOVE: &str = "\u{E738}";
    pub const GEAR: &str = "\u{E713}";
    pub const UP: &str = "\u{E70E}";
    pub const DOWN: &str = "\u{E70D}";
    pub const SPEAKER: &str = "\u{E767}";
    pub const MUTED: &str = "\u{E74F}";
    pub const MIC: &str = "\u{E720}";
    pub const GAME: &str = "\u{E7FC}";
    pub const SCREEN: &str = "\u{E7F4}";
    pub const EYE: &str = "\u{E7B3}";
    pub const PAUSE: &str = "\u{E769}";
    pub const STOP: &str = "\u{E71A}";
    pub const PLAY: &str = "\u{E768}";
    pub const FOLDER: &str = "\u{E838}";
    pub const LEAVE: &str = "\u{E7E8}";
    /// Un programa cualquiera, y el audio de uno solo.
    pub const APP: &str = "\u{ECAA}";
    pub const MUSIC: &str = "\u{E8D6}";
}

/// Lo que ocurre al pulsar una zona.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Scene(usize),
    SceneAdd,
    SceneDel,
    SceneUp,
    SceneDown,
    Source(usize),
    SourceAdd,
    SourceDel,
    SourceProps,
    /// Oculta la imagen (0) o silencia el audio propio de la escena: 1 el del PC, 2 el micrófono,
    /// 3 el de un solo programa.
    Eye(usize),
    Transition,
    Duration,
    /// Agrega a la escena: 0 el juego, 1 el audio del PC, 2 el micrófono.
    Restore(usize),
    /// Elegir el programa cuyo audio se aísla.
    Isolate,
    Undo,
    /// Elegir altavoces (0), micrófono (1) o programa (2).
    Device(usize),
    Mute(usize),
    Volume(usize),
    Record,
    Pause,
    Settings,
    Folder,
    Exit,
    /// Resolución del vídeo.
    Size,
    Quality,
    Fps,
    Browse,
    Sounds,
    Preview,
    CloseSettings,
    /// Buscar al abrir, y poner la versión nueva.
    Updates,
    CheckNow,
    Update,
}

pub struct Zone {
    pub rect: RECT,
    pub act: Act,
}

#[derive(Clone, Copy)]
pub struct Fonts {
    pub scale: f32,
    pub normal: HFONT,
    pub bold: HFONT,
    /// Título de un panel.
    pub title: HFONT,
    pub small: HFONT,
    pub icons: HFONT,
    pub chevron: HFONT,
}

impl Fonts {
    pub unsafe fn new(dpi: u32) -> Fonts {
        // Con GDI+ las esquinas salen suaves; si no arrancara, solo faltarían los fondos.
        let mut token = 0;
        GdiplusStartup(&mut token, &GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() }, std::ptr::null_mut());
        let scale = dpi as f32 / 96.0;
        let f = |size: f32, weight, face: PCWSTR, quality: FONT_QUALITY| {
            CreateFontW(
                -(size * scale).round() as i32, 0, 0, 0, weight, 0, 0, 0,
                DEFAULT_CHARSET.0 as u32, 0, 0, quality.0 as u32, 0, face,
            )
        };
        Fonts {
            scale,
            normal: f(13.0, 400, w!("Segoe UI"), CLEARTYPE_QUALITY),
            bold: f(13.0, 600, w!("Segoe UI Semibold"), CLEARTYPE_QUALITY),
            title: f(12.0, 600, w!("Segoe UI Semibold"), CLEARTYPE_QUALITY),
            small: f(11.0, 400, w!("Segoe UI"), CLEARTYPE_QUALITY),
            // Sin ClearType: en un icono se le ven los bordes de colores.
            icons: f(16.0, 400, w!("Segoe MDL2 Assets"), ANTIALIASED_QUALITY),
            chevron: f(10.0, 400, w!("Segoe MDL2 Assets"), ANTIALIASED_QUALITY),
        }
    }

    pub fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }
}

fn color(rgb: u32) -> COLORREF {
    COLORREF((rgb & 0xFF) << 16 | rgb & 0xFF00 | rgb >> 16)
}

/// Rectángulo en medidas lógicas: x, y, ancho, alto.
#[derive(Clone, Copy)]
pub struct R(pub f32, pub f32, pub f32, pub f32);

/// Aspecto de un botón.
#[derive(Clone, Copy, PartialEq)]
pub enum Skin {
    Plain,
    /// Activado.
    On,
}

pub struct Painter<'a> {
    pub dc: HDC,
    pub fonts: Fonts,
    pub zones: &'a mut Vec<Zone>,
    pub hover: Option<Act>,
    pub pressed: Option<Act>,
    /// Dónde están los medidores, para redibujar solo eso.
    pub meters: Vec<(usize, RECT)>,
}

impl Painter<'_> {
    /// Si algo de `r` hay que redibujarlo.
    pub fn needed(&self, r: R) -> bool {
        unsafe { RectVisible(self.dc, &self.rect(r)).as_bool() }
    }

    pub fn rect(&self, r: R) -> RECT {
        let f = &self.fonts;
        RECT { left: f.px(r.0), top: f.px(r.1), right: f.px(r.0 + r.2), bottom: f.px(r.1 + r.3) }
    }

    pub fn fill(&self, r: R, rgb: u32) {
        if !self.needed(r) {
            return;
        }
        unsafe {
            SetDCBrushColor(self.dc, color(rgb));
            FillRect(self.dc, &self.rect(r), HBRUSH(GetStockObject(DC_BRUSH).0));
        }
    }

    /// Rectángulo con las esquinas redondeadas y sin dientes de sierra.
    pub fn round(&self, r: R, radius: f32, rgb: u32, border: Option<u32>) {
        if !self.needed(r) {
            return;
        }
        let q = self.rect(r);
        // El borde de un píxel cae en el centro de los píxeles.
        let edge = if border.is_some() { 0.5 } else { 0.0 };
        let (x, y) = (q.left as f32 + edge, q.top as f32 + edge);
        let (w, h) = ((q.right - q.left) as f32 - edge * 2.0, (q.bottom - q.top) as f32 - edge * 2.0);
        let d = (radius * self.fonts.scale * 2.0).min(w).min(h);
        if d <= 0.0 {
            return;
        }
        unsafe {
            let (mut g, mut path, mut brush) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            if GdipCreateFromHDC(self.dc, &mut g) != Status(0) {
                return;
            }
            GdipSetSmoothingMode(g, SmoothingMode(4)); // AntiAlias
            GdipSetPixelOffsetMode(g, PixelOffsetMode(4)); // Half: las coordenadas son bordes de píxel
            GdipCreatePath(FillMode(0), &mut path);
            for (ax, ay, from) in [(x, y, 180.0), (x + w - d, y, 270.0), (x + w - d, y + h - d, 0.0), (x, y + h - d, 90.0)] {
                GdipAddPathArc(path, ax, ay, d, d, from, 90.0);
            }
            GdipClosePathFigure(path);
            GdipCreateSolidFill(0xFF00_0000 | rgb, &mut brush);
            GdipFillPath(g, brush as _, path);
            GdipDeleteBrush(brush as _);
            if let Some(b) = border {
                let mut pen = std::ptr::null_mut();
                GdipCreatePen1(0xFF00_0000 | b, 1.0, Unit(2), &mut pen);
                GdipDrawPath(g, pen, path);
                GdipDeletePen(pen);
            }
            GdipDeletePath(path);
            GdipDeleteGraphics(g);
        }
    }

    pub fn text(&self, r: R, s: &str, font: HFONT, rgb: u32, how: DRAW_TEXT_FORMAT) {
        if !self.needed(r) {
            return;
        }
        unsafe {
            SelectObject(self.dc, font);
            SetBkMode(self.dc, TRANSPARENT);
            SetTextColor(self.dc, color(rgb));
            let mut t: Vec<u16> = s.encode_utf16().collect();
            if t.is_empty() {
                return;
            }
            let base = if how.contains(DT_WORDBREAK) { DT_NOPREFIX } else { DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS };
            DrawTextW(self.dc, &mut t, &mut self.rect(r), base | how);
        }
    }

    /// Ancho de un texto en medidas lógicas.
    pub fn width(&self, s: &str, font: HFONT) -> f32 {
        let t: Vec<u16> = s.encode_utf16().collect();
        let mut z = SIZE::default();
        unsafe {
            SelectObject(self.dc, font);
            let _ = GetTextExtentPoint32W(self.dc, &t, &mut z);
        }
        z.cx as f32 / self.fonts.scale
    }

    pub fn label(&self, r: R, s: &str) {
        self.text(r, s, self.fonts.normal, TEXT, DT_LEFT);
    }

    pub fn icon(&self, r: R, glyph: &str, rgb: u32) {
        self.text(r, glyph, self.fonts.icons, rgb, DT_CENTER);
    }

    /// Registra la zona y devuelve si el ratón está encima.
    pub fn zone(&mut self, r: R, act: Act) -> bool {
        let rect = self.rect(r);
        self.zones.push(Zone { rect, act });
        self.hover == Some(act) && self.pressed.is_none_or(|p| p == act)
    }

    pub fn button(&mut self, r: R, glyph: Option<&str>, s: &str, act: Act, enabled: bool, look: Skin) {
        let hot = enabled && self.zone(r, act);
        if !self.needed(r) {
            return;
        }
        let bg = match (enabled, look, hot) {
            (false, ..) => DOCK,
            (_, Skin::On, true) => ON_HOT,
            (_, Skin::On, _) => ON,
            (_, _, true) => HOVER,
            _ => BUTTON,
        };
        self.round(r, 4.0, bg, (!enabled).then_some(LINE));
        let rgb = if enabled { TEXT } else { OFF };
        let Some(g) = glyph else {
            self.text(r, s, self.fonts.normal, rgb, DT_CENTER);
            return;
        };
        // A la izquierda: en una columna de botones, los iconos quedan alineados.
        self.icon(R(r.0 + 10.0, r.1, 20.0, r.3), g, rgb);
        self.text(R(r.0 + 36.0, r.1, r.2 - 42.0, r.3), s, self.fonts.normal, rgb, DT_LEFT);
    }

    /// Botón de grabar: con un punto, o un cuadrado para detener.
    pub fn record(&mut self, r: R, s: &str, enabled: bool, busy: bool) {
        let hot = enabled && self.zone(r, Act::Record);
        if !self.needed(r) {
            return;
        }
        let (bg, border, mark) = match (enabled, busy) {
            (false, _) => (DOCK, Some(LINE), OFF),
            (_, true) => (if hot { 0x4A2425 } else { 0x3A1D1E }, Some(RED_MARK), RED_MARK),
            _ => (if hot { RED_HOT } else { RED }, None, 0xFFFFFF),
        };
        self.round(r, 4.0, bg, border);
        self.round(R(r.0 + 15.0, r.1 + r.3 / 2.0 - 5.0, 10.0, 10.0), if busy { 2.0 } else { 5.0 }, mark, None);
        self.text(R(r.0 + 36.0, r.1, r.2 - 42.0, r.3), s, self.fonts.bold, if enabled { 0xFFFFFF } else { OFF }, DT_LEFT);
    }

    pub fn icon_button(&mut self, r: R, glyph: &str, act: Act, enabled: bool) {
        let hot = enabled && self.zone(r, act);
        if hot {
            self.round(r, 4.0, HOVER, None);
        }
        self.icon(r, glyph, if hot { TEXT } else if enabled { DIM } else { OFF });
    }

    /// Panel con su cabecera.
    pub fn dock(&self, r: R, title: &str) {
        self.fill(r, DOCK);
        self.fill(R(r.0, r.1, r.2, 28.0), HEAD);
        self.fill(R(r.0, r.1 + 28.0, r.2, 1.0), LINE);
        self.text(R(r.0 + 12.0, r.1, r.2 - 24.0, 28.0), title, self.fonts.title, DIM, DT_LEFT);
    }
    /// `eye`: la fuente a la que pertenece y si está oculta.
    pub fn row(&mut self, r: R, glyph: Option<&str>, s: &str, act: Act, selected: bool, eye: Option<(usize, bool)>) {
        let hot = self.zone(r, act);
        if selected || hot {
            self.round(r, 4.0, if selected { PICKED } else { BUTTON }, None);
        }
        if selected {
            self.fill(R(r.0, r.1 + 4.0, 2.0, r.3 - 8.0), ACCENT);
        }
        let mut x = r.0 + 10.0;
        let rgb = if eye.is_some_and(|e| e.1) { OFF } else { TEXT };
        if let Some(g) = glyph {
            self.icon(R(x, r.1, 20.0, r.3), g, if eye.is_some_and(|e| e.1) { OFF } else { DIM });
            x += 28.0;
        }
        let mut end = r.0 + r.2 - 6.0;
        if let Some((kind, hidden)) = eye {
            end -= 24.0;
            let b = R(end, r.1 + 1.0, 26.0, r.3 - 2.0);
            if self.zone(b, Act::Eye(kind)) {
                self.round(b, 4.0, EDGE, None);
            }
            self.icon(b, glyph::EYE, if hidden { OFF } else { DIM });
            if hidden && self.needed(b) {
                // Ojo tachado: la letra de iconos de Windows 10 no lo trae.
                let (cx, cy) = (b.0 + b.2 / 2.0, b.1 + b.3 / 2.0);
                let f = self.fonts;
                unsafe {
                    let pen = CreatePen(PS_SOLID, f.px(2.0), color(rgb));
                    let old = SelectObject(self.dc, pen);
                    let _ = MoveToEx(self.dc, f.px(cx - 6.0), f.px(cy + 6.0), None);
                    let _ = LineTo(self.dc, f.px(cx + 6.0), f.px(cy - 6.0));
                    SelectObject(self.dc, old);
                    let _ = DeleteObject(pen);
                }
            }
        }
        self.text(R(x, r.1, end - x, r.3), s, self.fonts.normal, rgb, DT_LEFT);
    }

    /// Desplegable: con borde, para distinguir un valor de un botón. Apagado solo enseña el valor.
    pub fn combo(&mut self, r: R, s: &str, act: Act, enabled: bool) {
        let hot = enabled && self.zone(r, act);
        self.round(r, 4.0, if enabled { FIELD } else { DOCK }, Some(if hot { OFF } else if enabled { EDGE } else { LINE }));
        self.text(R(r.0 + 10.0, r.1, r.2 - 36.0, r.3), s, self.fonts.normal, if enabled { TEXT } else { DIM }, DT_LEFT);
        self.text(R(r.0 + r.2 - 26.0, r.1 + 1.0, 18.0, r.3), glyph::DOWN, self.fonts.chevron, if enabled { DIM } else { OFF }, DT_CENTER);
    }
    /// Interruptor con su texto a la izquierda.
    pub fn switch(&mut self, r: R, s: &str, act: Act, on: bool) {
        let hot = self.zone(r, act);
        self.label(R(r.0, r.1, r.2 - 50.0, r.3), s);
        let b = R(r.0 + r.2 - 36.0, r.1 + (r.3 - 20.0) / 2.0, 36.0, 20.0);
        self.round(b, 10.0, if on { ACCENT } else if hot { HOVER } else { BUTTON }, None);
        self.round(R(b.0 + if on { 19.0 } else { 3.0 }, b.1 + 3.0, 14.0, 14.0), 7.0, if on { 0xFFFFFF } else { DIM }, None);
    }

    /// Medidor del canal `i`, de -60 a 0 dB: verde, amarillo desde -20 y rojo desde -9.
    pub fn meter(&mut self, i: usize, r: R, level: f32, scale: bool) {
        let q = self.rect(r);
        self.meters.push((i, q));
        if self.needed(r) {
            self.fill(r, BUTTON);
            let on = lit(&q, level) as f32 / self.fonts.scale;
            for (from, to, rgb) in [(0.0, 40.0, 0x46B87A), (40.0, 51.0, 0xD9B44A), (51.0, 60.0, 0xE05A55)] {
                let (a, b) = (r.2 * from / 60.0, (r.2 * to / 60.0).min(on));
                if b > a {
                    self.fill(R(r.0 + a, r.1, b - a, r.3), rgb);
                }
            }
        }
        if !scale {
            return;
        }
        for (k, how) in [DT_LEFT, DT_CENTER, DT_CENTER, DT_RIGHT].into_iter().enumerate() {
            let x = r.0 + r.2 * k as f32 / 3.0 - [0.0, 15.0, 15.0, 30.0][k];
            self.text(R(x, r.1 + r.3 + 2.0, 30.0, 14.0), ["-60", "-40", "-20", "0"][k], self.fonts.small, FAINT, how);
        }
    }

    pub fn slider(&mut self, r: R, at: f32, act: Act) {
        let hot = self.zone(r, act);
        if !self.needed(r) {
            return;
        }
        let y = r.1 + r.3 / 2.0;
        let x = (r.0 + r.2 * at - 6.0).min(r.0 + r.2 - 12.0).max(r.0);
        // Marca del volumen original, a la mitad.
        self.fill(R(r.0 + r.2 / 2.0, y - 6.0, 1.0, 12.0), OFF);
        self.round(R(r.0, y - 2.0, r.2, 4.0), 2.0, HOVER, None);
        self.round(R(r.0, y - 2.0, x + 6.0 - r.0, 4.0), 2.0, DIM, None);
        self.round(R(x, y - 6.0, 12.0, 12.0), 6.0, if hot { 0xFFFFFF } else { TEXT }, None);
    }
}

/// Píxeles encendidos de un medidor, de dos en dos: lo que cambie menos no se nota ni se redibuja.
pub fn lit(r: &RECT, level: f32) -> i32 {
    let db = if level > 0.0 { 20.0 * level.log10() } else { -60.0 };
    ((r.right - r.left) as f32 * ((db + 60.0) / 60.0).clamp(0.0, 1.0) / 2.0).round() as i32 * 2
}

/// Un icono como imagen con transparencia, para los menús de Windows.
pub unsafe fn menu_icon(f: &Fonts, glyph: &str) -> HBITMAP {
    let n = f.px(16.0);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: n, biHeight: -n, biPlanes: 1, biBitCount: 32, ..Default::default() },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap_or_default();
    if bits.is_null() {
        return bmp;
    }
    let dc = CreateCompatibleDC(None);
    let old = SelectObject(dc, bmp);
    let font = SelectObject(dc, f.icons);
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, COLORREF(0xFFFFFF));
    let mut t: Vec<u16> = glyph.encode_utf16().collect();
    DrawTextW(dc, &mut t, &mut RECT { left: 0, top: 0, right: n, bottom: n }, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP);
    let _ = GdiFlush();
    // Dibujado en blanco sobre negro, el brillo de cada punto es su opacidad.
    for p in std::slice::from_raw_parts_mut(bits as *mut u32, (n * n) as usize) {
        let a = *p & 0xFF;
        let c = |shift: u32| (TEXT >> shift & 0xFF) * a / 255 << shift;
        *p = a << 24 | c(16) | c(8) | c(0);
    }
    SelectObject(dc, font);
    SelectObject(dc, old);
    let _ = DeleteDC(dc);
    bmp
}
