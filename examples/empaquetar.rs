//! Le pone al .exe su icono, su versión y su manifiesto:  empaquetar <oxido.exe> <icono.ico>
use windows::core::{Result, HSTRING, PCWSTR};
use windows::Win32::System::LibraryLoader::*;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo>
<compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application></compatibility>
</assembly>"#;

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// Bloque de la información de versión: largo, largo del valor, tipo, nombre, valor e hijos.
fn block(name: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0u8; 4];
    b.extend((text as u16).to_le_bytes());
    b.extend(wide(name));
    let pad = |b: &mut Vec<u8>| b.resize(b.len().next_multiple_of(4), 0);
    pad(&mut b);
    b.extend(value);
    for c in children {
        pad(&mut b);
        b.extend(c);
    }
    let n = b.len() as u16;
    b[..2].copy_from_slice(&n.to_le_bytes());
    b[2..4].copy_from_slice(&(if text { value.len() / 2 } else { value.len() } as u16).to_le_bytes());
    b
}

fn version() -> Vec<u8> {
    let v = env!("CARGO_PKG_VERSION");
    let n: Vec<u32> = v.split('.').map(|x| x.parse().unwrap()).collect();
    let (hi, lo) = (n[0] << 16 | n[1], n[2] << 16);
    let fixed: Vec<u8> = [0xFEEF04BD, 0x10000, hi, lo, hi, lo, 0x3F, 0, 0x40004, 1, 0, 0, 0].iter().flat_map(|x: &u32| x.to_le_bytes()).collect();
    let s = |k: &str, x: &str| block(k, true, &wide(x), &[]);
    let table = block("0c0a04b0", true, &[], &[
        s("FileDescription", "Oxido"), s("ProductName", "Oxido"), s("InternalName", "Oxido"),
        s("OriginalFilename", "Oxido.exe"), s("FileVersion", v), s("ProductVersion", v),
    ]);
    let strings = block("StringFileInfo", true, &[], &[table]);
    let vars = block("VarFileInfo", true, &[], &[block("Translation", false, &[0x0A, 0x0C, 0xB0, 0x04], &[])]);
    block("VS_VERSION_INFO", false, &fixed, &[strings, vars])
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let ico = std::fs::read(&a[2]).unwrap();
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    unsafe {
        let id = |n: usize| PCWSTR(n as _);
        let h = BeginUpdateResourceW(&HSTRING::from(&a[1]), false)?;
        let put = |kind: usize, name: usize, d: &[u8]| UpdateResourceW(h, id(kind), id(name), 0x0C0A, Some(d.as_ptr() as _), d.len() as u32);
        let mut group = ico[..6].to_vec();
        for i in 0..count {
            let e = &ico[6 + i * 16..][..16];
            let at = |o: usize| u32::from_le_bytes(e[o..o + 4].try_into().unwrap()) as usize;
            put(3, i + 1, &ico[at(12)..][..at(8)])?;
            group.extend(&e[..12]);
            group.extend((i as u16 + 1).to_le_bytes());
        }
        put(14, 1, &group)?;
        put(16, 1, &version())?;
        put(24, 1, MANIFEST.as_bytes())?;
        EndUpdateResourceW(h, false)?;
    }
    println!("listo");
    Ok(())
}
