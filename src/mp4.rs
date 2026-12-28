//! Convierte un MP4 por fragmentos en uno normal, en el mismo archivo y sin copiar el vídeo.
//!
//! Mientras se graba, cada fragmento (`moof` + `mdat`) ya es válido por sí solo: si el programa o
//! el PC se apagan, solo se pierde el último. Al terminar (o al recuperar un corte) se añade al
//! final un índice completo (`moov`) y todo lo anterior pasa a ser una sola caja de datos.

use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};
use std::path::Path;

fn bad(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, what.to_string())
}

fn u32_at(b: &[u8], i: usize) -> Result<u32> {
    b.get(i..i + 4).map(|s| u32::from_be_bytes(s.try_into().unwrap())).ok_or_else(|| bad("caja incompleta"))
}

fn u64_at(b: &[u8], i: usize) -> Result<u64> {
    Ok((u32_at(b, i)? as u64) << 32 | u32_at(b, i + 4)? as u64)
}

/// Cajas contenidas en `b`: tipo y contenido.
fn children(b: &[u8]) -> Result<Vec<([u8; 4], &[u8])>> {
    let (mut v, mut i) = (Vec::new(), 0);
    while i + 8 <= b.len() {
        let n = u32_at(b, i)? as usize;
        let kind = b[i + 4..i + 8].try_into().unwrap();
        v.push((kind, b.get(i + 8..i + n).ok_or_else(|| bad("caja mal formada"))?));
        i += n;
    }
    Ok(v)
}

fn child<'a>(b: &'a [u8], kind: &[u8; 4]) -> Result<&'a [u8]> {
    children(b)?.into_iter().find(|c| &c.0 == kind).map(|c| c.1).ok_or_else(|| bad("falta una caja"))
}

fn make(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let mut v = ((content.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend(kind);
    v.extend(content);
    v
}

/// Tabla: versión, número de filas y sus valores.
fn table(kind: &[u8; 4], version: u8, rows: usize, values: impl Iterator<Item = u32>) -> Vec<u8> {
    let mut v = vec![version, 0, 0, 0];
    v.extend((rows as u32).to_be_bytes());
    values.for_each(|x| v.extend(x.to_be_bytes()));
    make(kind, &v)
}

struct TopBox {
    pos: u64,
    head: u64,
    size: u64,
    kind: [u8; 4],
}

#[derive(Default)]
struct Track {
    id: u32,
    timescale: u32,
    /// Duración, tamaño y marcas por defecto.
    defaults: [u32; 3],
    sizes: Vec<u32>,
    /// Repeticiones y valor.
    durations: Vec<(u32, u32)>,
    offsets: Vec<(u32, u32)>,
    sync: Vec<u32>,
    /// Posición en el archivo y número de muestras.
    chunks: Vec<(u64, u32)>,
    time: u64,
}

fn repeat(v: &mut Vec<(u32, u32)>, x: u32) {
    match v.last_mut() {
        Some(l) if l.1 == x => l.0 += 1,
        _ => v.push((1, x)),
    }
}

impl Track {
    /// Alarga la última muestra: hubo un hueco hasta `time`.
    fn gap_until(&mut self, time: u64) {
        if time <= self.time || self.sizes.is_empty() {
            return;
        }
        let extra = (time - self.time) as u32;
        let last = self.durations.last_mut().unwrap();
        let d = last.1;
        last.0 -= 1;
        if last.0 == 0 {
            self.durations.pop();
        }
        repeat(&mut self.durations, d.saturating_add(extra));
        self.time = time;
    }

    fn tables(&self, stsd: &[u8]) -> Vec<u8> {
        let mut v = make(b"stsd", stsd);
        v.extend(table(b"stts", 0, self.durations.len(), self.durations.iter().flat_map(|d| [d.0, d.1])));
        if self.offsets.iter().any(|o| o.1 != 0) {
            v.extend(table(b"ctts", 1, self.offsets.len(), self.offsets.iter().flat_map(|d| [d.0, d.1])));
        }
        if !self.sync.is_empty() && self.sync.len() < self.sizes.len() {
            v.extend(table(b"stss", 0, self.sync.len(), self.sync.iter().copied()));
        }
        let mut runs: Vec<[u32; 3]> = Vec::new();
        for (i, c) in self.chunks.iter().enumerate() {
            if runs.last().is_none_or(|r| r[1] != c.1) {
                runs.push([i as u32 + 1, c.1, 1]);
            }
        }
        v.extend(table(b"stsc", 0, runs.len(), runs.iter().flatten().copied()));
        let mut sizes = vec![0u8; 8]; // versión y tamaño común: ninguno
        sizes.extend((self.sizes.len() as u32).to_be_bytes());
        self.sizes.iter().for_each(|s| sizes.extend(s.to_be_bytes()));
        v.extend(make(b"stsz", &sizes));
        v.extend(table(b"co64", 0, self.chunks.len(), self.chunks.iter().flat_map(|c| [(c.0 >> 32) as u32, c.0 as u32])));
        make(b"stbl", &v)
    }
}

/// Apunta las muestras de un fragmento que empieza en `pos`.
fn read_moof(b: &[u8], pos: u64, tracks: &mut [Track]) -> Result<()> {
    let mut data_end = pos;
    for (kind, traf) in children(b)? {
        if &kind != b"traf" {
            continue;
        }
        let tfhd = child(traf, b"tfhd")?;
        let (flags, id) = (u32_at(tfhd, 0)? & 0xFF_FFFF, u32_at(tfhd, 4)?);
        let t = tracks.iter_mut().find(|t| t.id == id).ok_or_else(|| bad("pista desconocida"))?;
        let mut i = 8;
        let mut base = if flags & 0x2_0000 != 0 { pos } else { data_end };
        if flags & 1 != 0 {
            base = u64_at(tfhd, i)?;
            i += 8;
        }
        if flags & 2 != 0 {
            i += 4;
        }
        let mut defaults = t.defaults;
        for (k, bit) in [8, 0x10, 0x20].into_iter().enumerate() {
            if flags & bit != 0 {
                defaults[k] = u32_at(tfhd, i)?;
                i += 4;
            }
        }
        if let Ok(d) = child(traf, b"tfdt") {
            t.gap_until(if d.first() == Some(&1) { u64_at(d, 4)? } else { u32_at(d, 4)? as u64 });
        }
        let mut at = base;
        for (kind, run) in children(traf)? {
            if &kind != b"trun" {
                continue;
            }
            let (flags, count) = (u32_at(run, 0)? & 0xFF_FFFF, u32_at(run, 4)?);
            let mut i = 8;
            let mut next = |on: bool, default: u32| -> Result<u32> {
                if !on {
                    return Ok(default);
                }
                i += 4;
                u32_at(run, i - 4)
            };
            if flags & 1 != 0 {
                at = base.wrapping_add_signed(next(true, 0)? as i32 as i64);
            }
            let first = if flags & 4 != 0 { Some(next(true, 0)?) } else { None };
            if count > 0 {
                t.chunks.push((at, count));
            }
            for n in 0..count {
                let d = next(flags & 0x100 != 0, defaults[0])?;
                let size = next(flags & 0x200 != 0, defaults[1])?;
                let mut mark = next(flags & 0x400 != 0, defaults[2])?;
                if let (0, Some(f)) = (n, first) {
                    mark = f;
                }
                let offset = next(flags & 0x800 != 0, 0)?;
                t.sizes.push(size);
                repeat(&mut t.durations, d);
                repeat(&mut t.offsets, offset);
                if mark & 0x1_0000 == 0 {
                    t.sync.push(t.sizes.len() as u32);
                }
                t.time += d as u64;
                at += size as u64;
            }
        }
        data_end = at;
    }
    Ok(())
}

/// Escribe `value` en un campo de duración, de 32 o 64 bits según la versión de la caja.
fn set_duration(b: &[u8], at: [usize; 2], value: u64) -> Result<Vec<u8>> {
    let mut v = b.to_vec();
    if b.first() == Some(&1) {
        v.get_mut(at[1]..at[1] + 8).ok_or_else(|| bad("caja corta"))?.copy_from_slice(&value.to_be_bytes());
    } else {
        let x = value.min(u32::MAX as u64) as u32;
        v.get_mut(at[0]..at[0] + 4).ok_or_else(|| bad("caja corta"))?.copy_from_slice(&x.to_be_bytes());
    }
    Ok(v)
}

/// Copia una caja contenedora cambiando lo que dependa de las muestras.
fn rebuild(kind: &[u8; 4], b: &[u8], t: Option<&Track>, movie: (u32, u64)) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let scaled = t.map_or(0, |t| t.time * movie.0 as u64 / t.timescale.max(1) as u64);
    for (k, c) in children(b)? {
        match &k {
            b"mvex" => {}
            b"mvhd" => out.extend(make(&k, &set_duration(c, [16, 24], movie.1)?)),
            b"tkhd" => out.extend(make(&k, &set_duration(c, [20, 28], scaled)?)),
            b"mdhd" => out.extend(make(&k, &set_duration(c, [16, 24], t.map_or(0, |t| t.time))?)),
            // Una sola edición sin duración vale para todo; en un MP4 normal hay que decir cuánto.
            b"elst" if u32_at(c, 4)? == 1 && (if c[0] == 1 { u64_at(c, 8)? } else { u32_at(c, 8)? as u64 }) == 0 => {
                out.extend(make(&k, &set_duration(c, [8, 8], scaled)?))
            }
            b"stbl" => out.extend(t.ok_or_else(|| bad("sin pista"))?.tables(child(c, b"stsd")?)),
            b"mdia" | b"minf" | b"edts" => out.extend(rebuild(&k, c, t, movie)?),
            _ => out.extend(make(&k, c)),
        }
    }
    Ok(make(kind, &out))
}

fn track_id(trak: &[u8]) -> Result<u32> {
    let h = child(trak, b"tkhd")?;
    u32_at(h, if h.first() == Some(&1) { 20 } else { 12 })
}

/// Deja el archivo como un MP4 normal y devuelve sus segundos. Lo que quedó a medias al final se
/// descarta. Si algo no se entiende, el archivo no se toca.
pub fn finish(path: &Path) -> Result<f64> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    let len = f.metadata()?.len();
    let mut top: Vec<TopBox> = Vec::new();
    let mut pos = 0;
    while pos + 8 <= len {
        let mut h = [0u8; 16];
        f.seek(SeekFrom::Start(pos))?;
        let n = 16.min((len - pos) as usize);
        f.read_exact(&mut h[..n])?;
        let mut b = TopBox { pos, head: 8, size: u32_at(&h, 0)? as u64, kind: h[4..8].try_into().unwrap() };
        if b.size == 1 {
            (b.size, b.head) = (u64_at(&h, 8)?, 16);
        }
        // A medias, o un trozo que el disco no llegó a guardar.
        if b.size < b.head || b.size > len - pos || !b.kind.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
            break;
        }
        pos += b.size;
        top.push(b);
    }
    let read = |f: &mut File, b: &TopBox| -> Result<Vec<u8>> {
        if b.size > 256 << 20 {
            return Err(bad("índice demasiado grande"));
        }
        let mut v = vec![0; (b.size - b.head) as usize];
        f.seek(SeekFrom::Start(b.pos + b.head))?;
        f.read_exact(&mut v)?;
        Ok(v)
    };
    let i = top.iter().position(|b| &b.kind == b"moov").ok_or_else(|| bad("el vídeo no llegó a empezar"))?;
    let head = TopBox { ..top[i] };
    let moov = read(&mut f, &head)?;
    let mut tracks = Vec::new();
    for (k, c) in children(&moov)? {
        if &k == b"trak" {
            let h = child(child(c, b"mdia")?, b"mdhd")?;
            let timescale = u32_at(h, if h.first() == Some(&1) { 20 } else { 12 })?;
            tracks.push(Track { id: track_id(c)?, timescale, ..Default::default() });
        }
    }
    for (k, c) in children(child(&moov, b"mvex")?)? {
        if &k == b"trex" {
            let id = u32_at(c, 4)?;
            if let Some(t) = tracks.iter_mut().find(|t| t.id == id) {
                t.defaults = [u32_at(c, 12)?, u32_at(c, 16)?, u32_at(c, 20)?];
            }
        }
    }
    // Tras un corte de luz, el último trozo puede existir pero estar en ceros: se descarta.
    while let Some(b) = top.last() {
        let mut tail = [0u8; 64];
        let n = b.size.min(64);
        f.seek(SeekFrom::Start(b.pos + b.size - n))?;
        f.read_exact(&mut tail[..n as usize])?;
        if &b.kind != b"mdat" || tail.iter().any(|x| *x != 0) {
            break;
        }
        top.pop();
    }
    let mut end = 0;
    for i in 0..top.len() {
        let b = &top[i];
        match &b.kind {
            // Solo cuenta si sus datos están enteros.
            b"moof" => {
                let Some(d) = top.get(i + 1).filter(|d| &d.kind == b"mdat") else { break };
                read_moof(&read(&mut f, b)?, b.pos, &mut tracks)?;
                end = d.pos + d.size;
            }
            _ => {}
        }
    }
    if end == 0 {
        return Err(bad("no hay nada grabado"));
    }
    if tracks.iter().any(|t| t.chunks.iter().any(|c| c.0 >= end)) {
        return Err(bad("posiciones fuera del archivo"));
    }

    let mvhd = child(&moov, b"mvhd")?;
    let scale = u32_at(mvhd, if mvhd.first() == Some(&1) { 20 } else { 12 })?;
    let seconds = tracks.iter().map(|t| t.time as f64 / t.timescale.max(1) as f64).fold(0.0, f64::max);
    let movie = (scale, (seconds * scale as f64).round() as u64);
    let mut body = Vec::new();
    for (k, c) in children(&moov)? {
        if &k == b"trak" {
            let id = track_id(c)?;
            let t = tracks.iter().find(|t| t.id == id).unwrap();
            // Una pista vacía confunde a algunos reproductores.
            if !t.sizes.is_empty() {
                body.extend(rebuild(&k, c, Some(t), movie)?);
            }
        } else if &k == b"mvhd" {
            body.extend(make(&k, &set_duration(c, [16, 24], movie.1)?));
        } else if &k != b"mvex" {
            body.extend(make(&k, c));
        }
    }

    // El índice nuevo se escribe oculto y solo se activa cuando ya está en el disco: un corte en
    // cualquier punto deja un archivo que se puede ver.
    f.set_len(end)?;
    f.seek(SeekFrom::Start(end))?;
    if let Err(e) = f.write_all(&make(b"free", &body)).and_then(|_| f.sync_data()) {
        let _ = f.set_len(end);
        return Err(e);
    }
    f.seek(SeekFrom::Start(end + 4))?;
    f.write_all(b"moov")?;
    f.sync_data()?;
    // Desde el índice viejo hasta el nuevo pasa a ser una sola caja de datos. Con un trozo cada
    // medio segundo, una partida dejaba decenas de miles y Windows se atascaba al hacer la miniatura.
    let mut whole = [0, 0, 0, 1, b'm', b'd', b'a', b't', 0, 0, 0, 0, 0, 0, 0, 0];
    whole[8..].copy_from_slice(&(end - head.pos).to_be_bytes());
    f.seek(SeekFrom::Start(head.pos))?;
    f.write_all(&whole)?;
    f.sync_data()?;
    Ok(seconds)
}
