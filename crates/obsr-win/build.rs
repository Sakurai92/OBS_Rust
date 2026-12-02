//! Embeds ffmpeg.exe into the program when OBSR_EMBED_FFMPEG points to it
//! (release builds in CI). It is stored zstd-compressed and extracted once
//! at run time, so obs-rust.exe works without a separate ffmpeg.exe.

use std::io::Write;
use std::path::PathBuf;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(embedded_ffmpeg)");
    println!("cargo:rerun-if-env-changed=OBSR_EMBED_FFMPEG");
    let Ok(src) = std::env::var("OBSR_EMBED_FFMPEG") else {
        return;
    };
    if src.is_empty() {
        return;
    }
    println!("cargo:rerun-if-changed={src}");
    let data = std::fs::read(&src).unwrap_or_else(|e| panic!("OBSR_EMBED_FFMPEG={src}: {e}"));
    // FNV-1a: names the extracted copy, so a new build never reuses an old one
    let mut h: u64 = 0xcbf29ce484222325;
    for b in &data {
        h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("ffmpeg.exe.zst");
    let mut enc = zstd::Encoder::new(std::fs::File::create(&out).unwrap(), 19).unwrap();
    let _ = enc.multithread(4);
    enc.write_all(&data).unwrap();
    enc.finish().unwrap();
    println!("cargo:rustc-cfg=embedded_ffmpeg");
    println!("cargo:rustc-env=OBSR_FFMPEG_HASH={h:016x}");
    println!("cargo:rustc-env=OBSR_FFMPEG_LEN={}", data.len());
}
