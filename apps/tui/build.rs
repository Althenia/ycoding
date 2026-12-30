fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!(
            "cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift,-weak-lswift_Concurrency,-weak_framework,Speech"
        );
    }
}
