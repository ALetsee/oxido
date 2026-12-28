//! Audio del PC (loopback) y micrófono por WASAPI, mezclados en una pista estéreo de 48 kHz.
//! Cada paquete se coloca en la línea de tiempo por su marca QPC, así que los silencios
//! (el loopback no entrega nada si no suena nada) y las pausas no desincronizan el vídeo.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{implement, Error, IUnknown, Interface, Result, HRESULT, HSTRING};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

use crate::gate;
use crate::remiendo::Mender;
use crate::timeline::Timeline;
use crate::video::now_100ns;

const RATE: i64 = 48_000;
/// La mezcla va este tiempo por detrás: margen para los paquetes tardíos y para que una pausa
/// pueda descartar el último instante.
const DELAY: i64 = 2_000_000;
/// Desfase a partir del cual se recoloca una fuente en vez de seguirla de corrido.
const RESYNC_FRAMES: i64 = RATE / 40;

/// Controles que se pueden mover mientras se graba. Índice 0: audio del PC; 1: micrófono;
/// 2: el de un solo programa.
#[derive(Default)]
pub struct Controls {
    pub on: [AtomicBool; 3],
    pub volume: [AtomicU32; 3],
    /// Dispositivo de cada uno; vacío, el predeterminado de Windows. Del programa, su ejecutable.
    pub id: [Mutex<String>; 3],
    /// Nivel máximo desde la última lectura, en millonésimas.
    pub peak: [AtomicU32; 3],
}

impl Controls {
    fn level(&self, i: usize, peak: f32) {
        let v = peak * self.volume[i].load(Ordering::Relaxed) as f32 / 100.0;
        self.peak[i].fetch_max((v.min(1.0) * 1e6) as u32, Ordering::Relaxed);
    }
}

/// Mide los niveles sin grabar nada, para los medidores.
pub fn monitor(ctl: &Controls, stop: &AtomicBool) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut sources: [Option<Source>; 3] = [None, None, None];
        let mut wait = [0u32; 3];
        while !stop.load(Ordering::Relaxed) {
            for i in 0..3 {
                let on = ctl.on[i].load(Ordering::Relaxed);
                let id = ctl.id[i].lock().unwrap().clone();
                if !on || sources[i].as_mut().is_some_and(|s| s.asked != id || s.outdated(i)) {
                    sources[i] = None;
                    wait[i] = 0;
                }
                if on && sources[i].is_none() {
                    if wait[i] == 0 {
                        // Si no se puede abrir, se reintenta cada dos segundos.
                        wait[i] = 60;
                        sources[i] = Source::open(i, &id).ok();
                    }
                    wait[i] -= 1;
                }
                if let Some(s) = &mut sources[i] {
                    match s.drain(None, 0) {
                        Ok(p) => ctl.level(i, p),
                        Err(_) => sources[i] = None,
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(33));
        }
    }
}

unsafe fn id_of(d: &IMMDevice) -> Result<String> {
    let raw = d.GetId()?;
    let id = raw.to_string().unwrap_or_default();
    CoTaskMemFree(Some(raw.0 as _));
    Ok(id)
}

/// Altavoces (0) o micrófonos (1) disponibles: (identificador, nombre).
pub fn devices(kind: usize) -> Vec<(String, String)> {
    let list = || -> Result<Vec<(String, String)>> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let all = en.EnumAudioEndpoints(if kind == 0 { eRender } else { eCapture }, DEVICE_STATE_ACTIVE)?;
            let mut v = Vec::new();
            for i in 0..all.GetCount()? {
                let d = all.Item(i)?;
                let id = id_of(&d)?;
                let name = d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
                v.push((id, name));
            }
            Ok(v)
        }
    };
    list().unwrap_or_default()
}

struct Source {
    /// El pedido (vacío: el predeterminado) y el que se abrió de verdad.
    asked: String,
    id: String,
    checked: Instant,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    queue: Queue,
    /// Audio de un solo programa.
    program: bool,
}

/// Muestras pendientes; la primera corresponde a la posición `start`.
#[derive(Default)]
pub struct Queue {
    pub data: VecDeque<[f32; 2]>,
    pub start: i64,
    /// Último paquete: su instante, su tamaño y dónde quedó.
    last: Option<(i64, i64, i64)>,
}

impl Queue {
    pub fn end(&self) -> i64 {
        self.start + self.data.len() as i64
    }

    pub fn get(&self, at: i64) -> Option<[f32; 2]> {
        usize::try_from(at - self.start).ok().and_then(|i| self.data.get(i).copied())
    }

    /// Como `push`, para el audio de un programa: si suena por dos sitios a la vez, sus paquetes
    /// pueden llegar por separado con la misma hora. Se suman; uno detrás de otro sonaría a trozos.
    fn push_mixed(&mut self, at: i64, samples: &[[f32; 2]], emitted: i64) {
        let n = samples.len() as i64;
        let place = self.last.filter(|_| !self.data.is_empty()).and_then(|(was, size, pos)| {
            if at < was + size / 2 && at > was - RATE / 10 {
                Some((pos + at - was, (was, size, pos)))
            } else {
                // El siguiente va de corrido, aunque lo sumado antes llegue un poco más allá.
                let p = pos + size;
                let fits = (at - was - size).abs() <= RESYNC_FRAMES && (at - p).abs() <= RESYNC_FRAMES;
                fits.then_some((p, (at, n, p)))
            }
        });
        if let Some((mut p, last)) = place {
            for s in samples {
                if let Some(d) = usize::try_from(p - self.start).ok().and_then(|i| self.data.get_mut(i)) {
                    *d = [d[0] + s[0], d[1] + s[1]];
                } else if p == self.end() && p >= emitted {
                    self.data.push_back(*s);
                }
                p += 1;
            }
            self.last = Some(last);
            return;
        }
        self.push(at, samples, emitted);
        self.last = Some((at, n, self.end() - n));
    }
    /// Coloca un paquete en la posición `at`. `emitted` es lo que ya se mezcló.
    fn push(&mut self, at: i64, samples: &[[f32; 2]], emitted: i64) {
        let next = self.start + self.data.len() as i64;
        let mut skip = 0usize;
        if self.data.is_empty() {
            // Continuo si casi encaja; si no, se recoloca.
            if (at - self.start).abs() > RESYNC_FRAMES {
                self.start = at;
            }
        } else if at - next > RESYNC_FRAMES {
            let gap = (at - next).min(RATE * 5);
            self.data.extend(std::iter::repeat([0.0; 2]).take(gap as usize));
        } else if next - at > RESYNC_FRAMES {
            skip = (next - at) as usize;
        }
        let pos = self.start + self.data.len() as i64;
        if pos < emitted {
            skip = skip.max((emitted - pos) as usize);
            if self.data.is_empty() {
                self.start += skip.min(samples.len()) as i64;
            }
        }
        if skip < samples.len() {
            self.data.extend(&samples[skip..]);
        }
    }

    /// Descarta lo que quede a partir de `end`: se grabó justo antes de una pausa.
    fn truncate(&mut self, end: i64) {
        self.data.truncate((end - self.start).max(0) as usize);
        self.last = None;
    }

    fn mix_into(&mut self, out: &mut [[f32; 2]], from: i64, volume: f32) {
        while self.start < from && self.data.pop_front().is_some() {
            self.start += 1;
        }
        for (i, o) in out.iter_mut().enumerate() {
            if self.start > from + i as i64 {
                continue;
            }
            let Some(s) = self.data.pop_front() else { break };
            self.start += 1;
            o[0] += s[0] * volume;
            o[1] += s[1] * volume;
        }
    }
}

unsafe fn device(loopback: bool, id: &str) -> Result<IMMDevice> {
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    if id.is_empty() {
        en.GetDefaultAudioEndpoint(if loopback { eRender } else { eCapture }, eConsole)
    } else {
        en.GetDevice(&HSTRING::from(id))
    }
}

/// Avisa cuando Windows termina de preparar el audio de un programa.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Ready(HANDLE);

impl IActivateAudioInterfaceCompletionHandler_Impl for Ready_Impl {
    fn ActivateCompleted(&self, _: Option<&IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        unsafe { SetEvent(self.0) }
    }
}

impl Drop for Ready {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Lo que suena en un proceso y sus hijos. Lo separa Windows (10 versión 2004 o posterior): solo se
/// le da su número, no se abre ni se toca el programa.
unsafe fn process_client(pid: u32) -> Result<IAudioClient> {
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    /// Un PROPVARIANT con un bloque de datos (VT_BLOB).
    #[repr(C)]
    struct Blob {
        kind: u16,
        pad: [u16; 3],
        size: u32,
        data: *const AUDIOCLIENT_ACTIVATION_PARAMS,
    }
    let blob = Blob { kind: 65, pad: [0; 3], size: std::mem::size_of_val(&params) as u32, data: &params };
    let event = CreateEventW(None, false, false, None)?;
    let ready: IActivateAudioInterfaceCompletionHandler = Ready(event).into();
    let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&blob as *const _ as _), &ready)?;
    if WaitForSingleObject(event, 3000) != WAIT_OBJECT_0 {
        return Err(Error::new(E_FAIL, "Windows no contesta"));
    }
    let (mut hr, mut out) = (HRESULT(0), None::<IUnknown>);
    op.GetActivateResult(&mut hr, &mut out)?;
    hr.ok()?;
    out.ok_or_else(|| Error::from(E_FAIL))?.cast()
}

impl Source {
    /// Windows no pasa solo al nuevo dispositivo predeterminado (p. ej. al enchufar unos cascos): el
    /// viejo sigue abierto y en silencio. Se mira una vez por segundo. Un programa puede cerrarse y
    /// volver a abrirse; eso, cada tres.
    unsafe fn outdated(&mut self, kind: usize) -> bool {
        if kind == 2 {
            if self.checked.elapsed() < Duration::from_secs(3) {
                return false;
            }
            self.checked = Instant::now();
            let pid = self.id.parse().unwrap_or(0);
            return !gate::process_names().get(&pid).is_some_and(|n| n.eq_ignore_ascii_case(&self.asked));
        }
        if !self.asked.is_empty() || self.checked.elapsed() < Duration::from_secs(1) {
            return false;
        }
        self.checked = Instant::now();
        device(kind == 0, "").and_then(|d| id_of(&d)).is_ok_and(|now| now != self.id)
    }

    unsafe fn open(kind: usize, id: &str) -> Result<Source> {
        let loopback = kind != 1;
        // Solo para pruebas: empieza con otro altavoz, como si el predeterminado hubiera cambiado.
        #[cfg(debug_assertions)]
        let id = &match std::env::var("OXIDO_OTRO") {
            Ok(o) if kind == 0 && id.is_empty() => {
                std::env::remove_var("OXIDO_OTRO");
                o
            }
            _ => id.to_string(),
        };
        let (client, real): (IAudioClient, String) = if kind == 2 {
            let pid = gate::main_process(id).ok_or_else(|| Error::from(ERROR_NOT_FOUND))?;
            (process_client(pid)?, pid.to_string())
        } else {
            let dev = device(loopback, id)?;
            (dev.Activate(CLSCTX_ALL, None)?, id_of(&dev)?)
        };
        #[cfg(debug_assertions)]
        let id = if kind == 0 { "" } else { id };
        let fmt = WAVEFORMATEX {
            wFormatTag: 3, // IEEE float
            nChannels: 2,
            nSamplesPerSec: RATE as u32,
            nAvgBytesPerSec: RATE as u32 * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if loopback {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 5_000_000, 0, &fmt, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        Ok(Source { asked: id.into(), id: real, checked: Instant::now(), client, capture, queue: Queue::default(), program: kind == 2 })
    }

    /// Recoge lo pendiente y devuelve su nivel máximo. Sin `line`, solo mide.
    unsafe fn drain(&mut self, line: Option<&Timeline>, emitted: i64) -> Result<f32> {
        let mut peak = 0f32;
        while self.capture.GetNextPacketSize()? > 0 {
            let mut data = std::ptr::null_mut();
            let (mut n, mut flags, mut qpc) = (0u32, 0u32, 0u64);
            self.capture.GetBuffer(&mut data, &mut n, &mut flags, None, Some(&mut qpc))?;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
            let samples: &[[f32; 2]] =
                if silent || n == 0 { &[] } else { std::slice::from_raw_parts(data as *const [f32; 2], n as usize) };
            peak = samples.iter().fold(peak, |p, s| p.max(s[0].abs()).max(s[1].abs()));
            let Some(line) = line else {
                self.capture.ReleaseBuffer(n)?;
                continue;
            };
            let bad_time = flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 || qpc == 0;
            let wall = if bad_time { now_100ns() - n as i64 * 10_000_000 / RATE } else { qpc as i64 };
            let p = line.place(wall);
            if p.inside {
                let at = p.media * RATE / 10_000_000;
                // Lo que pase del final del tramo pertenece a la pausa.
                let room = if p.limit == i64::MAX { i64::MAX } else { p.limit * RATE / 10_000_000 - at };
                let len = (n as i64).min(room).max(0) as usize;
                let quiet;
                let part = if silent {
                    quiet = vec![[0.0; 2]; len];
                    &quiet[..]
                } else {
                    &samples[..len]
                };
                if self.program {
                    self.queue.push_mixed(at, part, emitted);
                } else {
                    self.queue.push(at, part, emitted);
                }
            }
            self.capture.ReleaseBuffer(n)?;
        }
        Ok(peak)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/// Devuelve los avisos (por ejemplo, micrófono no disponible); graba silencio si algo falla.
pub unsafe fn run(
    writer: &IMFSinkWriter,
    stream: u32,
    ctl: &Controls,
    line: &Timeline,
    stop: &AtomicBool,
) -> Result<Vec<String>> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    const NAMES: [&str; 3] = ["audio del PC", "micrófono", "audio del programa aislado"];
    let mut notes: Vec<String> = Vec::new();
    let mut note = |s: String| {
        if !notes.contains(&s) {
            notes.push(s);
        }
    };
    let mut sources: [Option<Source>; 3] = [None, None, None];
    let mut wait = [0u32; 3];
    // Mientras se aísla un programa, también se oye la salida entera: solo para tapar lo que falte.
    let (mut whole, mut again, mut mender) = (None::<Source>, 0u32, Mender::default());
    // El programa aislado que se pidió y nunca estuvo abierto.
    let mut missing = String::new();
    let mut emitted = 0i64;
    let mut closed = 0usize;
    loop {
        let stopping = stop.load(Ordering::Relaxed);
        for i in 0..3 {
            let on = ctl.on[i].load(Ordering::Relaxed);
            let id = ctl.id[i].lock().unwrap().clone();
            // Al cambiar de dispositivo se conserva lo que ya se oyó y aún no se mezcló.
            let mut kept = None;
            if !on || sources[i].as_mut().is_some_and(|s| s.asked != id || s.outdated(i)) {
                kept = sources[i].take().filter(|_| on).map(|mut s| std::mem::take(&mut s.queue));
                wait[i] = 0;
                ctl.peak[i].store(0, Ordering::Relaxed);
            }
            if i == 2 && !on {
                missing.clear();
            }
            if on && sources[i].is_none() && !stopping {
                // Si no se puede abrir, se reintenta cada segundo.
                if wait[i] == 0 {
                    wait[i] = 50;
                    match Source::open(i, &id) {
                        Ok(mut s) => {
                            #[cfg(debug_assertions)]
                            note(format!("abierto {} {}", NAMES[i], s.id));
                            s.queue = kept.unwrap_or_default();
                            sources[i] = Some(s);
                            wait[i] = 0;
                            if i == 2 {
                                missing.clear();
                            }
                        }
                        // Aún no está abierto: se sigue buscando.
                        Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() && i == 2 => missing = id,
                        Err(e) => note(format!("Sin {}: {}", NAMES[i], e.message().trim())),
                    }
                } else {
                    wait[i] -= 1;
                }
            }
            if let Some(s) = &mut sources[i] {
                match s.drain(Some(line), emitted) {
                    Ok(p) => ctl.level(i, p),
                    Err(_) => {
                        note(format!("Se interrumpió: {}", NAMES[i]));
                        sources[i] = None;
                    }
                }
            }
        }
        if sources[2].is_none() || whole.as_mut().is_some_and(|w| w.outdated(0)) {
            whole = None;
            again = 0;
        }
        if sources[2].is_some() && whole.is_none() {
            if again == 0 {
                again = 50;
                whole = Source::open(0, "").ok();
            }
            again -= 1;
        }
        if let Some(w) = &mut whole {
            if w.drain(Some(line), emitted - RATE / 10).is_err() {
                whole = None;
            }
        }
        let (count, end) = line.closed();
        if count != closed {
            closed = count;
            for s in sources.iter_mut().chain([&mut whole]).flatten() {
                s.queue.truncate(end * RATE / 10_000_000);
            }
        }
        // Tras una suspensión el reloj salta horas: el sonido nunca pasa de donde va el vídeo.
        let now = line.place(now_100ns() - if stopping { 0 } else { DELAY }).media;
        let target = if stopping { now } else { now.min(line.reached()) } * RATE / 10_000_000;
        if let (Some(one), Some(w)) = (&mut sources[2], &mut whole) {
            mender.mend(&mut one.queue, &w.queue, emitted);
            // Se guarda una décima de lo ya mezclado, para comparar.
            let old = (emitted - RATE / 10 - w.queue.start).clamp(0, w.queue.data.len() as i64);
            w.queue.data.drain(..old as usize);
            w.queue.start += old;
        }
        while target - emitted >= if stopping { 1 } else { 1024 } {
            let n = (target - emitted).min(RATE / 10) as usize;
            let mut mix = vec![[0f32; 2]; n];
            for (i, s) in sources.iter_mut().enumerate() {
                if let Some(s) = s {
                    let volume = ctl.volume[i].load(Ordering::Relaxed) as f32 / 100.0;
                    s.queue.mix_into(&mut mix, emitted, volume);
                }
            }
            let bytes = (n * 4) as u32;
            let buf = MFCreateMemoryBuffer(bytes)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            let dst = std::slice::from_raw_parts_mut(p as *mut [i16; 2], n);
            for (d, s) in dst.iter_mut().zip(&mix) {
                d[0] = (s[0].clamp(-1.0, 1.0) * 32767.0) as i16;
                d[1] = (s[1].clamp(-1.0, 1.0) * 32767.0) as i16;
            }
            buf.Unlock()?;
            buf.SetCurrentLength(bytes)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(emitted * 10_000_000 / RATE)?;
            sample.SetSampleDuration(n as i64 * 10_000_000 / RATE)?;
            writer.WriteSample(stream, &sample)?;
            emitted += n as i64;
        }
        if stopping {
            if !missing.is_empty() {
                note(format!("Sin audio de {missing}: no estaba abierto"));
            }
            #[cfg(debug_assertions)]
            note(format!("huecos tapados: {}", mender.filled));
            return Ok(notes);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(v: f32, n: usize) -> Vec<[f32; 2]> {
        vec![[v; 2]; n]
    }

    #[test]
    fn una_pausa_no_mezcla_tramos() {
        let mut q = Queue::default();
        for i in 0..10 {
            q.push(i * 480, &block(0.5, 480), 0);
        }
        q.truncate(4000); // la pausa descarta de 4000 en adelante
        q.push(4000, &block(0.25, 480), 0); // al volver, sigue justo ahí
        let mut out = block(0.0, 4480);
        q.mix_into(&mut out, 0, 2.0);
        assert!(out[..4000].iter().all(|s| s[0] == 1.0));
        assert!(out[4000..].iter().all(|s| s[0] == 0.5));
    }

    #[test]
    fn dos_paquetes_a_la_misma_hora_se_suman() {
        let mut q = Queue::default();
        for i in 0..50 {
            q.push_mixed(i * 480, &block(0.5, 480), 0);
            q.push_mixed(i * 480 + 20, &block(0.25, 480), 0);
        }
        assert_eq!(q.data.len(), 24_000 + 20);
        assert!(q.data.iter().skip(20).take(23_000).all(|s| s[0] == 0.75));
    }

    #[test]
    fn un_reloj_que_se_desvia_no_se_suma() {
        // El sonido va un poco más rápido que el reloj: nada llega a la vez, solo se recoloca.
        let mut q = Queue::default();
        for i in 0..20_000 {
            q.push_mixed(i * 480 - i / 5, &block(0.5, 480), 0);
        }
        assert!(q.data.iter().all(|s| s[0] == 0.5));
    }

    #[test]
    fn el_silencio_no_adelanta_el_sonido() {
        let mut q = Queue::default();
        q.push(0, &block(0.5, 480), 0);
        q.push(9600, &block(0.5, 480), 0); // 200 ms sin paquetes
        let mut out = block(0.0, 10080);
        q.mix_into(&mut out, 0, 1.0);
        assert!(out[480..9600].iter().all(|s| s[0] == 0.0));
        assert!(out[9600..].iter().all(|s| s[0] == 0.5));
        q.push(8000, &block(0.9, 480), 10080); // llega tarde: se descarta
        let mut out = block(0.0, 480);
        q.mix_into(&mut out, 10080, 1.0);
        assert!(out.iter().all(|s| s[0] == 0.0));
    }
}
