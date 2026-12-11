#[path = "src/icon.rs"]
mod icon;

use std::{env, fs, path::PathBuf};

fn u16le(out: &mut Vec<u8>, value: u16) {
    out.extend(value.to_le_bytes());
}
fn u32le(out: &mut Vec<u8>, value: u32) {
    out.extend(value.to_le_bytes());
}

fn dib(size: u32) -> Vec<u8> {
    let pixels = icon::rgba(size);
    let mask_stride = size.div_ceil(32) * 4;
    let mut data = Vec::new();
    u32le(&mut data, 40);
    u32le(&mut data, size);
    u32le(&mut data, size * 2); // ICO height includes the AND transparency mask.
    u16le(&mut data, 1);
    u16le(&mut data, 32);
    u32le(&mut data, 0); // BI_RGB, uncompressed BGRA.
    u32le(&mut data, size * size * 4 + mask_stride * size);
    for _ in 0..4 {
        u32le(&mut data, 0);
    }
    for y in (0..size).rev() {
        for x in 0..size {
            let p = ((y * size + x) * 4) as usize;
            data.extend([pixels[p + 2], pixels[p + 1], pixels[p], pixels[p + 3]]);
        }
    }
    for y in (0..size).rev() {
        let mut row = vec![0u8; mask_stride as usize];
        for x in 0..size {
            if pixels[((y * size + x) * 4 + 3) as usize] == 0 {
                row[(x / 8) as usize] |= 0x80 >> (x % 8);
            }
        }
        data.extend(row);
    }
    data
}

fn ico() -> Vec<u8> {
    let sizes = [16, 32, 48, 64, 128, 256];
    let images: Vec<_> = sizes.iter().map(|&size| dib(size)).collect();
    let mut data = Vec::new();
    u16le(&mut data, 0);
    u16le(&mut data, 1);
    u16le(&mut data, sizes.len() as u16);
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&size, image) in sizes.iter().zip(&images) {
        data.extend([size as u8, size as u8, 0, 0]); // 0 encodes 256 pixels.
        u16le(&mut data, 1);
        u16le(&mut data, 32);
        u32le(&mut data, image.len() as u32);
        u32le(&mut data, offset);
        offset += image.len() as u32;
    }
    for image in images {
        data.extend(image);
    }
    data
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let path = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR")).join("atomic-agent.ico");
    fs::write(&path, ico()).expect("Write generated Atomic Agent icon");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon(path.to_str().expect("UTF-8 build output path"))
        .set("ProductName", "Atomic Agent")
        .set("FileDescription", "Atomic Agent desktop AI")
        .set("CompanyName", "MintCandy")
        .set("InternalName", "AtomicAgent")
        .set("OriginalFilename", "Atomic Agent.exe");
    // Cross-compiling from Linux: use the target-prefixed MinGW resource tools.
    // Native MSVC builds retain winresource's Windows SDK discovery.
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
        && env::var("HOST").is_ok_and(|host| !host.contains("windows"))
    {
        resource
            .set_toolkit_path("/usr/bin")
            .set_windres_path("x86_64-w64-mingw32-windres")
            .set_ar_path("x86_64-w64-mingw32-ar");
    }
    resource
        .compile()
        .expect("Embed Atomic Agent icon and version resource");
}
