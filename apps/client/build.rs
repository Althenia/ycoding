use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let sources = ["src/voice_device/macos.m", "src/voice_device/speech.m"];
    let speech = "src/voice_device/speech.swift";
    for source in sources.iter().chain([&speech]) {
        println!("cargo:rerun-if-changed={source}");
    }
    println!("cargo:rerun-if-env-changed=SDKROOT");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("unsupported macOS architecture {other:?}"),
    };
    let deployment = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".into());
    let objects: Vec<PathBuf> = sources
        .iter()
        .map(|source| {
            let obj = out.join(
                PathBuf::from(source)
                    .with_extension("o")
                    .file_name()
                    .expect("source file name"),
            );
            let mut compiler = Command::new("xcrun");
            compiler.args([
                "--sdk",
                "macosx",
                "clang",
                "-arch",
                arch,
                "-fobjc-arc",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-O2",
                "-c",
                source,
                "-o",
            ]);
            compiler
                .arg(&obj)
                .arg(format!("-mmacosx-version-min={deployment}"));
            assert!(
                compiler
                    .status()
                    .expect("run macOS voice compiler")
                    .success()
            );
            obj
        })
        .collect();
    let archive = out.join("libycoding_voice_device.a");
    let _ = std::fs::remove_file(&archive);
    assert!(
        Command::new("xcrun")
            .args(["--sdk", "macosx", "ar", "rcs"])
            .arg(&archive)
            .args(&objects)
            .status()
            .expect("archive macOS voice device")
            .success()
    );
    let dylib = out.join("libycoding_speech.dylib");
    assert!(
        Command::new("xcrun")
            .args([
                "--sdk",
                "macosx",
                "swiftc",
                "-emit-library",
                "-parse-as-library",
                "-swift-version",
                "5",
                "-O",
                "-target",
                &format!("{arch}-apple-macos26.0"),
                speech,
                "-Xlinker",
                "-install_name",
                "-Xlinker",
                "@rpath/libycoding_speech.dylib",
                "-o",
            ])
            .arg(&dylib)
            .status()
            .expect("run macOS speech compiler")
            .success()
    );
    println!("cargo:rustc-env=YCODING_SPEECH_DYLIB={}", dylib.display());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ycoding_voice_device");
    for framework in ["AVFoundation", "AudioToolbox", "CoreAudio", "Foundation"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-link-lib=objc");
}
