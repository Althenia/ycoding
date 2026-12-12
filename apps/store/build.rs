use std::{env, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let include = PathBuf::from(
        env::var_os("DEP_DUCKDB_INCLUDE").ok_or("bundled DuckDB include metadata is required")?,
    );
    if !include.join("duckdb.hpp").is_file() {
        return Err("bundled DuckDB headers are unavailable".into());
    }
    println!("cargo:rerun-if-env-changed=DEP_DUCKDB_INCLUDE");
    println!("cargo:rerun-if-changed=src/analytics/numeric.cpp");
    println!("cargo:rerun-if-changed=src/analytics/storage.cpp");
    let mut build = cc::Build::new();
    build.cpp(true);
    if env::var("CARGO_CFG_TARGET_ENV")? == "msvc" {
        build.include(&include).flag("/EHsc");
    } else {
        // A system include keeps warnings from the bundled DuckDB headers out of the build log
        // while the repository's own translation units still report theirs.
        build.flag("-isystem").flag(&include);
    }
    build
        .file("src/analytics/numeric.cpp")
        .file("src/analytics/storage.cpp")
        .define("DUCKDB_STATIC_BUILD", None)
        .std("c++17")
        .flag_if_supported("/utf-8")
        .flag_if_supported("/bigobj");
    let debug = env::var("DEBUG").is_ok_and(|value| value != "false" && value != "0");
    if !debug {
        build.define("NDEBUG", None);
    }
    build.compile("ycoding_analytics");
    Ok(())
}
