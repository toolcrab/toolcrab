//! `toolcrab-cli`, the console entry for terminals on Windows. `toolcrab.exe` is a
//! GUI-subsystem program: a terminal does not wait for it and does not give it its console.
//! This console program runs it with the same arguments and std handles, waits, and exits with
//! its code. Shipped on Windows only.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Exit code for a failure before the app ran, as the CLI's command errors.
const EXIT_FAILURE: i32 = 1;

/// The places the app program may be, in order, for the launcher at `own_exe`: `toolcrab` next
/// to the launcher, then in the parent directory when the launcher's directory is named `bin`
/// (the installed layout, `Toolcrab\bin` and `Toolcrab`), ignoring ASCII case.
fn candidates(own_exe: &Path) -> Vec<PathBuf> {
    let name = format!("toolcrab{}", std::env::consts::EXE_SUFFIX);
    let Some(dir) = own_exe.parent() else {
        return Vec::new();
    };
    let mut found = vec![dir.join(&name)];
    let in_bin = dir
        .file_name()
        .is_some_and(|dir_name| dir_name.to_string_lossy().eq_ignore_ascii_case("bin"));
    if let Some(parent) = dir.parent().filter(|_| in_bin) {
        found.push(parent.join(&name));
    }
    found
}

/// The first of `candidates` that exists and is not the launcher itself (a renamed launcher
/// must never run itself). `same` tells whether a path is the launcher.
fn pick(
    candidates: Vec<PathBuf>,
    exists: impl Fn(&Path) -> bool,
    same: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    candidates
        .into_iter()
        .find(|path| exists(path) && !same(path))
}

/// Whether `path` and `own` are one file: by their canonical paths, else as written.
fn is_same_file(path: &Path, own: &Path) -> bool {
    match (path.canonicalize(), own.canonicalize()) {
        (Ok(path), Ok(own)) => path == own,
        _ => path == own,
    }
}

fn run() -> Result<i32, String> {
    let own_exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let program = pick(candidates(&own_exe), Path::is_file, |path| {
        is_same_file(path, &own_exe)
    })
    .ok_or("cannot find the toolcrab program next to this one")?;
    let status = Command::new(&program)
        .args(std::env::args_os().skip(1))
        .status()
        .map_err(|error| format!("cannot run {}: {error}", program.display()))?;
    Ok(status.code().unwrap_or(EXIT_FAILURE))
}

fn main() {
    let code = run().unwrap_or_else(|reason| {
        eprintln!("toolcrab: {reason}");
        EXIT_FAILURE
    });
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name() -> String {
        format!("toolcrab{}", std::env::consts::EXE_SUFFIX)
    }

    #[test]
    fn the_app_is_next_to_the_launcher() {
        let own = Path::new("target").join("debug").join("toolcrab-cli");
        assert_eq!(
            candidates(&own),
            [Path::new("target").join("debug").join(name())]
        );
    }

    #[test]
    fn a_bin_directory_adds_its_parent_after_the_sibling() {
        for bin in ["bin", "Bin"] {
            let own = Path::new("Toolcrab").join(bin).join("toolcrab-cli");
            assert_eq!(
                candidates(&own),
                [
                    Path::new("Toolcrab").join(bin).join(name()),
                    Path::new("Toolcrab").join(name())
                ]
            );
        }
    }

    #[test]
    fn a_path_without_a_parent_has_no_candidates() {
        assert!(candidates(Path::new("")).is_empty());
        assert!(candidates(Path::new("/")).is_empty());
    }

    #[test]
    fn a_launcher_named_like_the_app_skips_itself() {
        let own = Path::new("Toolcrab").join("bin").join(name());
        let all = candidates(&own);
        let chosen = pick(all, |_| true, |path| path == own);
        assert_eq!(chosen, Some(Path::new("Toolcrab").join(name())));
    }

    #[test]
    fn nothing_that_exists_gives_none() {
        let own = Path::new("Toolcrab").join("toolcrab-cli");
        assert_eq!(pick(candidates(&own), |_| false, |_| false), None);
    }
}
