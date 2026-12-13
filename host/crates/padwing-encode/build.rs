// Links the minimal static FFmpeg built by third_party/build-ffmpeg.sh and
// generates bindings from its headers (so struct layouts always match).
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=PADWING_FFMPEG_PREFIX");
    println!("cargo:rerun-if-changed=wrapper.h");
    let prefix = PathBuf::from(
        std::env::var("PADWING_FFMPEG_PREFIX")
            .expect("PADWING_FFMPEG_PREFIX não definido (rode host/third_party/build-ffmpeg.sh)"),
    );
    let inc = prefix.join("include");
    let lib = prefix.join("lib");
    assert!(
        lib.join("libavcodec.a").exists(),
        "FFmpeg estático não encontrado em {} — rode host/third_party/build-ffmpeg.sh",
        lib.display()
    );
    println!("cargo:rerun-if-changed={}", lib.join("libavcodec.a").display());
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=avcodec");
    println!("cargo:rustc-link-lib=static=avutil");
    println!("cargo:rustc-link-lib=dylib=m");
    println!("cargo:rustc-link-lib=dylib=dl");
    println!("cargo:rustc-link-lib=dylib=pthread");

    let bindings = bindgen::Builder::default()
        .header("wrapper.h")
        .clang_arg(format!("-I{}", inc.display()))
        .allowlist_function("av(codec|_frame|_packet|_opt|_buffer|_log|_strerror|util)_.*")
        .allowlist_function("av_strerror")
        .allowlist_type("AV(CodecContext|Frame|Packet|PixelFormat|PictureType|Codec|Rational)")
        .allowlist_var("AV_.*")
        .allowlist_var("AVERROR_.*")
        .derive_default(true)
        .layout_tests(false)
        .generate()
        .expect("bindgen ffmpeg");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("ffi.rs");
    bindings.write_to_file(out).unwrap();
}
