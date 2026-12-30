//! Escenas y ajustes, en `ajustes.ini` junto al programa.

use std::path::{Path, PathBuf};

/// Calidad de peso fijo.
pub const LIGHT: usize = 3;
pub const HEIGHTS: [u32; 4] = [1080, 900, 720, 480];
pub const VALORANT: &str = "VALORANT-Win64-Shipping.exe";

/// Un canal del mezclador.
#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    /// De 0 a 200.
    pub vol: u32,
    pub mute: bool,
    /// Identificador del dispositivo; vacío para el predeterminado de Windows. En el audio aislado,
    /// el ejecutable.
    pub id: String,
}

impl Default for Channel {
    fn default() -> Channel {
        Channel { vol: 100, mute: false, id: String::new() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub name: String,
    /// Si tiene una fuente de imagen.
    pub video: bool,
    /// Ejecutable del juego; vacío para grabar toda la pantalla.
    pub exe: String,
    /// La imagen se ocultó con el ojo.
    pub hidden: bool,
    /// Audio propio: del PC y micrófono. Si tiene alguno, solo se graba eso y no el general.
    /// El tercero es el de un solo programa, que se suma a los demás.
    pub audio: [Option<Channel>; 3],
}

impl Scene {
    pub fn new(name: &str) -> Scene {
        Scene { name: name.into(), video: true, exe: VALORANT.into(), hidden: false, audio: [None, None, None] }
    }

    pub fn own_audio(&self) -> bool {
        self.audio[..2].iter().any(Option::is_some)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Audio del PC y micrófono, para todas las escenas que no tengan el suyo.
    pub audio: [Channel; 2],
    pub scenes: Vec<Scene>,
    pub current: usize,
    pub fps: u32,
    /// 0 baja, 1 media, 2 alta, 3 ligera (peso fijo, como OBS).
    pub quality: usize,
    /// Alto del vídeo en líneas; nunca más que la pantalla.
    pub height: u32,
    pub folder: PathBuf,
    pub sounds: bool,
    /// Mirar al abrir si hay una versión nueva.
    pub updates: bool,
    pub preview: bool,
    /// Fundido al cambiar de escena; si no, corte.
    pub fade: bool,
    pub fade_ms: u32,
    /// Última versión nueva de la que se avisó con una notificación: no se repite.
    pub notified: String,
    /// Versión que se abrió la última vez; si es más vieja, se acaba de actualizar.
    pub last: String,
}

impl Config {
    pub fn new(folder: PathBuf) -> Config {
        Config {
            audio: Default::default(),
            scenes: vec![Scene::new("Valorant")],
            current: 0,
            fps: 120,
            quality: 1,
            height: 1080,
            folder,
            sounds: false,
            updates: true,
            preview: true,
            fade: true,
            fade_ms: 300,
            notified: String::new(),
            last: String::new(),
        }
    }

    /// Lo que suena en la escena actual; `None` si ese canal no se graba en ella.
    pub fn channel(&self, i: usize) -> Option<&Channel> {
        let s = &self.scenes[self.current];
        if i == 2 || s.own_audio() { s.audio[i].as_ref() } else { Some(&self.audio[i]) }
    }

    pub fn channel_mut(&mut self, i: usize) -> Option<&mut Channel> {
        let s = &mut self.scenes[self.current];
        if i == 2 || s.own_audio() { s.audio[i].as_mut() } else { Some(&mut self.audio[i]) }
    }

    pub fn bitrate(&self) -> u32 {
        if self.quality == LIGHT {
            return 8_000_000;
        }
        [12, 24, 48][self.quality] * 1_000_000 * self.fps / 120
    }

    /// Calidad constante que se pide a la tarjeta; 0 para el peso fijo de `bitrate`.
    pub fn level(&self) -> u32 {
        [50, 60, 80, 0][self.quality]
    }

    pub fn to_text(&self) -> String {
        let mut s = format!(
            "fps={}\ncalidad={}\naltura={}\ncarpeta={}\npitidos={}\nactualizar={}\nvista_previa={}\nfundido={}\nfundido_ms={}\nactual={}\n",
            self.fps, self.quality, self.height, self.folder.display(), self.sounds as u8, self.updates as u8, self.preview as u8,
            self.fade as u8, self.fade_ms, self.current
        );
        s += &format!("version={}\navisada={}\n", self.last, self.notified);
        let channel = |i: usize, c: &Channel| {
            let n = ["pc", "micro"][i];
            format!("volumen_{n}={}\nsilencio_{n}={}\n{n}_id={}\n", c.vol, c.mute as u8, c.id)
        };
        for (i, c) in self.audio.iter().enumerate() {
            s += &channel(i, c);
        }
        for c in &self.scenes {
            s += &format!(
                "\n[escena]\nnombre={}\nimagen={}\nprograma={}\nimagen_oculta={}\n",
                c.name, c.video as u8, c.exe, c.hidden as u8
            );
            if let Some(a) = &c.audio[2] {
                s += &format!("audio_aislado={}\nvolumen_aislado={}\nsilencio_aislado={}\n", a.id, a.vol, a.mute as u8);
            }
            for (i, a) in c.audio[..2].iter().enumerate() {
                if let Some(a) = a {
                    s += &format!("audio_propio={}\n{}", ["pc", "micro"][i], channel(i, a));
                }
            }
        }
        s
    }

    /// Lo que falte o no se entienda queda con su valor por defecto.
    pub fn parse(text: &str, folder: PathBuf) -> Config {
        let mut c = Config::new(folder);
        c.scenes.clear();
        // Hasta la 0.6 cada escena tenía su audio: el de la primera pasa a ser el general.
        let mut general = false;
        let mut old: [Channel; 2] = Default::default();
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.trim();
            if line == "[escena]" {
                c.scenes.push(Scene::new("Escena"));
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let num = v.parse::<u32>().ok();
            let on = v == "1";
            let audio = match k {
                "volumen_pc" | "silencio_pc" | "pc_id" => Some(0),
                "volumen_micro" | "silencio_micro" | "micro_id" => Some(1),
                _ => None,
            };
            if let Some(i) = audio {
                let first = c.scenes.len() == 1;
                let to = match c.scenes.last_mut() {
                    None => {
                        general = true;
                        Some(&mut c.audio[i])
                    }
                    Some(s) if s.audio[i].is_some() => s.audio[i].as_mut(),
                    Some(_) if !general && first => Some(&mut old[i]),
                    Some(_) => None,
                };
                if let Some(to) = to {
                    match k {
                        "volumen_pc" | "volumen_micro" => to.vol = num.unwrap_or(100).min(200),
                        "silencio_pc" | "silencio_micro" => to.mute |= on,
                        _ => to.id = v.into(),
                    }
                }
                continue;
            }
            let first = c.scenes.len() == 1;
            match (k, c.scenes.last_mut()) {
                ("fps", None) => c.fps = if num == Some(60) { 60 } else { 120 },
                ("calidad", None) => c.quality = num.unwrap_or(1).min(3) as usize,
                ("altura", None) => c.height = num.filter(|h| HEIGHTS.contains(h)).unwrap_or(1080),
                ("carpeta", None) if !v.is_empty() => c.folder = v.into(),
                ("pitidos", None) => c.sounds = on,
                ("actualizar", None) => c.updates = on,
                ("vista_previa", None) => c.preview = on,
                ("fundido", None) => c.fade = on,
                ("fundido_ms", None) => c.fade_ms = num.unwrap_or(300).clamp(50, 5000),
                ("actual", None) => c.current = num.unwrap_or(0) as usize,
                ("version", None) => c.last = v.into(),
                ("avisada", None) => c.notified = v.into(),
                ("nombre", Some(s)) if !v.is_empty() => s.name = v.into(),
                ("imagen", Some(s)) => s.video = on,
                ("imagen_oculta", Some(s)) => s.hidden = on,
                ("programa", Some(s)) => s.exe = v.into(),
                ("audio_propio", Some(s)) => s.audio[(v == "micro") as usize] = Some(Channel::default()),
                ("audio_aislado", Some(s)) if !v.is_empty() => s.audio[2] = Some(Channel { id: v.into(), ..Default::default() }),
                ("volumen_aislado", Some(Scene { audio: [.., Some(a)], .. })) => a.vol = num.unwrap_or(100).min(200),
                ("silencio_aislado", Some(Scene { audio: [.., Some(a)], .. })) => a.mute = on,
                // De antes: sin esa fuente, o con ella oculta, no se grababa.
                ("audio_pc", Some(_)) if first => old[0].mute |= !on,
                ("micro", Some(_)) if first => old[1].mute |= !on,
                ("audio_pc_oculto", Some(_)) if first => old[0].mute |= on,
                ("micro_oculto", Some(_)) if first => old[1].mute |= on,
                _ => {}
            }
        }
        if !general {
            c.audio = old;
        }
        if c.scenes.is_empty() {
            c.scenes.push(Scene::new("Valorant"));
        }
        c.current = c.current.min(c.scenes.len() - 1);
        c
    }

    pub fn load(path: &Path, folder: PathBuf) -> Config {
        match std::fs::read_to_string(path) {
            Ok(t) => Config::parse(&t, folder),
            Err(_) => Config::new(folder),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        // Se escribe aparte y se cambia de golpe: un corte de luz no deja el archivo a medias.
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, self.to_text())?;
        std::fs::rename(&tmp, path)
    }
}

/// Un nombre de escena que sirva para el nombre del archivo.
pub fn file_stem(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let s = s.trim().trim_end_matches('.').chars().take(60).collect::<String>();
    if s.is_empty() { "Grabación".into() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ida_y_vuelta() {
        let mut c = Config::new("E:\\Vidios".into());
        c.fps = 60;
        c.quality = 3;
        c.height = 720;
        c.sounds = true;
        c.updates = false;
        let mut s = Scene::new("Práctica = ñ");
        s.exe.clear();
        s.video = false;
        s.audio[1] = Some(Channel { vol: 35, mute: true, id: "{0.0.1.00000000}.{abc}".into() });
        c.audio[0] = Channel { vol: 144, mute: true, id: "{x}".into() };
        c.preview = false;
        (c.fade, c.fade_ms) = (false, 1000);
        s.hidden = true;
        (c.last, c.notified) = ("0.10.0".into(), "0.10.1".into());
        c.scenes.push(s);
        c.current = 1;
        assert_eq!(Config::parse(&c.to_text(), "X".into()), c);
        // Con audio propio solo se graba ese.
        assert_eq!((c.channel(0), c.channel(1).map(|a| a.vol)), (None, Some(35)));
        // El de un programa se suma al general, no lo sustituye.
        c.scenes[0].audio[2] = Some(Channel { vol: 70, mute: true, id: "Discord.exe".into() });
        assert_eq!(Config::parse(&c.to_text(), "X".into()), c);
        c.current = 0;
        assert_eq!((c.channel(0).map(|a| a.vol), c.channel(1).map(|a| a.vol)), (Some(144), Some(100)));
        assert_eq!(c.channel(2).map(|a| a.vol), Some(70));
    }

    #[test]
    fn audio_de_antes() {
        let t = "fps=120\nactual=1\n\n[escena]\nnombre=Valorant\naudio_pc=1\nvolumen_pc=144\nsilencio_pc=0\nmicro=1\nvolumen_micro=116\nmicro_id={m}\nmicro_oculto=0\n\n[escena]\nnombre=Escritorio\nprograma=\naudio_pc=0\nvolumen_pc=50\nmicro=0\n";
        let c = Config::parse(t, "D:\\v".into());
        assert_eq!(c.audio, [Channel { vol: 144, ..Default::default() }, Channel { vol: 116, mute: false, id: "{m}".into() }]);
        assert!(c.scenes.iter().all(|s| !s.own_audio()));
        assert_eq!(Config::parse(&c.to_text(), "X".into()), c);
        let c = Config::parse("[escena]\nmicro=0\nsilencio_micro=0\naudio_pc_oculto=1\n", "D:\\v".into());
        assert!(c.audio[0].mute && c.audio[1].mute);
    }

    #[test]
    fn archivo_roto() {
        let c = Config::parse("fps=abc\ncalidad=9\naltura=33\nactual=7\nbasura\n", "D:\\v".into());
        assert_eq!((c.fps, c.quality, c.height, c.current, c.scenes.len()), (120, 3, 1080, 0, 1));
        assert_eq!(c.folder, PathBuf::from("D:\\v"));
    }

    #[test]
    fn calidad_y_nombre() {
        let mut c = Config::new("".into());
        assert_eq!(c.bitrate(), 24_000_000);
        c.fps = 60;
        assert_eq!(c.bitrate(), 12_000_000);
        assert_eq!(c.level(), 60);
        c.quality = LIGHT;
        assert_eq!((c.bitrate(), c.level()), (8_000_000, 0));
        assert_eq!(file_stem("a/b:c."), "a_b_c");
        assert_eq!(file_stem("  "), "Grabación");
    }
}
