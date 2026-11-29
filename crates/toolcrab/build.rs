//! Embeds windows/toolcrab.rc (the app icon and version info) into the Windows exe, with the
//! package version filled in.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources();
    }
}

#[cfg(target_os = "windows")]
fn embed_windows_resources() {
    use std::path::PathBuf;

    let template = "windows/toolcrab.rc";
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let icon_dir = manifest_dir.join("../../bundle/icon");
    println!("cargo:rerun-if-changed={template}");
    println!(
        "cargo:rerun-if-changed={}",
        icon_dir.join("toolcrab.ico").display()
    );

    // The version resource takes four numbers, so a pre-release part stays in ProductVersion only.
    let numbers = [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
        "0",
    ];
    let source = std::fs::read_to_string(manifest_dir.join(template))
        .unwrap_or_else(|error| panic!("could not read {template}: {error}"))
        .replace("__VERSION_COMMAS__", &numbers.join(","))
        .replace("__VERSION_NUMBERS__", &numbers.join("."))
        .replace("__VERSION__", env!("CARGO_PKG_VERSION"));
    let rc = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("toolcrab.rc");
    std::fs::write(&rc, source)
        .unwrap_or_else(|error| panic!("could not write {}: {error}", rc.display()));

    if let Err(error) = embed_resource::compile(&rc, embed_resource::ParamsIncludeDirs([&icon_dir]))
        .manifest_required()
    {
        panic!("could not embed {template} into the exe: {error}");
    }
}
