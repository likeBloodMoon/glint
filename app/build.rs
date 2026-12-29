//! Embeds the icon, version information and manifest into the Windows executable.

use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for file in ["glint.rc", "glint.ico", "glint.manifest"] {
        println!("cargo:rerun-if-changed=assets/{file}");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let var = |name: &str| env::var(name).unwrap_or_else(|_| panic!("cargo did not set {name}"));
    let out_dir = PathBuf::from(var("OUT_DIR"));
    let assets = PathBuf::from(var("CARGO_MANIFEST_DIR")).join("assets");

    let header = format!(
        "#define GLINT_VERSION_NUM {},{},{},0\n#define GLINT_VERSION_STR \"{}\"\n",
        var("CARGO_PKG_VERSION_MAJOR"),
        var("CARGO_PKG_VERSION_MINOR"),
        var("CARGO_PKG_VERSION_PATCH"),
        var("CARGO_PKG_VERSION"),
    );
    fs::write(out_dir.join("glint_version.h"), header).expect("could not write glint_version.h");

    embed_resource::compile(
        "assets/glint.rc",
        embed_resource::ParamsIncludeDirs([out_dir, assets]),
    )
    .manifest_required()
    .expect("could not embed the Windows icon, version info and manifest");
}
