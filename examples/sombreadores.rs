//! Compila src\gpu\dibujo.hlsl. Se ejecuta desde la carpeta del proyecto solo cuando cambia.

use windows::core::{s, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};

fn main() {
    let code = std::fs::read("src/gpu/dibujo.hlsl").unwrap();
    for (name, entry, target) in [("vs", s!("vs"), s!("vs_4_0")), ("ps", s!("ps"), s!("ps_4_0")), ("ps_scaled", s!("ps_scaled"), s!("ps_4_0")),
        ("ps_y", s!("ps_y"), s!("ps_4_0")), ("ps_uv", s!("ps_uv"), s!("ps_4_0"))] {
        let mut blob = None;
        unsafe {
            D3DCompile(code.as_ptr() as _, code.len(), PCSTR::null(), None, None, entry, target, D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &mut blob, None).unwrap();
            let b = blob.unwrap();
            let bytes = std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize());
            std::fs::write(format!("src/gpu/{name}.bin"), bytes).unwrap();
            println!("{name}: {} bytes", bytes.len());
        }
    }
}
