//! Rebuilds the crate when a locale file changes: `rust_i18n::i18n!` reads them at compile
//! time but does not tell Cargo about them.

fn main() {
    println!("cargo:rerun-if-changed=locales");
}
