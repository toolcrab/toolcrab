//! Embeds windows/toolcrab.rc (the app icon and version info) into the Windows exe.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources();
    }
}

#[cfg(target_os = "windows")]
fn embed_windows_resources() {
    let rc = "windows/toolcrab.rc";
    let icon_dir = "../../bundle/icon";
    println!("cargo:rerun-if-changed={rc}");
    println!("cargo:rerun-if-changed={icon_dir}/toolcrab.ico");
    if let Err(error) = embed_resource::compile(rc, embed_resource::ParamsIncludeDirs([icon_dir]))
        .manifest_required()
    {
        panic!("could not embed {rc} into the exe: {error}");
    }
}
