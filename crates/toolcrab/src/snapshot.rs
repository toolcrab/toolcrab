//! Golden files for the outputs scripts and agents read byte for byte (`settings.list`,
//! `toolcrab.capabilities`, the MCP tool list), kept in `src/snapshots/`, one compact JSON item
//! per line so a change shows as the lines it touches. `TOOLCRAB_BLESS=1 cargo test` rewrites
//! them after a deliberate change.

use serde_json::Value;

/// `items` as the golden file's lines: each one compact JSON.
pub fn lines<'a>(items: impl IntoIterator<Item = &'a Value>) -> Vec<String> {
    items.into_iter().map(Value::to_string).collect()
}

/// Checks `lines` against `src/snapshots/<name>`; the failure names the first line that
/// differs.
pub fn check(name: &str, lines: &[String]) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/snapshots")
        .join(name);
    let actual = lines.join("\n") + "\n";
    if std::env::var_os("TOOLCRAB_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error}; write it with TOOLCRAB_BLESS=1",
            path.display()
        )
    });
    if expected == actual {
        return;
    }
    let (want, got): (Vec<&str>, Vec<&str>) =
        (expected.lines().collect(), actual.lines().collect());
    let at = want
        .iter()
        .zip(&got)
        .position(|(want, got)| want != got)
        .unwrap_or(want.len().min(got.len()));
    panic!(
        "{name} changed at line {}:\n  was: {}\n  now: {}\n({} lines were, {} now; if the change \
         is meant, bless it with TOOLCRAB_BLESS=1)",
        at + 1,
        want.get(at).unwrap_or(&"<end>"),
        got.get(at).unwrap_or(&"<end>"),
        want.len(),
        got.len(),
    );
}
