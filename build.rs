//! Embed the application manifest, version and icon in the executable and its UI tests.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=res");
    // Restrict DLL lookup to System32 even when built with cargo install, which ignores
    // the project's .cargo/config.toml.
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/DEPENDENTLOADFLAG:0x800");
    }

    // Windows needs four numbers. Keep any pre-release suffix in the strings.
    let version = concat!(
        env!("CARGO_PKG_VERSION_MAJOR"),
        ".",
        env!("CARGO_PKG_VERSION_MINOR"),
        ".",
        env!("CARGO_PKG_VERSION_PATCH"),
        ".0"
    );
    let manifest = include_str!("res/nothrottle.manifest").replace("@VERSION@", version);
    let rc = include_str!("res/nothrottle.rc")
        .replace("@FILE_VERSION@", &version.replace('.', ","))
        .replace("@VERSION@", env!("CARGO_PKG_VERSION"));
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("BUG: Cargo didn't set OUT_DIR"));
    fs::write(out.join("nothrottle.manifest"), manifest)?;
    fs::write(out.join("nothrottle.rc"), rc)?;
    fs::copy("res/nothrottle.ico", out.join("nothrottle.ico"))?;

    // UI tests need the same common controls and icon as the application.
    embed_resource::compile_for_everything(out.join("nothrottle.rc"), embed_resource::NONE)
        .manifest_required()?;
    Ok(())
}
