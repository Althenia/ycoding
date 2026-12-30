use std::{env, path::PathBuf, process::Command};

fn xcrun(args: &[&str]) -> String {
    let output = Command::new("xcrun")
        .args(["--sdk", "macosx"])
        .args(args)
        .output()
        .expect("query macOS toolchain");
    assert!(output.status.success(), "xcrun {args:?} failed");
    String::from_utf8(output.stdout)
        .expect("macOS toolchain metadata")
        .trim()
        .to_owned()
}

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
    let sdk = xcrun(&["--show-sdk-version"]);
    assert!(
        sdk.split('.')
            .next()
            .and_then(|v| v.parse::<u32>().ok())
            .is_some_and(|v| v >= 26),
        "On-device speech requires the macOS 26 SDK or newer; found {sdk}"
    );
    let compiler = PathBuf::from(xcrun(&["--find", "swiftc"]));
    let toolchain = compiler
        .ancestors()
        .nth(2)
        .expect("Swift toolchain usr directory");
    let speech_object = out.join("speech_swift.o");
    assert!(
        Command::new("xcrun")
            .args([
                "--sdk",
                "macosx",
                "swiftc",
                "-emit-object",
                "-parse-as-library",
                "-module-name",
                "YCodingCLISpeech",
                "-swift-version",
                "5",
                "-O",
                "-target",
                &format!("{arch}-apple-macos{deployment}"),
                speech,
                "-o",
            ])
            .arg(&speech_object)
            .status()
            .expect("compile CLI on-device speech")
            .success()
    );
    let archive = out.join("libycoding_voice_device.a");
    let _ = std::fs::remove_file(&archive);
    assert!(
        Command::new("xcrun")
            .args(["--sdk", "macosx", "ar", "rcs"])
            .arg(&archive)
            .args(&objects)
            .arg(&speech_object)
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
    println!(
        "cargo:rustc-link-search=native={}/lib/swift/macosx",
        toolchain.display()
    );
    println!(
        "cargo:rustc-link-search=native={}/usr/lib/swift",
        xcrun(&["--show-sdk-path"])
    );
    println!(
        "cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift,-weak-lswift_Concurrency,-weak_framework,Speech"
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ycoding_voice_device");
    for framework in ["AVFoundation", "AudioToolbox", "CoreAudio", "Foundation"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-link-lib=objc");
}
