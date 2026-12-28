//! Captura (Desktop Duplication) -> cursor -> NV12 (Video Processor) -> H.264 por hardware -> MP4.
//! Los fotogramas no salen nunca de la memoria de la GPU.

use crate::audio::Controls;
use crate::gate::Gate;
use crate::timeline::Timeline;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::{s, w, Error, Interface, Result, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::Security::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

#[derive(Clone)]
pub struct Options {
    pub fps: u32,
    /// Alto del vídeo; con 0, o si la pantalla es más baja, el de la pantalla.
    pub height: u32,
    /// Bits por segundo de referencia; con calidad constante solo cuenta si la tarjeta no la admite.
    pub bitrate: u32,
    /// Calidad constante, de 1 a 100; con 0 se usa siempre `bitrate`.
    pub quality: u32,
    /// Bytes que siempre quedan libres en el disco: al llegar ahí se termina el vídeo.
    pub reserve: u64,
}

/// Espacio que se deja libre: hace falta para cerrar bien el archivo.
pub const RESERVE: u64 = 500 << 20;

/// Bytes libres en el disco de `path`.
pub fn free_space(path: &Path) -> Option<u64> {
    let mut free = 0;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(path.as_os_str()), None, None, Some(&mut free)) }.ok()?;
    Some(free)
}

/// Pasa este programa a los núcleos de bajo consumo, si el procesador los tiene, para dejar los
/// rápidos al juego; con `false` vuelve a lo normal. Windows puede usar otros si esos están llenos.
unsafe fn efficient(on: bool) {
    let me = GetCurrentProcess();
    if !on {
        let _ = SetProcessDefaultCpuSets(me, None);
        return;
    }
    let mut size = 0u32;
    let _ = GetSystemCpuSetInformation(None, 0, &mut size, me, 0);
    // De 8 en 8 bytes, para que quede alineado.
    let mut raw = vec![0u64; size as usize / 8 + 1];
    if !GetSystemCpuSetInformation(Some(raw.as_mut_ptr() as _), size, &mut size, me, 0).as_bool() {
        return;
    }
    let (mut at, mut all) = (0usize, Vec::new());
    while at < size as usize {
        let i = &*((raw.as_ptr() as *const u8).add(at) as *const SYSTEM_CPU_SET_INFORMATION);
        if i.Size == 0 {
            break;
        }
        if i.Type == CpuSetInformation {
            let c = i.Anonymous.CpuSet;
            all.push((c.EfficiencyClass, c.Id));
        }
        at += i.Size as usize;
    }
    let low = all.iter().map(|c| c.0).min().unwrap_or(0);
    let ids: Vec<u32> = all.iter().filter(|c| c.0 == low).map(|c| c.1).collect();
    // Con todos iguales no hay nada que elegir; con muy pocos, irían apretados.
    if ids.len() < all.len() && ids.len() >= 4 {
        let _ = SetProcessDefaultCpuSets(me, Some(&ids));
    }
}

/// Cuánto ha estado suspendido el PC desde que arrancó, en ms.
fn slept() -> u64 {
    let mut awake = 0;
    unsafe {
        let total = GetTickCount64();
        if !QueryUnbiasedInterruptTime(&mut awake).as_bool() {
            return 0;
        }
        total.saturating_sub(awake / 10_000)
    }
}

/// Pide turno preferente en la tarjeta gráfica: con un juego que la llena, los encargos de la
/// grabación se quedaban al final de la cola y el vídeo se congelaba. No añade trabajo, solo lo
/// adelanta. Windows lo concede a los administradores; a los demás, puede que solo una parte.
unsafe fn gpu_first(on: bool) {
    let mut token = HANDLE::default();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token).is_ok() {
        let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        if LookupPrivilegeValueW(None, SE_INC_BASE_PRIORITY_NAME, &mut p.Privileges[0].Luid).is_ok() {
            let _ = AdjustTokenPrivileges(token, false, Some(&p), 0, None, None);
        }
        let _ = CloseHandle(token);
    }
    let Ok(dll) = LoadLibraryW(w!("gdi32.dll")) else { return };
    if let Some(f) = GetProcAddress(dll, s!("D3DKMTSetProcessSchedulingPriorityClass")) {
        let f: unsafe extern "system" fn(HANDLE, i32) -> i32 = std::mem::transmute(f);
        // Alta; si no la concede, por encima de lo normal. Al terminar, la normal.
        let _ = if on { f(GetCurrentProcess(), 4) >= 0 || f(GetCurrentProcess(), 3) >= 0 } else { f(GetCurrentProcess(), 2) >= 0 };
    }
}

/// La imagen de una escena.
#[derive(Clone, Default, PartialEq, Debug)]
pub enum Look {
    /// Sin imagen, o con ella oculta.
    #[default]
    Black,
    Screen,
    /// Ejecutable del juego: con él detrás, o sin pantalla completa, la imagen es negra.
    Game(String),
}

impl Look {
    fn code(&self) -> u8 {
        match self {
            Look::Black => 0,
            Look::Screen => 1,
            Look::Game(_) => 2,
        }
    }
}

/// La escena que se quiere ver y cuánto dura el fundido hasta ella.
#[derive(Clone, Default)]
pub struct Target {
    pub look: Look,
    pub fade_ms: u32,
}

/// Qué se copia de la pantalla en cada momento.
#[derive(Default)]
struct Flow {
    gate: Gate,
    /// Se copia mientras este juego esté delante.
    game: AtomicU64,
    /// Se copia siempre.
    all: AtomicBool,
}

impl Flow {
    fn copies(&self) -> bool {
        self.all.load(Ordering::SeqCst) || self.gate.is_open(self.game.load(Ordering::SeqCst))
    }
}

/// Un cambio de escena que aún espera a tener imagen.
struct Next {
    to: Target,
    /// Número del juego en `Gate`; 0 si aún no se vigila.
    game: u64,
    asked: i64,
    seq: u64,
    /// Desde cuándo está el juego delante, y la imagen que había.
    open: Option<(i64, u64)>,
}

/// La última imagen de la escena anterior, para fundirla con la nueva.
struct Old {
    srv: ID3D11ShaderResourceView,
    out: ID3D11VideoProcessorOutputView,
    vproc: ID3D11VideoProcessor,
}

/// Lo que comparten la ventana y la grabación en marcha.
#[derive(Default)]
pub struct Live {
    pub stop: AtomicBool,
    pub paused: AtomicBool,
    /// Si ahora mismo se está grabando de verdad.
    pub active: AtomicBool,
    /// Milisegundos de vídeo grabados.
    pub ms: AtomicU64,
    /// Por qué no se ve el juego, si no está delante.
    pub reason: Mutex<String>,
    /// Fotogramas guardados y perdidos hasta ahora.
    pub frames: AtomicU64,
    pub dropped: AtomicU64,
    /// La vista previa se ve; si no, no se dibuja.
    pub show: AtomicBool,
    /// Hay que volver a dibujarla aunque la imagen no haya cambiado.
    pub dirty: AtomicBool,
    /// Ya se ha dibujado alguna imagen.
    pub presented: AtomicBool,
    pub target: Mutex<Target>,
    /// Aumenta cada vez que cambia `target`.
    pub turn: AtomicU64,
    /// Lo que se está grabando ahora: 0 nada, 1 la pantalla, 2 un juego.
    pub look: AtomicU8,
    /// Se está grabando la imagen de ese juego; si no está delante, se graba en negro.
    pub seen: AtomicBool,
    pub audio: Controls,
    /// Solo para pruebas: no apartarse a los núcleos de bajo consumo.
    pub all_cores: AtomicBool,
}

#[derive(Default, Debug)]
pub struct Stats {
    pub frames: u64,
    /// Fotogramas en los que la pantalla había cambiado.
    pub fresh: u64,
    /// Fotogramas perdidos porque el codificador no daba abasto.
    pub dropped: u64,
    /// Tiempo medio y máximo (ms) que tarda en prepararse un fotograma.
    pub render_avg: f64,
    pub render_max: f64,
    /// Veces que se detuvo y siguió: solo con la pausa o si se suspende el PC.
    pub resumes: u32,
    pub notes: Vec<String>,
}

pub fn now_100ns() -> i64 {
    unsafe {
        let (mut f, mut c) = (0i64, 0i64);
        let _ = QueryPerformanceFrequency(&mut f);
        let _ = QueryPerformanceCounter(&mut c);
        (c as i128 * 10_000_000 / f as i128) as i64
    }
}

fn fail(msg: &str) -> Error {
    Error::new(E_FAIL, msg)
}

struct Shared<T>(T);
// El SinkWriter admite llamadas desde varios hilos.
unsafe impl<T> Send for Shared<T> {}

struct Cursor {
    visible: bool,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    normal: Option<ID3D11ShaderResourceView>,
    xor: Option<ID3D11ShaderResourceView>,
}

/// La captura usa su propio dispositivo: AcquireNextFrame retiene el suyo mientras espera y, si
/// fuera el mismo, frenaría la conversión y el codificador. La imagen pasa por una textura compartida.
struct Capture {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    output: IDXGIOutput1,
    dup: IDXGIOutputDuplication,
    desk: ID3D11Texture2D,
    lock: IDXGIKeyedMutex,
}

type Shape = (Vec<u8>, DXGI_OUTDUPL_POINTER_SHAPE_INFO);

struct Gpu {
    /// Turno de uso de `desk`, compartida con la captura.
    lock: IDXGIKeyedMutex,
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    /// Se incrementa con cada imagen nueva de la pantalla.
    seq: u64,
    w: u32,
    h: u32,
    /// Tamaño del vídeo: la tarjeta reduce la imagen al convertirla.
    out: (u32, u32),
    desk: ID3D11Texture2D,
    comp: ID3D11Texture2D,
    comp_rtv: ID3D11RenderTargetView,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    ps_scaled: ID3D11PixelShader,
    ps_y: ID3D11PixelShader,
    ps_uv: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    desk_srv: ID3D11ShaderResourceView,
    comp_srv: ID3D11ShaderResourceView,
    blend_alpha: ID3D11BlendState,
    blend_xor: ID3D11BlendState,
    blend_fade: ID3D11BlendState,
    old: Option<Old>,
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
    venum: ID3D11VideoProcessorEnumerator,
    vproc: ID3D11VideoProcessor,
    view_desk: ID3D11VideoProcessorInputView,
    view_comp: ID3D11VideoProcessorInputView,
    cursor: Cursor,
    /// Escala y desplazamiento de la pantalla dentro de `desk`; solo cambian si el juego cambió la
    /// resolución después de empezar.
    fit: (f32, f32, f32),
}

/// Ya compilados (ver `examples\sombreadores.rs`): hacerlo en cada arranque retrasaba la imagen.
const VS: &[u8] = include_bytes!("gpu/vs.bin");
const PS: &[u8] = include_bytes!("gpu/ps.bin");
const PS_SCALED: &[u8] = include_bytes!("gpu/ps_scaled.bin");
const PS_Y: &[u8] = include_bytes!("gpu/ps_y.bin");
const PS_UV: &[u8] = include_bytes!("gpu/ps_uv.bin");

const LINEAR: D3D11_SAMPLER_DESC = D3D11_SAMPLER_DESC {
    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
    MipLODBias: 0.0,
    MaxAnisotropy: 0,
    ComparisonFunc: D3D11_COMPARISON_NEVER,
    BorderColor: [0.0; 4],
    MinLOD: 0.0,
    MaxLOD: 0.0,
};

impl Gpu {
    unsafe fn new(fps: u32, height: u32) -> Result<(Gpu, Capture)> {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        // Monitor principal: el que contiene el origen del escritorio.
        let mut found = None;
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            a += 1;
            let mut o = 0;
            while let Ok(out) = adapter.EnumOutputs(o) {
                o += 1;
                let d = out.GetDesc()?;
                let r = d.DesktopCoordinates;
                if d.AttachedToDesktop.as_bool() && r.left == 0 && r.top == 0 {
                    found = Some((adapter.clone(), out, r));
                }
            }
        }
        let (adapter, out, r) = found.ok_or_else(|| fail("No se encontró el monitor principal"))?;
        let (w, h) = ((r.right - r.left) as u32 & !1, (r.bottom - r.top) as u32 & !1);

        // Solo para pruebas: como si la pantalla hubiera cambiado de tamaño tras empezar.
        #[cfg(debug_assertions)]
        let (w, h) = std::env::var("OXIDO_LIENZO").map_or((w, h), |v| {
            let (a, b) = v.split_once('x').unwrap();
            (a.parse().unwrap(), b.parse().unwrap())
        });
        let size = output_size(w, h, height);

        let device = || -> Result<(ID3D11Device, ID3D11DeviceContext)> {
        let (mut dev, mut ctx) = (None, None);
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT
                | D3D11_CREATE_DEVICE_VIDEO_SUPPORT
                | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )?;
        let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
        // Que un juego al 100 % de GPU no deje sin turno a la captura.
        // La primera es la escala absoluta, que usa también OBS; si no la admite, la más alta normal.
        let d: IDXGIDevice = dev.cast()?;
        let _ = d.SetGPUThreadPriority(0x4000_001E).or_else(|_| d.SetGPUThreadPriority(7));
        Ok((dev, ctx))
        };
        let (dev, ctx) = device()?;
        let (cdev, cctx) = device()?;
        let _ = dev.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);

        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let tex = |d: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC| -> Result<ID3D11Texture2D> {
            let mut t = None;
            d.CreateTexture2D(desc, None, Some(&mut t))?;
            Ok(t.unwrap())
        };
        let shared = D3D11_TEXTURE2D_DESC { MiscFlags: D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32, ..desc };
        let cdesk = tex(&cdev, &shared)?;
        let handle = cdesk.cast::<IDXGIResource>()?.GetSharedHandle()?;
        let mut opened: Option<ID3D11Texture2D> = None;
        dev.OpenSharedResource(handle, &mut opened)?;
        let desk = opened.unwrap();
        let lock: IDXGIKeyedMutex = desk.cast()?;
        let clock: IDXGIKeyedMutex = cdesk.cast()?;
        let comp = tex(&dev, &desc)?;
        lock.AcquireSync(0, 1000)?;
        for t in [&desk, &comp] {
            let mut v = None;
            dev.CreateRenderTargetView(t, None, Some(&mut v))?;
            ctx.ClearRenderTargetView(v.as_ref().unwrap(), &[0.0, 0.0, 0.0, 1.0]);
        }
        lock.ReleaseSync(0)?;
        let mut comp_rtv = None;
        dev.CreateRenderTargetView(&comp, None, Some(&mut comp_rtv))?;

        let (mut vs, mut ps) = (None, None);
        dev.CreateVertexShader(VS, None, Some(&mut vs))?;
        dev.CreatePixelShader(PS, None, Some(&mut ps))?;
        let mut ps_scaled = None;
        dev.CreatePixelShader(PS_SCALED, None, Some(&mut ps_scaled))?;
        let (mut ps_y, mut ps_uv) = (None, None);
        dev.CreatePixelShader(PS_Y, None, Some(&mut ps_y))?;
        dev.CreatePixelShader(PS_UV, None, Some(&mut ps_uv))?;
        let mut sampler = None;
        dev.CreateSamplerState(&LINEAR, Some(&mut sampler))?;
        let (mut desk_srv, mut comp_srv) = (None, None);
        dev.CreateShaderResourceView(&desk, None, Some(&mut desk_srv))?;
        dev.CreateShaderResourceView(&comp, None, Some(&mut comp_srv))?;
        let blend = |src, dst| -> Result<ID3D11BlendState> {
            let mut d = D3D11_BLEND_DESC::default();
            d.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: src,
                DestBlend: dst,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ZERO,
                DestBlendAlpha: D3D11_BLEND_ONE,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: 0xF,
            };
            let mut b = None;
            dev.CreateBlendState(&d, Some(&mut b))?;
            Ok(b.unwrap())
        };
        let blend_alpha = blend(D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_INV_SRC_ALPHA)?;
        let blend_xor = blend(D3D11_BLEND_INV_DEST_COLOR, D3D11_BLEND_INV_SRC_COLOR)?;
        let blend_fade = blend(D3D11_BLEND_BLEND_FACTOR, D3D11_BLEND_INV_BLEND_FACTOR)?;

        let vdev: ID3D11VideoDevice = dev.cast()?;
        let vctx: ID3D11VideoContext1 = ctx.cast()?;
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let cd = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: w,
            InputHeight: h,
            OutputFrameRate: rate,
            OutputWidth: size.0,
            OutputHeight: size.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let venum = vdev.CreateVideoProcessorEnumerator(&cd)?;
        let vproc = vdev.CreateVideoProcessor(&venum, 0)?;
        vctx.VideoProcessorSetStreamAutoProcessingMode(&vproc, 0, false);
        vctx.VideoProcessorSetStreamColorSpace1(&vproc, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        vctx.VideoProcessorSetOutputColorSpace1(&vproc, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
        let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let input = |t: &ID3D11Texture2D| -> Result<ID3D11VideoProcessorInputView> {
            let mut v = None;
            vdev.CreateVideoProcessorInputView(t, &venum, &ivd, Some(&mut v))?;
            Ok(v.unwrap())
        };
        let (view_desk, view_comp) = (input(&desk)?, input(&comp)?);

        let output: IDXGIOutput1 = out.cast()?;
        let dup = output
            .DuplicateOutput(&cdev)
            .map_err(|e| fail(&format!("No se pudo capturar la pantalla: {}", e.message())))?;
        let gpu = Gpu {
            lock,
            dev,
            ctx,
            seq: 0,
            w,
            h,
            out: size,
            desk,
            comp,
            comp_rtv: comp_rtv.unwrap(),
            vs: vs.unwrap(),
            ps: ps.unwrap(),
            ps_scaled: ps_scaled.unwrap(),
            ps_y: ps_y.unwrap(),
            ps_uv: ps_uv.unwrap(),
            sampler: sampler.unwrap(),
            desk_srv: desk_srv.unwrap(),
            comp_srv: comp_srv.unwrap(),
            blend_alpha,
            blend_xor,
            blend_fade,
            old: None,
            vdev,
            vctx,
            venum,
            vproc,
            view_desk,
            view_comp,
            cursor: Cursor { visible: false, x: 0, y: 0, w: 0, h: 0, normal: None, xor: None },
            fit: (1.0, 0.0, 0.0),
        };
        Ok((gpu, Capture { dev: cdev, ctx: cctx, output, dup, desk: cdesk, lock: clock }))
    }

    /// Incorpora la posición y la forma del cursor de un fotograma recién adquirido.
    unsafe fn apply(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO, shape: Option<Shape>, fresh: bool) -> Result<()> {
        if info.LastMouseUpdateTime != 0 {
            self.cursor.visible = info.PointerPosition.Visible.as_bool();
            self.cursor.x = info.PointerPosition.Position.x;
            self.cursor.y = info.PointerPosition.Position.y;
        }
        if let Some((data, si)) = shape {
            self.set_shape(&data, &si)?;
        }
        if fresh {
            self.seq += 1;
        }
        Ok(())
    }

    unsafe fn set_shape(&mut self, shape: &[u8], si: &DXGI_OUTDUPL_POINTER_SHAPE_INFO) -> Result<()> {
        let mono = si.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
        let masked = si.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32;
        let (w, h, pitch) = (si.Width as usize, si.Height as usize / if mono { 2 } else { 1 }, si.Pitch as usize);
        let mut normal = vec![0u32; w * h];
        let mut xor = vec![0u32; w * h];
        let mut any_xor = false;
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if mono {
                    let bit = |row: usize| shape[row * pitch + x / 8] >> (7 - x % 8) & 1;
                    match (bit(y), bit(y + h)) {
                        (0, 0) => normal[i] = 0xFF00_0000,
                        (0, _) => normal[i] = 0xFFFF_FFFF,
                        (_, 0) => {}
                        _ => {
                            xor[i] = 0xFFFF_FFFF;
                            any_xor = true;
                        }
                    }
                } else {
                    let o = y * pitch + x * 4;
                    let p = u32::from_le_bytes(shape[o..o + 4].try_into().unwrap());
                    if !masked {
                        normal[i] = p;
                    } else if p >> 24 == 0 {
                        normal[i] = p | 0xFF00_0000;
                    } else if p & 0xFF_FFFF != 0 {
                        xor[i] = p;
                        any_xor = true;
                    }
                }
            }
        }
        let make = |px: &[u32]| -> Result<ID3D11ShaderResourceView> {
            let d = D3D11_TEXTURE2D_DESC {
                Width: w as u32,
                Height: h as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let init = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as _, SysMemPitch: w as u32 * 4, SysMemSlicePitch: 0 };
            let (mut t, mut v) = (None, None);
            self.dev.CreateTexture2D(&d, Some(&init), Some(&mut t))?;
            self.dev.CreateShaderResourceView(t.as_ref().unwrap(), None, Some(&mut v))?;
            Ok(v.unwrap())
        };
        self.cursor.normal = Some(make(&normal)?);
        self.cursor.xor = if any_xor { Some(make(&xor)?) } else { None };
        (self.cursor.w, self.cursor.h) = (w as u32, h as u32);
        Ok(())
    }

    unsafe fn draw_cursor(&self, sx: f32, sy: f32) {
        let (c, x) = (&self.cursor, &self.ctx);
        let (k, ox, oy) = self.fit;
        x.RSSetViewports(Some(&[D3D11_VIEWPORT {
            TopLeftX: (c.x as f32 * k + ox) * sx,
            TopLeftY: (c.y as f32 * k + oy) * sy,
            Width: c.w as f32 * k * sx,
            Height: c.h as f32 * k * sy,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]));
        x.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        x.VSSetShader(&self.vs, None);
        x.PSSetShader(&self.ps, None);
        for (srv, blend) in [(&c.normal, &self.blend_alpha), (&c.xor, &self.blend_xor)] {
            if srv.is_some() {
                x.PSSetShaderResources(0, Some(&[srv.clone()]));
                x.OMSetBlendState(blend, None, u32::MAX);
                x.Draw(3, 0);
            }
        }
    }

    /// Dibuja la última imagen, reducida, en la vista previa.
    unsafe fn draw_preview(&self, target: &ID3D11RenderTargetView, w: u32, h: u32) -> Result<()> {
        self.lock.AcquireSync(0, 1000)?;
        let x = &self.ctx;
        x.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
        x.OMSetBlendState(None, None, u32::MAX);
        x.RSSetViewports(Some(&[D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: w as f32,
            Height: h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]));
        x.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        x.VSSetShader(&self.vs, None);
        x.PSSetShader(&self.ps_scaled, None);
        x.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        x.PSSetShaderResources(0, Some(&[Some(self.desk_srv.clone())]));
        x.Draw(3, 0);
        if self.cursor.visible && self.cursor.normal.is_some() {
            self.draw_cursor(w as f32 / self.w as f32, h as f32 / self.h as f32);
        }
        // `desk` no puede quedar conectada: la usa también la captura.
        x.PSSetShaderResources(0, Some(&[None]));
        x.OMSetRenderTargets(None, None);
        x.Flush();
        self.lock.ReleaseSync(0)
    }

    /// Guarda un fotograma ya grabado como imagen de partida del fundido. Se parte de uno grabado
    /// y no de la pantalla para que nunca aparezca algo que no se iba a grabar.
    unsafe fn keep(&mut self, s: &IMFSample) -> Result<()> {
        let (tex, slice) = texture(s)?;
        if self.old.is_none() {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            self.comp.GetDesc(&mut d);
            let (mut t, mut srv, mut out) = (None, None, None);
            self.dev.CreateTexture2D(&d, None, Some(&mut t))?;
            let t = t.unwrap();
            self.dev.CreateShaderResourceView(&t, None, Some(&mut srv))?;
            let od = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            self.vdev.CreateVideoProcessorOutputView(&t, &self.venum, &od, Some(&mut out))?;
            let vproc = self.vdev.CreateVideoProcessor(&self.venum, 0)?;
            self.vctx.VideoProcessorSetStreamAutoProcessingMode(&vproc, 0, false);
            self.vctx.VideoProcessorSetStreamColorSpace1(&vproc, 0, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            self.vctx.VideoProcessorSetOutputColorSpace1(&vproc, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            self.old = Some(Old { srv: srv.unwrap(), out: out.unwrap(), vproc });
        }
        let old = self.old.as_ref().unwrap();
        let id = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: slice },
            },
        };
        let mut view = None;
        self.vdev.CreateVideoProcessorInputView(&tex, &self.venum, &id, Some(&mut view))?;
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(view),
            ..Default::default()
        };
        let r = self.vctx.VideoProcessorBlt(&old.vproc, &old.out, 0, std::slice::from_ref(&stream));
        std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
        r
    }

    /// Dibuja la escena y la convierte a NV12 dentro de `dst`. `black`: sin imagen. `fade`: cuánto
    /// queda de la escena anterior, de 1 a 0.
    unsafe fn render(&self, dst: &ID3D11Texture2D, slice: u32, black: bool, fade: f32) -> Result<()> {
        self.lock.AcquireSync(0, 1000)?;
        let r = self.render_locked(dst, slice, black, fade);
        // Envía ya el trabajo a la GPU: el codificador lo lee desde otro hilo.
        self.ctx.Flush();
        self.lock.ReleaseSync(0)?;
        r
    }

    unsafe fn render_locked(&self, dst: &ID3D11Texture2D, slice: u32, black: bool, fade: f32) -> Result<()> {
        let c = &self.cursor;
        let (mut view, mut srv) = (&self.view_desk, &self.desk_srv);
        let cursor = !black && c.visible && c.normal.is_some();
        let old = self.old.as_ref().filter(|_| fade > 0.0);
        if black || cursor || old.is_some() {
            (view, srv) = (&self.view_comp, &self.comp_srv);
            let x = &self.ctx;
            if black {
                x.ClearRenderTargetView(&self.comp_rtv, &[0.0, 0.0, 0.0, 1.0]);
            } else {
                x.CopyResource(&self.comp, &self.desk);
            }
            x.OMSetRenderTargets(Some(&[Some(self.comp_rtv.clone())]), None);
            if cursor {
                self.draw_cursor(1.0, 1.0);
            }
            if let Some(o) = old {
                x.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: self.w as f32,
                    Height: self.h as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]));
                x.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                x.VSSetShader(&self.vs, None);
                x.PSSetShader(&self.ps, None);
                x.PSSetShaderResources(0, Some(&[Some(o.srv.clone())]));
                x.OMSetBlendState(&self.blend_fade, Some(&[fade; 4]), u32::MAX);
                x.Draw(3, 0);
                x.PSSetShaderResources(0, Some(&[None]));
            }
            x.OMSetRenderTargets(None, None);
        }

        if self.convert(dst, slice, srv).is_ok() {
            return Ok(());
        }
        // Por si la tarjeta no deja dibujar directamente en NV12.
        let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2DARRAY,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2DArray: D3D11_TEX2D_ARRAY_VPOV { MipSlice: 0, FirstArraySlice: slice, ArraySize: 1 },
            },
        };
        let mut ov = None;
        self.vdev.CreateVideoProcessorOutputView(dst, &self.venum, &ovd, Some(&mut ov))?;
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(view.clone())),
            ..Default::default()
        };
        let r = self.vctx.VideoProcessorBlt(&self.vproc, ov.as_ref().unwrap(), 0, std::slice::from_ref(&stream));
        std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
        r
    }
}

impl Gpu {
    /// Pasa la imagen a NV12 dibujándola. El conversor de Windows (VideoProcessorBlt) hace lo mismo,
    /// pero con un juego que llena la tarjeta se queda esperando y el vídeo se congela.
    unsafe fn convert(&self, dst: &ID3D11Texture2D, slice: u32, src: &ID3D11ShaderResourceView) -> Result<()> {
        let plane = |format| -> Result<Option<ID3D11RenderTargetView>> {
            let d = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: format,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2DARRAY,
                Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2DArray: D3D11_TEX2D_ARRAY_RTV { MipSlice: 0, FirstArraySlice: slice, ArraySize: 1 },
                },
            };
            let mut v = None;
            self.dev.CreateRenderTargetView(dst, Some(&d), Some(&mut v))?;
            Ok(v)
        };
        let (y, uv) = (plane(DXGI_FORMAT_R8_UNORM)?, plane(DXGI_FORMAT_R8G8_UNORM)?);
        let x = &self.ctx;
        x.OMSetBlendState(None, None, u32::MAX);
        x.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        x.VSSetShader(&self.vs, None);
        x.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        x.PSSetShaderResources(0, Some(&[Some(src.clone())]));
        for (target, shader, k) in [(y, &self.ps_y, 1), (uv, &self.ps_uv, 2)] {
            x.OMSetRenderTargets(Some(&[target]), None);
            x.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: (self.out.0 / k) as f32,
                Height: (self.out.1 / k) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            x.PSSetShader(shader, None);
            x.Draw(3, 0);
        }
        // `desk` no puede quedar conectada: la usa también la captura.
        x.PSSetShaderResources(0, Some(&[None]));
        x.OMSetRenderTargets(None, None);
        Ok(())
    }
}

/// Tamaño del vídeo para una pantalla de `w`x`h`: conserva la forma y siempre es par.
fn output_size(w: u32, h: u32, height: u32) -> (u32, u32) {
    if height == 0 || height >= h {
        return (w, h);
    }
    (((w as f64 * height as f64 / h as f64 / 2.0).round() as u32) * 2, height & !1)
}

/// La textura de un fotograma y su posición dentro de ella.
unsafe fn texture(s: &IMFSample) -> Result<(ID3D11Texture2D, u32)> {
    let dx: IMFDXGIBuffer = s.GetBufferByIndex(0)?.cast()?;
    let mut tex: Option<ID3D11Texture2D> = None;
    dx.GetResource(&ID3D11Texture2D::IID, &mut tex as *mut _ as *mut _)?;
    Ok((tex.ok_or_else(|| fail("sin textura"))?, dx.GetSubresourceIndex()?))
}

/// Dónde cabe una pantalla de `a` dentro de otra de `b`, centrada y sin deformar.
fn fit(a: (u32, u32), b: (u32, u32)) -> (f32, f32, f32) {
    let k = (b.0 as f32 / a.0 as f32).min(b.1 as f32 / a.1 as f32);
    (k, (b.0 as f32 - a.0 as f32 * k) / 2.0, (b.1 as f32 - a.1 as f32 * k) / 2.0)
}

/// Encaja la pantalla en el tamaño con el que empezó el vídeo, que ya no se puede cambiar.
struct Scaler {
    size: (u32, u32),
    fit: (f32, f32, f32),
    src: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    rtv: ID3D11RenderTargetView,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
}

impl Scaler {
    unsafe fn new(dev: &ID3D11Device, size: (u32, u32), to: &ID3D11Texture2D) -> Result<Scaler> {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        to.GetDesc(&mut d);
        let fit = fit(size, (d.Width, d.Height));
        (d.Width, d.Height) = size;
        let (mut src, mut srv, mut rtv, mut vs, mut ps, mut sampler) = (None, None, None, None, None, None);
        dev.CreateTexture2D(&d, None, Some(&mut src))?;
        let src: ID3D11Texture2D = src.unwrap();
        dev.CreateShaderResourceView(&src, None, Some(&mut srv))?;
        dev.CreateRenderTargetView(to, None, Some(&mut rtv))?;
        dev.CreateVertexShader(VS, None, Some(&mut vs))?;
        dev.CreatePixelShader(PS_SCALED, None, Some(&mut ps))?;
        dev.CreateSamplerState(&LINEAR, Some(&mut sampler))?;
        Ok(Scaler {
            size, fit, src, srv: srv.unwrap(), rtv: rtv.unwrap(), vs: vs.unwrap(), ps: ps.unwrap(), sampler: sampler.unwrap(),
        })
    }

    unsafe fn draw(&self, x: &ID3D11DeviceContext, frame: &ID3D11Texture2D) {
        x.CopyResource(&self.src, frame);
        x.ClearRenderTargetView(&self.rtv, &[0.0, 0.0, 0.0, 1.0]);
        x.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
        x.RSSetViewports(Some(&[D3D11_VIEWPORT {
            TopLeftX: self.fit.1,
            TopLeftY: self.fit.2,
            Width: self.size.0 as f32 * self.fit.0,
            Height: self.size.1 as f32 * self.fit.0,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]));
        x.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        x.VSSetShader(&self.vs, None);
        x.PSSetShader(&self.ps, None);
        x.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        x.PSSetShaderResources(0, Some(&[Some(self.srv.clone())]));
        x.Draw(3, 0);
        x.PSSetShaderResources(0, Some(&[None]));
        x.OMSetRenderTargets(None, None);
    }
}

/// Espera cada refresco de la pantalla y lo copia, para que siempre haya lista la última imagen.
/// Solo se copia lo que permita `flow`. Tras cada
/// imagen descansa hasta que se use (la grabación lo despierta) o pasen `rest` ms: Windows va
/// juntando los cambios y al volver entrega el último, así no se copia lo que no se va a grabar.
unsafe fn capture_loop(gpu: &Mutex<Shared<Gpu>>, cap: Capture, flow: &Flow, rest: u64, stop: &AtomicBool) {
    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    let (w, h) = {
        let g = gpu.lock().unwrap();
        (g.0.w, g.0.h)
    };
    // Windows solo admite una captura por programa: `dup` tiene que ser la única referencia, o al
    // soltarla para pedir otra se negaría siempre.
    let Capture { dev, ctx, output, dup, desk, lock } = cap;
    let mut dup = Some(dup);
    // Copia privada: permite devolver el fotograma a Windows sin esperar a nadie. Retenerlo unos
    // milisegundos basta para perder el refresco siguiente.
    let mut private = None;
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    desk.GetDesc(&mut desc);
    desc.MiscFlags = 0;
    if dev.CreateTexture2D(&desc, None, Some(&mut private)).is_err() {
        return;
    }
    let private = private.unwrap();
    // Solo si la pantalla ya no mide lo que al empezar.
    let mut scaler: Option<Scaler> = None;
    let mut known = false;
    // Devuelve si ya quedó en `desk`; si no, falta publicarla.
    let copy = |res: Option<IDXGIResource>, scaler: &Option<Scaler>| -> Result<bool> {
        let t: ID3D11Texture2D = res.ok_or_else(|| fail("sin imagen"))?.cast()?;
        if let Some(s) = scaler {
            s.draw(&ctx, &t);
            ctx.Flush();
            return Ok(false);
        }
        let b = D3D11_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
        // Lo normal es que `desk` esté libre: acaba de usarse. Si no, no se espera por ella.
        // Se mira el código tal cual: «ocupada» no es un error para Windows.
        let free = (Interface::vtable(&lock).AcquireSync)(Interface::as_raw(&lock), 0, 0) == S_OK;
        ctx.CopySubresourceRegion(if free { &desk } else { &private }, 0, 0, 0, 0, &t, 0, Some(&b));
        ctx.Flush();
        if free {
            lock.ReleaseSync(0)?;
        }
        Ok(free)
    };
    let publish = || -> Result<()> {
        lock.AcquireSync(0, 1000)?;
        ctx.CopyResource(&desk, &private);
        lock.ReleaseSync(0)
    };
    // Windows solo avisa de los cambios: si se dejó pasar alguno, hay que pedirle todo de nuevo.
    let mut missed = false;
    while !stop.load(Ordering::Relaxed) {
        if missed && flow.all.load(Ordering::SeqCst) {
            missed = false;
            drop(dup.take());
            dup = output.DuplicateOutput(&dev).ok();
            known = false;
        }
        let Some(d) = &dup else {
            // Tras un UAC o un cambio de modo hay que volver a pedir la captura.
            std::thread::sleep(std::time::Duration::from_millis(50));
            dup = output.DuplicateOutput(&dev).ok();
            known = false;
            continue;
        };
        if !known {
            let m = d.GetDesc().ModeDesc;
            let same = (m.Width & !1, m.Height & !1) == (w, h);
            scaler = if same { None } else { Scaler::new(&dev, (m.Width, m.Height), &private).ok() };
            if !same && scaler.is_none() {
                dup = None;
                continue;
            }
            gpu.lock().unwrap().0.fit = scaler.as_ref().map_or((1.0, 0.0, 0.0), |s| s.fit);
            known = true;
        }
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res = None;
        // Sin nada que copiar se mira más a menudo si ha cambiado la escena, para que sea al momento.
        let wait = if flow.copies() { 100 } else { 15 };
        match d.AcquireNextFrame(wait, &mut info, &mut res) {
            Ok(()) => {
                let fresh = info.LastPresentTime != 0 && flow.copies();
                missed |= info.LastPresentTime != 0 && !fresh;
                let copied = if fresh { copy(res, &scaler) } else { Ok(true) };
                let mut ok = copied.is_ok();
                let mut shape = None;
                if info.PointerShapeBufferSize > 0 {
                    let mut data = vec![0u8; info.PointerShapeBufferSize as usize];
                    let (mut need, mut si) = (0, DXGI_OUTDUPL_POINTER_SHAPE_INFO::default());
                    if d.GetFramePointerShape(data.len() as u32, data.as_mut_ptr() as _, &mut need, &mut si).is_ok() {
                        shape = Some((data, si));
                    }
                }
                ok &= d.ReleaseFrame().is_ok();
                ok &= copied.unwrap_or(true) || publish().is_ok();
                ok &= gpu.lock().unwrap().0.apply(&info, shape, fresh).is_ok();
                if !ok {
                    dup = None;
                }
                std::thread::park_timeout(std::time::Duration::from_millis(rest));
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
            Err(_) => dup = None,
        }
    }
}

/// Muestra la última imagen en la ventana `view`, a unos 30 fps y solo cuando se puede ver.
unsafe fn preview_loop(gpu: &Mutex<Shared<Gpu>>, view: isize, live: &Live, stop: &AtomicBool) -> Result<()> {
    let view = HWND(view as _);
    let dev = gpu.lock().unwrap().0.dev.clone();
    let factory: IDXGIFactory2 = dev.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
    let mut swap: Option<IDXGISwapChain1> = None;
    let mut size = (0u32, 0u32);
    let mut last = (0u64, 0i32, 0i32, false);
    while !stop.load(Ordering::Relaxed) && !live.stop.load(Ordering::Relaxed) {
        // Hasta la primera imagen se mira más a menudo, para que salga cuanto antes.
        std::thread::sleep(std::time::Duration::from_millis(if swap.is_some() { 33 } else { 5 }));
        // Grabando un juego, él tapa la pantalla: no hay nada que enseñar.
        let look = live.look.load(Ordering::Relaxed);
        if look == 0 || (look == 2 && !live.seen.load(Ordering::Relaxed)) {
            // Nada que enseñar: la ventana vuelve a poner su texto.
            if live.presented.swap(false, Ordering::Relaxed) {
                let _ = InvalidateRect(view, None, false);
            }
            last.0 = u64::MAX;
            continue;
        }
        if !live.show.load(Ordering::Relaxed) || (look == 2 && live.active.load(Ordering::Relaxed)) {
            continue;
        }
        let mut r = RECT::default();
        GetClientRect(view, &mut r)?;
        let now = (r.right as u32, r.bottom as u32);
        if now.0 < 8 || now.1 < 8 {
            continue;
        }
        let state = {
            let g = gpu.lock().unwrap();
            (g.0.seq, g.0.cursor.x, g.0.cursor.y, g.0.cursor.visible)
        };
        let dirty = live.dirty.swap(false, Ordering::Relaxed);
        if state.0 == 0 || (state == last && now == size && !dirty) {
            continue;
        }
        let sc = match &swap {
            Some(s) => {
                if now != size {
                    s.ResizeBuffers(0, now.0, now.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
                }
                s
            }
            None => {
                let d = DXGI_SWAP_CHAIN_DESC1 {
                    Width: now.0,
                    Height: now.1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 1,
                    SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
                    ..Default::default()
                };
                let s = factory.CreateSwapChainForHwnd(&dev, view, &d, None, None)?;
                let _ = factory.MakeWindowAssociation(view, DXGI_MWA_NO_WINDOW_CHANGES | DXGI_MWA_NO_ALT_ENTER);
                swap.insert(s)
            }
        };
        (size, last) = (now, state);
        let back: ID3D11Texture2D = sc.GetBuffer(0)?;
        let mut rtv = None;
        dev.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
        let g = gpu.lock().unwrap();
        g.0.draw_preview(rtv.as_ref().unwrap(), now.0, now.1)?;
        #[cfg(debug_assertions)]
        if let Some(p) = std::env::var_os("OXIDO_VISTA") {
            dump(&g.0, &back, now, p.as_ref())?;
        }
        drop(g);
        sc.Present(0, DXGI_PRESENT(0)).ok()?;
        live.presented.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// Solo para pruebas: guarda lo dibujado como BGRA sin cabecera.
#[cfg(debug_assertions)]
unsafe fn dump(g: &Gpu, t: &ID3D11Texture2D, size: (u32, u32), file: &Path) -> Result<()> {
    let mut d = D3D11_TEXTURE2D_DESC::default();
    t.GetDesc(&mut d);
    (d.Usage, d.BindFlags, d.CPUAccessFlags, d.MiscFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32, 0);
    let mut s = None;
    g.dev.CreateTexture2D(&d, None, Some(&mut s))?;
    let s = s.unwrap();
    g.ctx.CopyResource(&s, t);
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    g.ctx.Map(&s, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
    let mut out = Vec::new();
    for y in 0..size.1 as usize {
        out.extend(std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), size.0 as usize * 4));
    }
    g.ctx.Unmap(&s, 0);
    let _ = std::fs::write(file, out);
    Ok(())
}

/// Vista previa de toda la pantalla sin grabar, hasta que `live.stop` sea verdadero o algo falle.
pub fn preview(view: isize, live: &Live) -> Result<()> {
    unsafe {
        let (gpu, cap) = Gpu::new(60, 0)?;
        let gpu = Mutex::new(Shared(gpu));
        let cap = Shared(cap);
        let flow = Flow { all: AtomicBool::new(true), ..Default::default() };
        live.look.store(1, Ordering::Relaxed);
        // Si falla una de las dos partes, termina también la otra.
        let done = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                let cap = cap;
                capture_loop(&gpu, cap.0, &flow, 15, &done);
                done.store(true, Ordering::Relaxed);
            });
            let r = preview_loop(&gpu, view, live, &done);
            done.store(true, Ordering::Relaxed);
            r
        })
    }
}

unsafe fn video_type(sub: &windows::core::GUID, w: u32, h: u32, fps: u32) -> Result<IMFMediaType> {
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

unsafe fn audio_type(sub: &windows::core::GUID, bytes_per_sec: u32) -> Result<IMFMediaType> {
    let t = MFCreateMediaType()?;
    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
    t.SetGUID(&MF_MT_SUBTYPE, sub)?;
    t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
    t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
    t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
    t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_sec)?;
    Ok(t)
}

/// Graba hasta que `live.stop` sea verdadero. Bloquea; se llama desde su propio hilo.
/// `view` es la ventana de la vista previa.
pub fn record(path: &Path, opt: &Options, live: Arc<Live>, view: Option<isize>) -> Result<Stats> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        // Que Windows no se duerma ni apague la pantalla a media grabación.
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        gpu_first(true);
        let r = record_inner(path, opt, live, view);
        gpu_first(false);
        efficient(false);
        SetThreadExecutionState(ES_CONTINUOUS);
        let _ = MFShutdown();
        r
    }
}

unsafe fn record_inner(path: &Path, opt: &Options, live: Arc<Live>, view: Option<isize>) -> Result<Stats> {
    let fps = opt.fps;
    let (gpu, dup) = Gpu::new(fps, opt.height)?;
    let (w, h) = gpu.out;

    let (mut token, mut mgr) = (0u32, None);
    MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
    let mgr: IMFDXGIDeviceManager = mgr.unwrap();
    mgr.ResetDevice(&gpu.dev, token)?;

    let mut attrs = None;
    MFCreateAttributes(&mut attrs, 4)?;
    let attrs: IMFAttributes = attrs.unwrap();
    attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
    attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
    attrs.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &mgr)?;
    attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_FMPEG4)?;
    // Por fragmentos: lo ya escrito se puede ver aunque el programa o el PC se apaguen.
    // Se comparte la escritura para poder pedir a Windows que lo pase al disco.
    let file = MFCreateFile(
        MF_ACCESSMODE_READWRITE,
        MF_OPENMODE_DELETE_IF_EXIST,
        MF_FILEFLAGS_ALLOW_WRITE_SHARING,
        &HSTRING::from(path.as_os_str()),
    )?;
    let writer = MFCreateSinkWriterFromURL(None, &file, &attrs)?;

    let out = video_type(&MFVideoFormat_H264, w, h, fps)?;
    out.SetUINT32(&MF_MT_AVG_BITRATE, opt.bitrate)?;
    out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
    out.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, fps * 2)?;
    let vstream = writer.AddStream(&out)?;
    let input = video_type(&MFVideoFormat_NV12, w, h, fps)?;
    // A caudal fijo una imagen quieta ocupa como un tiroteo. Con calidad constante cada momento gasta
    // lo que necesita: pesa bastante menos y los peores momentos se ven igual.
    let mut conf = None;
    MFCreateAttributes(&mut conf, 2)?;
    let conf: IMFAttributes = conf.unwrap();
    if opt.quality > 0 {
        conf.SetUINT32(&CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_Quality.0 as u32)?;
        conf.SetUINT32(&CODECAPI_AVEncCommonQuality, opt.quality)?;
    }
    if writer.SetInputMediaType(vstream, &input, &conf).is_err() {
        writer.SetInputMediaType(vstream, &input, None)?;
    }

    let astream = writer.AddStream(&audio_type(&MFAudioFormat_AAC, 24_000)?)?;
    let pcm = audio_type(&MFAudioFormat_PCM, 192_000)?;
    pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
    writer.SetInputMediaType(astream, &pcm, None)?;

    let mut alloc: Option<IMFVideoSampleAllocatorEx> = None;
    MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut alloc as *mut _ as *mut _)?;
    let alloc = alloc.unwrap();
    alloc.SetDirectXManager(&mgr)?;
    let mut sa = None;
    MFCreateAttributes(&mut sa, 2)?;
    let sa: IMFAttributes = sa.unwrap();
    sa.SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_RENDER_TARGET.0 as u32)?;
    // Con un juego elegido, los fotogramas esperan una décima antes de guardarse: si en ese tiempo
    // deja de estar delante se pintan de negro, y así no se cuela el escritorio.
    let hold = fps as usize / 10;
    // Uno más: el último grabado se conserva por si hay un fundido.
    alloc.InitializeSampleAllocatorEx(4, 17 + hold as u32, &sa, &input)?;

    writer.BeginWriting()?;
    let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
        .or_else(|_| CreateWaitableTimerExW(None, None, 0, TIMER_ALL_ACCESS.0))?;
    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    let gpu = Arc::new(Mutex::new(Shared(gpu)));
    let done = Arc::new(AtomicBool::new(false));
    let flow = Arc::new(Flow::default());
    let mut turn = live.turn.load(Ordering::SeqCst);
    let mut look = live.target.lock().unwrap().look.clone();
    // Número del juego que se graba; 0 si la escena no es de un juego.
    let mut game = if let Look::Game(e) = &look { flow.gate.set(e) } else { 0 };
    flow.game.store(game, Ordering::SeqCst);
    flow.all.store(look == Look::Screen, Ordering::SeqCst);
    live.look.store(look.code(), Ordering::Relaxed);
    let watcher = {
        let (f, l, d) = (flow.clone(), live.clone(), done.clone());
        std::thread::spawn(move || f.gate.watch(&l.reason, &d))
    };
    let capture = {
        let (g, f, st, d) = (gpu.clone(), flow.clone(), done.clone(), Shared(dup));
        std::thread::spawn(move || {
            let d = d;
            capture_loop(&g, d.0, &f, 20, &st)
        })
    };

    let saver = {
        let (p, d, l, reserve) = (path.to_path_buf(), done.clone(), live.clone(), opt.reserve);
        std::thread::spawn(move || {
            let mut full = false;
            let mut last = std::time::Instant::now();
            while !d.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(100));
                // Sin esto, un corte de luz podría llevarse medio minuto que Windows aún no escribió.
                if last.elapsed().as_secs() >= 5 {
                    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&p) {
                        let _ = f.sync_data();
                    }
                    // Mejor un vídeo más corto que uno roto.
                    if p.parent().and_then(free_space).is_some_and(|b| b < reserve) {
                        full = true;
                        l.stop.store(true, Ordering::Relaxed);
                    }
                    last = std::time::Instant::now();
                }
            }
            full
        })
    };
    let viewer = view.map(|v| {
        let (g, l, d) = (gpu.clone(), live.clone(), done.clone());
        // Si falla, solo se pierde la vista previa.
        std::thread::spawn(move || preview_loop(&g, v, &l, &d))
    });

    let line = Arc::new(Timeline::default());
    let audio_stop = Arc::new(AtomicBool::new(false));
    let audio = {
        let sh = Shared(writer.clone());
        let (st, l, ln) = (audio_stop.clone(), live.clone(), line.clone());
        std::thread::spawn(move || {
            let sh = sh;
            crate::audio::run(&sh.0, astream, &l.audio, &ln, &st)
        })
    };

    // Tras arrancar: en estos núcleos preparar la tarjeta tarda más.
    efficient(!live.all_cores.load(Ordering::Relaxed));
    let mut stats = Stats::default();
    let at = |n: u64| (n as i64) * 10_000_000 / fps as i64;
    // Fotogramas listos pero aún sin guardar; `None` si se perdió.
    let mut held: VecDeque<(u64, Option<IMFSample>)> = VecDeque::new();
    let mut n = 0u64;
    let mut seen = 0u64;
    let mut active = false;
    // El juego no está delante: se graba en negro, con el audio de siempre.
    let mut blind = false;
    let mut since: Option<(i64, u64)> = None;
    // Reloj y fotograma con los que empezó el tramo actual.
    let mut origin = (0i64, 0u64);
    // Lo que llevaba suspendido el PC al empezar ese tramo.
    let mut nap = 0u64;
    let mut next: Option<Next> = None;
    // Último fotograma guardado, y principio y duración del fundido en marcha.
    let mut last: Option<IMFSample> = None;
    let mut fade: Option<(u64, u64)> = None;
    let mut run = || -> Result<()> {
        let write = |s: Option<IMFSample>, stats: &mut Stats, last: &mut Option<IMFSample>| -> Result<()> {
            match s {
                Some(s) => {
                    writer.WriteSample(vstream, &s)?;
                    stats.frames += 1;
                    *last = Some(s);
                }
                None => stats.dropped += 1,
            }
            Ok(())
        };
        // Tapa los que esperaban: alguno puede llevar ya el escritorio.
        let blacken = |held: &VecDeque<(u64, Option<IMFSample>)>| -> Result<()> {
            for s in held.iter().filter_map(|h| h.1.as_ref()) {
                let (tex, slice) = texture(s)?;
                gpu.lock().unwrap().0.render(&tex, slice, true, 0.0)?;
            }
            Ok(())
        };
        while !live.stop.load(Ordering::Relaxed) {
            let asked = live.turn.load(Ordering::SeqCst);
            if asked != turn {
                turn = asked;
                let to = live.target.lock().unwrap().clone();
                next = (to.look != look).then(|| Next { to, game: 0, asked: now_100ns(), seq: 0, open: None });
                let mut all = look == Look::Screen;
                if let Some(x) = &mut next {
                    x.seq = gpu.lock().unwrap().0.seq;
                    all |= x.to.look == Look::Screen;
                    // De un juego a otro no hay nada que esperar: el primero ya no estará delante.
                    if let (Look::Game(e), 0) = (&x.to.look, game) {
                        x.game = flow.gate.set(e);
                    }
                }
                flow.game.store(next.as_ref().map_or(game, |x| x.game.max(game)), Ordering::SeqCst);
                flow.all.store(all, Ordering::SeqCst);
            }
            // Mientras la escena nueva no tiene imagen sigue la anterior.
            let mut go = None;
            if let Some(x) = &mut next {
                let (now, seq) = (now_100ns(), gpu.lock().unwrap().0.seq);
                go = match x.to.look {
                    Look::Black => Some(true),
                    Look::Screen => (seq > x.seq || now - x.asked > 3_000_000).then_some(true),
                    Look::Game(_) if x.game == 0 => Some(false),
                    Look::Game(_) if flow.gate.is_open(x.game) => {
                        let (t, q) = *x.open.get_or_insert((now, seq));
                        ((now - t >= 4_000_000 && seq >= q + 2) || now - t >= 20_000_000).then_some(true)
                    }
                    // El juego no está delante: se espera por él en negro.
                    Look::Game(_) => {
                        x.open = None;
                        (now - x.asked > 6_000_000).then_some(false)
                    }
                };
            }
            if let Some(ready) = go {
                let x = next.take().unwrap();
                // Lo pendiente de un juego solo se guarda tal cual si sigue delante.
                if active {
                    if game != 0 && !blind && !flow.gate.confirm(game) {
                        blacken(&held)?;
                    }
                    for (_, s) in held.drain(..) {
                        write(s, &mut stats, &mut last)?;
                    }
                }
                since = None;
                fade = None;
                if x.to.fade_ms > 0 {
                    // Si la tarjeta no supiera hacerlo, el cambio es directo.
                    if last.as_ref().is_some_and(|s| gpu.lock().unwrap().0.keep(s).is_ok()) {
                        fade = Some((n, (x.to.fade_ms as u64 * fps as u64 / 1000).max(1)));
                    }
                }
                look = x.to.look;
                game = match &look {
                    Look::Game(e) if x.game == 0 => flow.gate.set(e),
                    Look::Game(_) => x.game,
                    _ => {
                        flow.gate.set("");
                        0
                    }
                };
                flow.game.store(game, Ordering::SeqCst);
                flow.all.store(look == Look::Screen, Ordering::SeqCst);
                blind = game != 0 && !ready;
                live.seen.store(active && !blind, Ordering::Relaxed);
                live.look.store(look.code(), Ordering::Relaxed);
            }
            // Si el PC estuvo suspendido, ese hueco no se rellena. Ir con retraso no basta para saberlo:
            // también pasa con la tarjeta gráfica al límite.
            let asleep = active && now_100ns() - origin.0 - at(n) + at(origin.1) > 10_000_000 && slept() > nap + 500;
            let open = game == 0 || flow.gate.is_open(game);
            if asleep || live.paused.load(Ordering::Relaxed) {
                if active {
                    n = held.front().map_or(n, |f| f.0);
                    held.clear();
                    line.close(at(n));
                    active = false;
                    live.active.store(false, Ordering::Relaxed);
                    live.ms.store(at(n) as u64 / 10_000, Ordering::Relaxed);
                }
                since = None;
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            }
            if !open {
                since = None;
                if active && !blind {
                    blacken(&held)?;
                    live.seen.store(false, Ordering::Relaxed);
                }
                blind = true;
            } else if !active || blind {
                // Al volver al juego se espera a que haya imágenes suyas: la primera aún puede ser
                // del escritorio.
                let (now, seq) = (now_100ns(), gpu.lock().unwrap().0.seq);
                let (t, q) = *since.get_or_insert((now, seq));
                let ready = match look {
                    Look::Game(_) => now - t >= 4_000_000 && seq >= q + 2,
                    Look::Screen => seq > 0,
                    Look::Black => true,
                };
                if ready || now - t >= 20_000_000 {
                    blind = false;
                    since = None;
                    live.seen.store(true, Ordering::Relaxed);
                } else if !active {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                    continue;
                }
            }
            if !active {
                origin = (now_100ns(), n);
                nap = slept();
                line.open(origin.0, at(n));
                active = true;
                stats.resumes += (n > 0) as u32;
                live.active.store(true, Ordering::Relaxed);
            }
            let wait = origin.0 + at(n) - at(origin.1) - now_100ns();
            if wait > 0 {
                let due = -wait;
                SetWaitableTimer(timer, &due, 0, None, None, false)?;
                WaitForSingleObject(timer, 100);
            }
            let sample = match alloc.AllocateSample() {
                Ok(sample) => {
                    let buf = sample.GetBufferByIndex(0)?;
                    let (tex, slice) = texture(&sample)?;
                    let rest = fade.map_or(0.0, |(a, len)| 1.0 - (n.saturating_sub(a) + 1) as f32 / (len + 1) as f32);
                    let r0 = now_100ns();
                    {
                        let g = gpu.lock().unwrap();
                        g.0.render(&tex, slice, blind || look == Look::Black, rest)?;
                        if g.0.seq != seen {
                            seen = g.0.seq;
                            stats.fresh += 1;
                        }
                    }
                    capture.thread().unpark();
                    let ms = (now_100ns() - r0) as f64 / 10_000.0;
                    stats.render_max = stats.render_max.max(ms);
                    stats.render_avg += (ms - stats.render_avg) / (stats.frames + 1) as f64;
                    buf.SetCurrentLength(w * h * 3 / 2)?;
                    sample.SetSampleTime(at(n))?;
                    sample.SetSampleDuration(at(n + 1) - at(n))?;
                    Some(sample)
                }
                Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => None,
                Err(e) => return Err(e),
            };
            held.push_back((n, sample));
            n += 1;
            line.reach(at(n));
            while held.len() > if game != 0 { hold } else { 0 } {
                let (_, s) = held.pop_front().unwrap();
                write(s, &mut stats, &mut last)?;
            }
            live.ms.store(at(n) as u64 / 10_000, Ordering::Relaxed);
            live.frames.store(stats.frames, Ordering::Relaxed);
            live.dropped.store(stats.dropped, Ordering::Relaxed);
        }
        if active {
            if game != 0 && !blind && !flow.gate.is_open(game) {
                blacken(&held)?;
            }
            for (_, s) in held.drain(..) {
                write(s, &mut stats, &mut last)?;
            }
            line.close(at(n));
        }
        Ok(())
    };
    let result = run();

    live.active.store(false, Ordering::Relaxed);
    done.store(true, Ordering::Relaxed);
    let _ = capture.join();
    if let Some(h) = viewer {
        let _ = h.join();
    }
    let full = saver.join().unwrap_or(false);
    let _ = watcher.join();
    // Si falló el vídeo, el audio no debe seguir más allá.
    line.close(at(n));
    audio_stop.store(true, Ordering::Relaxed);
    match audio.join() {
        Ok(Ok(notes)) => stats.notes = notes,
        Ok(Err(e)) => stats.notes.push(format!("Audio: {}", e.message())),
        Err(_) => stats.notes.push("Falló el hilo de audio".into()),
    }
    if full {
        stats.notes.push("Se paró sola: el disco está casi lleno".into());
    }
    let _ = CloseHandle(timer);
    // Se cierra el MP4 aunque algo fallara, para salvar lo grabado.
    let fin = writer.Finalize();
    drop(writer);
    let _ = file.Close();
    drop(file);
    if stats.frames > 0 {
        if let Err(e) = crate::mp4::finish(path) {
            stats.notes.push(format!("No se pudo convertir a MP4 normal ({e}), pero el vídeo se puede ver"));
        }
    }
    result?;
    if stats.frames > 0 {
        fin?;
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::output_size;

    #[test]
    fn tamano_del_video() {
        assert_eq!(output_size(1920, 1080, 0), (1920, 1080));
        assert_eq!(output_size(1920, 1080, 1080), (1920, 1080));
        assert_eq!(output_size(1920, 1080, 900), (1600, 900));
        assert_eq!(output_size(1920, 1080, 720), (1280, 720));
        assert_eq!(output_size(1920, 1080, 480), (854, 480));
        assert_eq!(output_size(1366, 768, 1080), (1366, 768));
        assert_eq!(output_size(2560, 1440, 1080), (1920, 1080));
    }

    #[test]
    fn cambio_de_resolucion() {
        assert_eq!(super::fit((1280, 960), (1920, 1080)), (1.125, 240.0, 0.0));
        assert_eq!(super::fit((1920, 1080), (1280, 720)), (2.0 / 3.0, 0.0, 0.0));
    }
}
