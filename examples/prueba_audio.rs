//! Para probar el audio de un solo programa.
//! prueba_audio.exe tono <hz> <segundos>       suena bajísimo (-48 dB), casi no se oye
//! prueba_audio.exe dos <hz> <hz> <segundos> <salida> <salida> [tarde]   dos tonos, cada uno por la suya; el segundo entra más tarde
//! prueba_audio.exe captar <proceso> <segundos> [excluir,44100,entero,directo,poco]   segundo captador
//! prueba_audio.exe oir <hz>                   cuánto hay de ese tono en los altavoces, sin pasar por Oxido
//! prueba_audio.exe ver <video.mp4> <hz>        tramos con el mismo brillo (negro: 16) y décimas sin ese tono
//! prueba_audio.exe leer <video.mp4> <hz>...   cuánto hay de cada tono, en dB, por segundo

use std::time::{Duration, Instant};
use windows::core::{Interface, HSTRING};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

const RATE: f64 = 48_000.0;

/// Ruido que no se repite, para tonos de 0 Hz: hace de juego.
fn noise(n: u64) -> f32 {
    let x = (n / 4).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    ((x ^ x >> 29).wrapping_mul(0xBF58_476D_1CE4_E5B9) >> 40) as f32 / 8_388_608.0 - 1.0
}

/// `out`: trozo del identificador de la salida (vacío, la predeterminada).
unsafe fn tone(hz: f64, secs: f64, out: &str) {
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
    let mut dev = en.GetDefaultAudioEndpoint(eRender, eConsole).unwrap();
    if !out.is_empty() {
        let all = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).unwrap();
        dev = (0..all.GetCount().unwrap()).map(|i| all.Item(i).unwrap()).find(|d| d.GetId().unwrap().to_string().unwrap().contains(out)).expect("salida");
    }
    println!("{hz} Hz por {}", dev.GetId().unwrap().to_string().unwrap());
    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).unwrap();
    // SONIDO_<hz>: cómo abre el sonido ese tono. voz: modo de comunicaciones; crudo: sin efectos;
    // corto: con el periodo más corto que admita la salida; y una frecuencia de muestreo.
    let how = std::env::var(format!("SONIDO_{hz}")).unwrap_or_default();
    let rate: u32 = how.split(',').find_map(|v| v.parse().ok()).unwrap_or(48_000);
    let raw = how.contains("crudo");
    if how.contains("voz") || raw {
        let p = AudioClientProperties {
            cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
            bIsOffload: false.into(),
            eCategory: if how.contains("voz") { AudioCategory_Communications } else { AudioCategory_GameEffects },
            Options: if raw { AUDCLNT_STREAMOPTIONS_RAW } else { AUDCLNT_STREAMOPTIONS_NONE },
        };
        client.cast::<IAudioClient2>().unwrap().SetClientProperties(&p).unwrap();
    }
    let fmt = WAVEFORMATEX {
        wFormatTag: 3, nChannels: 2, nSamplesPerSec: rate, nAvgBytesPerSec: rate * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0,
    };
    if how.contains("corto") {
        let c = client.cast::<IAudioClient3>().unwrap();
        let mix = c.GetMixFormat().unwrap();
        let (mut a, mut b, mut min, mut d) = (0, 0, 0, 0);
        c.GetSharedModeEnginePeriod(mix, &mut a, &mut b, &mut min, &mut d).unwrap();
        println!("periodo {min} de {a}, canales {}", { (*mix).nChannels });
        c.InitializeSharedAudioStream(0, min, mix, None).unwrap();
        assert!({ (*mix).nChannels } == 2, "canales");
    } else {
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 2_000_000, 0, &fmt, None).unwrap();
    }
    let render: IAudioRenderClient = client.GetService().unwrap();
    let size = client.GetBufferSize().unwrap();
    client.Start().unwrap();
    let (t, mut n) = (Instant::now(), 0u64);
    while t.elapsed().as_secs_f64() < secs {
        let free = size - client.GetCurrentPadding().unwrap();
        if free > 0 {
            let p = render.GetBuffer(free).unwrap() as *mut [f32; 2];
            for s in std::slice::from_raw_parts_mut(p, free as usize) {
                let v = if hz > 0.0 { (n as f64 * hz * std::f64::consts::TAU / rate as f64).sin() as f32 } else { noise(n) };
                *s = [v * 0.004; 2];
                n += 1;
            }
            render.ReleaseBuffer(free, 0).unwrap();
        }
        std::thread::sleep(Duration::from_millis(if how.contains("corto") { 2 } else { 20 }));
    }
    client.Stop().unwrap();
}

#[windows::core::implement(IActivateAudioInterfaceCompletionHandler)]
struct Ready(std::sync::mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Ready_Impl {
    fn ActivateCompleted(&self, _: Option<&IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// Otro programa que capta a la vez el mismo sonido, como al compartir pantalla con voz.
unsafe fn grab(pid: u32, secs: f64, how: &str) {
    #[repr(C)]
    struct Blob(u16, [u16; 3], u32, *const AUDIOCLIENT_ACTIVATION_PARAMS);
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: if how.contains("excluir") { PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE } else { PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE },
            },
        },
    };
    let blob = Blob(65, [0; 3], std::mem::size_of_val(&params) as u32, &params);
    let (tx, rx) = std::sync::mpsc::channel();
    let ready: IActivateAudioInterfaceCompletionHandler = Ready(tx).into();
    let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&blob as *const _ as _), &ready).unwrap();
    rx.recv().unwrap();
    let (mut hr, mut out) = (windows::core::HRESULT(0), None::<windows::core::IUnknown>);
    op.GetActivateResult(&mut hr, &mut out).unwrap();
    let client: IAudioClient = out.unwrap().cast().unwrap();
    let rate = if how.contains("44100") { 44_100 } else { 48_000 };
    let size = if how.contains("entero") { 2u32 } else { 4 };
    let fmt = WAVEFORMATEX {
        wFormatTag: if size == 2 { 1 } else { 3 }, nChannels: 2, nSamplesPerSec: rate, nAvgBytesPerSec: rate * size * 2, nBlockAlign: size as u16 * 2, wBitsPerSample: size as u16 * 8, cbSize: 0,
    };
    let mut flags = AUDCLNT_STREAMFLAGS_LOOPBACK;
    if !how.contains("directo") {
        flags |= AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    }
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, if how.contains("poco") { 200_000 } else { 2_000_000 }, 0, &fmt, None).unwrap();
    let cap: IAudioCaptureClient = client.GetService().unwrap();
    client.Start().unwrap();
    let (t, mut total) = (Instant::now(), 0);
    while t.elapsed().as_secs_f64() < secs {
        while cap.GetNextPacketSize().unwrap() > 0 {
            let (mut p, mut n, mut f) = (std::ptr::null_mut(), 0, 0);
            cap.GetBuffer(&mut p, &mut n, &mut f, None, None).unwrap();
            total += n;
            cap.ReleaseBuffer(n).unwrap();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    client.Stop().unwrap();
    println!("captado {:.2} s", total as f64 / rate as f64);
}
fn level(c: &[f32], hz: f64) -> f64 {
    let (mut a, mut b) = (0.0, 0.0);
    for (i, s) in c.iter().enumerate() {
        let w = i as f64 * hz * std::f64::consts::TAU / RATE;
        a += *s as f64 * w.cos();
        b += *s as f64 * w.sin();
    }
    20.0 * ((a * a + b * b).sqrt() * 2.0 / c.len() as f64).max(1e-6).log10()
}

unsafe fn hear(hz: f64) {
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
    let client: IAudioClient = en.GetDefaultAudioEndpoint(eRender, eConsole).unwrap().Activate(CLSCTX_ALL, None).unwrap();
    let fmt = WAVEFORMATEX {
        wFormatTag: 3, nChannels: 2, nSamplesPerSec: 48_000, nAvgBytesPerSec: 384_000, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0,
    };
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_LOOPBACK, 5_000_000, 0, &fmt, None).unwrap();
    let cap: IAudioCaptureClient = client.GetService().unwrap();
    client.Start().unwrap();
    let mut v = Vec::new();
    while v.len() < 96_000 {
        std::thread::sleep(Duration::from_millis(20));
        while cap.GetNextPacketSize().unwrap() > 0 {
            let (mut p, mut n, mut f) = (std::ptr::null_mut(), 0, 0);
            cap.GetBuffer(&mut p, &mut n, &mut f, None, None).unwrap();
            v.extend(std::slice::from_raw_parts(p as *const [f32; 2], n as usize).iter().map(|s| s[0]));
            cap.ReleaseBuffer(n).unwrap();
        }
    }
    println!("{hz} Hz en los altavoces: {:.0} dB", level(&v[48_000..96_000], hz));
}

unsafe fn see(file: &str) {
    let r = MFCreateSourceReaderFromURL(&HSTRING::from(file), None).unwrap();
    let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let t = MFCreateMediaType().unwrap();
    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
    t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).unwrap();
    r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).unwrap();
    r.SetStreamSelection(video, true).unwrap();
    r.SetCurrentMediaType(video, None, &t).unwrap();
    let size = r.GetCurrentMediaType(video).unwrap().GetUINT64(&MF_MT_FRAME_SIZE).unwrap();
    let luma = ((size >> 32) * (size & 0xFFFF_FFFF)) as usize;
    // Principio, fotogramas, brillo medio y el del punto más claro.
    let mut runs: Vec<(f64, u32, f64, u8)> = Vec::new();
    let (mut end, mut gap) = (0i64, 0i64);
    loop {
        let (mut flags, mut at, mut s) = (0, 0i64, None);
        r.ReadSample(video, 0, None, Some(&mut flags), Some(&mut at), Some(&mut s)).unwrap();
        if let Some(s) = s {
            let b = s.ConvertToContiguousBuffer().unwrap();
            let (mut p, mut len) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut len)).unwrap();
            let y = std::slice::from_raw_parts(p, luma.min(len as usize));
            let (mut sum, mut top, mut count) = (0u64, 0u8, 0u64);
            for v in y.iter().step_by(7) {
                (sum, top, count) = (sum + *v as u64, top.max(*v), count + 1);
            }
            b.Unlock().unwrap();
            let mean = sum as f64 / count as f64;
            match runs.last_mut() {
                Some(l) if (l.2 - mean).abs() < 3.0 => (l.1, l.3) = (l.1 + 1, l.3.max(top)),
                _ => runs.push((at as f64 / 1e7, 1, mean, top)),
            }
            gap = gap.max(at - end);
            end = at + s.GetSampleDuration().unwrap_or(0);
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
    }
    for (at, n, mean, top) in runs {
        println!("  {at:6.2} s: {n:4} fotogramas, brillo {mean:.0}, máximo {top}");
    }
    println!("{:.2} s de imagen, mayor hueco {:.1} ms", end as f64 / 1e7, gap as f64 / 1e4);
}

unsafe fn read(file: &str, tones: &[f64], short: bool) {
    let r = MFCreateSourceReaderFromURL(&HSTRING::from(file), None).unwrap();
    let audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    let t = MFCreateMediaType().unwrap();
    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).unwrap();
    t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).unwrap();
    r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).unwrap();
    r.SetStreamSelection(audio, true).unwrap();
    r.SetCurrentMediaType(audio, None, &t).unwrap();
    let mut left: Vec<f32> = Vec::new();
    loop {
        let (mut flags, mut s) = (0, None);
        r.ReadSample(audio, 0, None, Some(&mut flags), None, Some(&mut s)).unwrap();
        if let Some(s) = s {
            let b = s.ConvertToContiguousBuffer().unwrap();
            let (mut p, mut len) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut len)).unwrap();
            left.extend(std::slice::from_raw_parts(p as *const [f32; 2], len as usize / 8).iter().map(|s| s[0]));
            b.Unlock().unwrap();
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
    }
    println!("{:.2} s de audio", left.len() as f64 / RATE);
    if short {
        let low = level(&left[24_000..72_000], tones[0]) - 6.0;
        let holes: Vec<String> = left
            .chunks_exact(4800)
            .enumerate()
            .filter(|(_, c)| level(c, tones[0]) < low)
            .map(|(i, _)| format!("{:.1}", i as f64 / 10.0))
            .collect();
        println!("tono {:.0} dB, décimas sin él: {holes:?}", low + 6.0);
        return;
    }
    for hz in tones {
        let v: Vec<String> = left
            .chunks_exact(48_000)
            .map(|c| format!("{:.0}", level(c, *hz)))
            .collect();
        println!("{hz} Hz: {}", v.join(" "));
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        match a[1].as_str() {
            "tono" => tone(a[2].parse().unwrap(), a[3].parse().unwrap(), a.get(4).map_or("", |v| v)),
            // Un mismo programa por dos salidas a la vez, como un juego con chat de voz.
            "dos" => {
                let (one, two, secs): (f64, f64, f64) = (a[2].parse().unwrap(), a[3].parse().unwrap(), a[4].parse().unwrap());
                let (second, late) = (a[6].clone(), a.get(7).map_or(0.0, |v| v.parse().unwrap()));
                let t = std::thread::spawn(move || {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    std::thread::sleep(Duration::from_secs_f64(late));
                    tone(two, secs - late, &second)
                });
                tone(one, secs, &a[5]);
                t.join().unwrap();
            }
            "captar" => grab(a[2].parse().unwrap(), a[3].parse().unwrap(), a.get(4).map_or("", |v| v)),
            "oir" => hear(a[2].parse().unwrap()),
            what => {
                MFStartup(MF_VERSION, MFSTARTUP_LITE).unwrap();
                if what == "ver" {
                    see(&a[2]);
                }
                read(&a[2], &a[3..].iter().map(|v| v.parse().unwrap()).collect::<Vec<_>>(), what == "ver")
            }
        }
    }
}
