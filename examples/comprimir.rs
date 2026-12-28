//! Comprime imagen cruda (NV12 por la entrada) con el mismo motor que la grabadora, para comparar
//! peso y calidad:  comprimir <salida.mp4> <h264|hevc> <mbps> <fps> [clave=valor…]   |   comprimir lista
use std::io::Read;
use windows::core::{Interface, Result, GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

const KEYS: [(&str, GUID); 14] = [
    ("modo", CODECAPI_AVEncCommonRateControlMode),
    ("calidad", CODECAPI_AVEncCommonQuality),
    ("media", CODECAPI_AVEncCommonMeanBitRate),
    ("max", CODECAPI_AVEncCommonMaxBitRate),
    ("bufer", CODECAPI_AVEncCommonBufferSize),
    ("b", CODECAPI_AVEncMPVDefaultBPictureCount),
    ("qp", CODECAPI_AVEncVideoEncodeQP),
    ("qpmin", CODECAPI_AVEncVideoMinQP),
    ("qpmax", CODECAPI_AVEncVideoMaxQP),
    ("gop", CODECAPI_AVEncMPVGOPSize),
    ("esfuerzo", CODECAPI_AVEncCommonQualityVsSpeed),
    ("cabac", CODECAPI_AVEncH264CABACEnable),
    ("adaptar", CODECAPI_AVEncAdaptiveMode),
    ("latencia", CODECAPI_AVEncCommonLowLatency),
];

fn kind(sub: &GUID, w: u32, h: u32, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (fps as u64) << 32 | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

unsafe fn list() -> Result<()> {
    for (name, sub) in [("h264", MFVideoFormat_H264), ("hevc", MFVideoFormat_HEVC)] {
        let info = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: sub };
        let (mut p, mut n) = (std::ptr::null_mut(), 0u32);
        MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, None, Some(&info), &mut p, &mut n)?;
        for a in std::slice::from_raw_parts(p, n as usize).iter().flatten() {
            let mut b = [0u16; 128];
            let _ = a.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut b, None);
            println!("{name}: {}", String::from_utf16_lossy(&b).trim_end_matches('\0'));
            let Ok(t) = a.ActivateObject::<IMFTransform>() else { continue };
            let Ok(c) = t.cast::<ICodecAPI>() else { continue };
            for (k, g) in KEYS {
                println!("  {k}: admite={} ahora={:?}", c.IsSupported(&g).is_ok(), c.GetValue(&g).ok());
            }
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        if a[1] == "lista" {
            return list();
        }
        let tam = std::env::var("TAM").unwrap_or("1920x1080".into());
        let (w, h) = tam.split_once('x').map(|(w, h)| (w.parse::<u32>().unwrap(), h.parse::<u32>().unwrap())).unwrap();
        let (mbps, fps): (f64, u32) = (a[3].parse().unwrap(), a[4].parse().unwrap());
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 4)?;
        let attrs = attrs.unwrap();
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, if std::env::var_os("NORMAL").is_some() { &MFTranscodeContainerType_MPEG4 } else { &MFTranscodeContainerType_FMPEG4 })?;
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(&a[1]), None, &attrs)?;
        let hevc = a[2] == "hevc";
        let out = kind(if hevc { &MFVideoFormat_HEVC } else { &MFVideoFormat_H264 }, w, h, fps)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, (mbps * 1e6) as u32)?;
        if std::env::var_os("SINPERFIL").is_none() { out.SetUINT32(&MF_MT_MPEG2_PROFILE, if hevc { eAVEncH265VProfile_Main_420_8.0 } else { eAVEncH264VProfile_High.0 } as u32)?; }
        out.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, fps * 2)?;
        let v = writer.AddStream(&out).inspect_err(|_| println!("AddStream"))?;
        let mut conf = None;
        MFCreateAttributes(&mut conf, 8)?;
        let conf = conf.unwrap();
        for s in &a[5..] {
            let (k, x) = s.split_once('=').unwrap();
            let g = KEYS.iter().find(|y| y.0 == k).expect("clave").1;
            if k == "qp" {
                conf.SetUINT64(&g, x.parse().unwrap())?;
            } else {
                conf.SetUINT32(&g, x.parse().unwrap())?;
            }
        }
        writer.SetInputMediaType(v, &kind(&MFVideoFormat_NV12, w, h, fps)?, &conf).inspect_err(|_| println!("SetInput"))?;
        writer.BeginWriting().inspect_err(|_| println!("Begin"))?;
        let size = w * h * 3 / 2;
        let mut stdin = std::io::stdin().lock();
        let mut frame = vec![0u8; size as usize];
        let at = |n: i64| n * 10_000_000 / fps as i64;
        let mut n = 0;
        while stdin.read_exact(&mut frame).is_ok() {
            let b = MFCreateMemoryBuffer(size)?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(frame.as_ptr(), p, size as usize);
            b.Unlock()?;
            b.SetCurrentLength(size)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            s.SetSampleTime(at(n))?;
            s.SetSampleDuration(at(n + 1) - at(n))?;
            writer.WriteSample(v, &s)?;
            n += 1;
        }
        writer.Finalize()?;
        println!("{n} fotogramas");
    }
    Ok(())
}
