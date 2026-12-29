use std::fs;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// The tools as a release bundle would answer them; each field changes one answer.
pub(crate) struct FakeTools {
    /// `ditto` succeeds and writes `Toolcrab.app` (when `unpacks_app`) into its target.
    pub ditto_ok: bool,
    pub unpacks_app: bool,
    /// `plutil`'s answers; `None` fails.
    pub bundle_id: Option<String>,
    pub version: Option<String>,
    pub codesign_ok: bool,
    pub spctl_ok: bool,
    /// Every call: the program and its arguments.
    pub calls: Mutex<Vec<(String, Vec<String>)>>,
    /// Called once, while the program it names runs.
    pub during: Mutex<Option<During>>,
}

pub(crate) type During = (&'static str, Box<dyn FnOnce() + Send>);

impl FakeTools {
    pub(crate) fn release(version: &str) -> Self {
        Self {
            ditto_ok: true,
            unpacks_app: true,
            bundle_id: Some(BUNDLE_ID.into()),
            version: Some(version.into()),
            codesign_ok: true,
            spctl_ok: true,
            calls: Mutex::new(Vec::new()),
            during: Mutex::new(None),
        }
    }

    pub(crate) fn programs(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(program, _)| program.clone())
            .collect()
    }

    fn args_of(&self, program: &str) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| p == program)
            .map(|(_, args)| args.clone())
            .unwrap_or_default()
    }
}

impl Tools for FakeTools {
    fn run(&self, program: &str, args: &[OsString]) -> Option<Output> {
        let args: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        self.calls
            .lock()
            .unwrap()
            .push((program.to_string(), args.clone()));
        let during = self
            .during
            .lock()
            .unwrap()
            .take_if(|(wanted, _)| *wanted == program);
        if let Some((_, act)) = during {
            act();
        }
        let answer = |success: bool, stdout: Option<&str>| {
            Some(Output {
                success,
                stdout: stdout.unwrap_or_default().to_string() + "\n",
            })
        };
        match program {
            DITTO => {
                if self.ditto_ok && self.unpacks_app {
                    let into = Path::new(args.last().unwrap());
                    let contents = into.join(APP_NAME).join("Contents");
                    fs::create_dir_all(contents.join("MacOS")).unwrap();
                    fs::write(contents.join("MacOS").join("toolcrab"), b"new").unwrap();
                }
                answer(self.ditto_ok, None)
            }
            PLUTIL => {
                let value = match args[1].as_str() {
                    "CFBundleIdentifier" => self.bundle_id.as_deref(),
                    "CFBundleShortVersionString" => self.version.as_deref(),
                    _ => None,
                };
                answer(value.is_some(), value)
            }
            CODESIGN => answer(self.codesign_ok, None),
            SPCTL => answer(self.spctl_ok, None),
            XATTR => answer(true, None),
            _ => None,
        }
    }
}

/// A fresh directory under the system temp dir, removed on drop.
pub(crate) struct Temp(pub PathBuf);

impl Temp {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("toolcrab-bundle-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

#[test]
fn the_requirement_is_the_release_apps_designated_one() {
    assert_eq!(
        REQUIREMENT,
        "identifier \"org.toolcrab.Toolcrab\" and anchor apple generic and certificate \
         1[field.1.2.840.113635.100.6.2.6] exists and certificate \
         leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \
         \"8S7Z2T53LB\""
    );
}

#[test]
fn the_bundle_version_drops_the_prerelease_and_build() {
    assert_eq!(bundle_version(&v("0.1.5")), "0.1.5");
    assert_eq!(bundle_version(&v("v1.20.3-beta.2+abc")), "1.20.3");
    assert_eq!(bundle_version(&v("0.0.0")), "0.0.0");
}

fn unpacked(tools: &FakeTools) -> (Temp, Result<PathBuf, Refusal>) {
    let temp = Temp::new();
    let into = temp.0.join("stage");
    fs::create_dir(&into).unwrap();
    let result = unpack(tools, &temp.0.join("T.zip"), &into);
    (temp, result)
}

#[test]
fn unpack_runs_ditto_into_the_folder_and_drops_the_quarantine() {
    let tools = FakeTools::release("0.1.5");
    let (temp, result) = unpacked(&tools);
    let app = temp.0.join("stage").join(APP_NAME);
    assert_eq!(result, Ok(app.clone()));
    assert_eq!(tools.programs(), [DITTO, XATTR]);
    let zip = temp.0.join("T.zip").display().to_string();
    let stage = temp.0.join("stage").display().to_string();
    assert_eq!(tools.args_of(DITTO), ["-x", "-k", &zip, &stage]);
    assert_eq!(
        tools.args_of(XATTR),
        ["-dr", "com.apple.quarantine", &app.display().to_string()]
    );
}

#[test]
fn a_failed_ditto_or_a_zip_without_the_app_is_refused() {
    let tools = FakeTools {
        ditto_ok: false,
        ..FakeTools::release("0.1.5")
    };
    assert_eq!(unpacked(&tools).1, Err(Refusal::Unpack));
    assert_eq!(tools.programs(), [DITTO], "nothing after a failed ditto");
    let empty = FakeTools {
        unpacks_app: false,
        ..FakeTools::release("0.1.5")
    };
    assert_eq!(unpacked(&empty).1, Err(Refusal::NoApp));
}

#[cfg(unix)]
#[test]
fn an_app_that_is_a_link_is_refused() {
    let tools = FakeTools {
        unpacks_app: false,
        ..FakeTools::release("0.1.5")
    };
    let temp = Temp::new();
    let into = temp.0.join("stage");
    fs::create_dir_all(temp.0.join("elsewhere")).unwrap();
    fs::create_dir(&into).unwrap();
    std::os::unix::fs::symlink(temp.0.join("elsewhere"), into.join(APP_NAME)).unwrap();
    assert_eq!(
        unpack(&tools, &temp.0.join("T.zip"), &into),
        Err(Refusal::NoApp)
    );
    assert_eq!(
        check(&tools, &into.join(APP_NAME), &v("0.1.5")),
        Err(Refusal::NoApp)
    );
}

fn checked(tools: &FakeTools, announced: &str) -> Result<(), Refusal> {
    let temp = Temp::new();
    let app = temp.0.join(APP_NAME);
    fs::create_dir_all(app.join("Contents")).unwrap();
    check(tools, &app, &v(announced))
}

#[test]
fn a_release_bundle_of_the_announced_version_passes_every_check_in_order() {
    let tools = FakeTools::release("0.1.5");
    assert_eq!(checked(&tools, "0.1.5"), Ok(()));
    assert_eq!(tools.programs(), [PLUTIL, PLUTIL, CODESIGN, SPCTL]);
    let codesign = tools.args_of(CODESIGN);
    assert_eq!(codesign[..3], ["--verify", "--deep", "--strict"]);
    assert_eq!(codesign[3], format!("-R={REQUIREMENT}"));
    assert!(codesign[4].ends_with(APP_NAME));
    assert_eq!(tools.args_of(SPCTL)[..3], ["--assess", "--type", "execute"]);
}

#[test]
fn a_prerelease_is_checked_against_its_numbers() {
    assert_eq!(
        checked(&FakeTools::release("0.2.0"), "0.2.0-beta.1"),
        Ok(())
    );
}

#[test]
fn another_bundle_id_is_refused_before_the_signature() {
    for id in [
        Some("org.toolcrab.Toolcrab.dev"),
        Some("com.evil.App"),
        Some(""),
        None,
    ] {
        let tools = FakeTools {
            bundle_id: id.map(String::from),
            ..FakeTools::release("0.1.5")
        };
        assert_eq!(checked(&tools, "0.1.5"), Err(Refusal::OtherApp), "{id:?}");
        assert!(!tools.programs().contains(&CODESIGN.to_string()));
    }
}

#[test]
fn another_version_is_refused_older_newer_or_missing() {
    for version in [
        Some("0.1.4"),
        Some("0.1.6"),
        Some("0.1"),
        Some("0.1.5.1"),
        None,
    ] {
        let tools = FakeTools {
            version: version.map(String::from),
            ..FakeTools::release("0.1.5")
        };
        assert_eq!(
            checked(&tools, "0.1.5"),
            Err(Refusal::OtherVersion),
            "{version:?}"
        );
    }
}

#[test]
fn a_bad_signature_or_another_team_is_refused_before_gatekeeper() {
    let tools = FakeTools {
        codesign_ok: false,
        ..FakeTools::release("0.1.5")
    };
    assert_eq!(checked(&tools, "0.1.5"), Err(Refusal::Signature));
    assert!(!tools.programs().contains(&SPCTL.to_string()));
}

#[test]
fn a_bundle_gatekeeper_rejects_is_refused() {
    let tools = FakeTools {
        spctl_ok: false,
        ..FakeTools::release("0.1.5")
    };
    assert_eq!(checked(&tools, "0.1.5"), Err(Refusal::Gatekeeper));
}

#[test]
fn a_missing_bundle_is_refused_without_running_a_tool() {
    let tools = FakeTools::release("0.1.5");
    let temp = Temp::new();
    assert_eq!(
        check(&tools, &temp.0.join(APP_NAME), &v("0.1.5")),
        Err(Refusal::NoApp)
    );
    assert!(tools.programs().is_empty());
}

#[cfg(unix)]
#[test]
fn the_real_tools_give_the_exit_status_and_output_and_no_environment() {
    let echo = RealTools.run("/bin/echo", &os(&["hi"])).unwrap();
    assert_eq!(
        echo,
        Output {
            success: true,
            stdout: "hi\n".into()
        }
    );
    let fails = RealTools.run("/usr/bin/false", &[]).unwrap();
    assert!(!fails.success);
    assert_eq!(RealTools.run("/no/such/tool", &[]), None);
    let env = RealTools.run("/usr/bin/env", &[]).unwrap();
    assert_eq!(env.stdout, "PATH=/usr/bin:/bin:/usr/sbin:/sbin\n");
}

/// A tree with the installed app (`old`) and the new one (`new`) beside it.
struct Tree {
    temp: Temp,
}

impl Tree {
    fn new() -> Self {
        let temp = Temp::new();
        for (dir, mark) in [
            ("Applications/Toolcrab.app", "old"),
            ("stage/Toolcrab.app", "new"),
        ] {
            let macos = temp.0.join(dir).join("Contents").join("MacOS");
            fs::create_dir_all(&macos).unwrap();
            fs::write(macos.join("toolcrab"), mark).unwrap();
        }
        Self { temp }
    }

    fn target(&self) -> PathBuf {
        self.temp.0.join("Applications").join(APP_NAME)
    }

    fn new_app(&self) -> PathBuf {
        self.temp.0.join("stage").join(APP_NAME)
    }

    fn aside(&self) -> PathBuf {
        hidden(&self.target())
    }

    /// The mark of the app at `path`, `None` when no app is there.
    fn mark(path: &Path) -> Option<String> {
        fs::read_to_string(path.join("Contents").join("MacOS").join("toolcrab")).ok()
    }

    /// Swaps with renames that fail from the `fail_from`-th on (1-based).
    fn swap(&self, fail_from: Option<usize>) -> Result<(), SwapError> {
        let mut count = 0;
        let mut rename = |from: &Path, to: &Path| {
            count += 1;
            if fail_from.is_some_and(|n| count >= n) {
                return Err(io::Error::other("refused"));
            }
            fs::rename(from, to)
        };
        swap(&self.new_app(), &self.target(), &self.aside(), &mut rename)
    }
}

#[test]
fn a_swap_puts_the_new_app_in_and_keeps_the_old_one_aside() {
    let tree = Tree::new();
    assert_eq!(tree.swap(None), Ok(()));
    assert_eq!(Tree::mark(&tree.target()).as_deref(), Some("new"));
    assert_eq!(Tree::mark(&tree.aside()).as_deref(), Some("old"));
    assert!(!tree.new_app().exists());
}

#[test]
fn a_swap_that_cannot_move_the_old_app_changes_nothing() {
    let tree = Tree::new();
    assert_eq!(tree.swap(Some(1)), Err(SwapError::Aside));
    assert_eq!(Tree::mark(&tree.target()).as_deref(), Some("old"));
    assert_eq!(Tree::mark(&tree.new_app()).as_deref(), Some("new"));
    assert!(!tree.aside().exists());
}

#[test]
fn a_swap_that_cannot_move_the_new_app_in_puts_the_old_one_back() {
    let tree = Tree::new();
    let mut count = 0;
    let mut rename = |from: &Path, to: &Path| {
        count += 1;
        if count == 2 {
            return Err(io::Error::other("refused"));
        }
        fs::rename(from, to)
    };
    assert_eq!(
        swap(&tree.new_app(), &tree.target(), &tree.aside(), &mut rename),
        Err(SwapError::RolledBack)
    );
    assert_eq!(Tree::mark(&tree.target()).as_deref(), Some("old"));
    assert_eq!(Tree::mark(&tree.new_app()).as_deref(), Some("new"));
    assert!(!tree.aside().exists());
}

#[test]
fn a_swap_whose_rollback_fails_too_says_where_the_old_app_is() {
    let tree = Tree::new();
    assert_eq!(tree.swap(Some(2)), Err(SwapError::Stranded));
    assert_eq!(Tree::mark(&tree.target()), None);
    assert_eq!(Tree::mark(&tree.aside()).as_deref(), Some("old"));
    assert_eq!(Tree::mark(&tree.new_app()).as_deref(), Some("new"));
}

#[test]
fn a_swap_with_the_new_app_gone_rolls_back_with_the_real_rename() {
    let tree = Tree::new();
    fs::remove_dir_all(tree.new_app()).unwrap();
    assert_eq!(
        swap(
            &tree.new_app(),
            &tree.target(),
            &tree.aside(),
            &mut |a, b| { fs::rename(a, b) }
        ),
        Err(SwapError::RolledBack)
    );
    assert_eq!(Tree::mark(&tree.target()).as_deref(), Some("old"));
}

#[test]
fn a_hidden_name_belongs_to_one_app_and_is_no_app_name() {
    let folder = Path::new("/Applications");
    let names = ["Toolcrab.app", "Toolcrab Beta.app", "Toolcrab.beta.app"];
    let hidden: Vec<PathBuf> = names
        .iter()
        .map(|name| hidden(&folder.join(name)))
        .collect();
    assert_eq!(hidden[0], folder.join(".toolcrab-old-Toolcrab"));
    assert_eq!(hidden[1], folder.join(".toolcrab-old-Toolcrab Beta"));
    assert_eq!(hidden[2], folder.join(".toolcrab-old-Toolcrab.beta"));
}

/// The two hidden names a stranded app of `target` may have.
fn hidden_names(target: &Path) -> [PathBuf; 2] {
    [hidden(target), target.with_file_name(SHARED_HIDDEN_NAME)]
}

#[test]
fn an_app_is_stranded_only_while_its_place_is_empty_and_a_hidden_app_is_there() {
    for index in [0, 1] {
        let tree = Tree::new();
        let target = tree.target();
        let aside = hidden_names(&target)[index].clone();
        assert_eq!(stranded_at(&target), None, "at its place");
        fs::rename(&target, tree.temp.0.join("away")).unwrap();
        assert_eq!(stranded_at(&target), None, "nothing there");
        fs::write(&aside, "").unwrap();
        assert_eq!(stranded_at(&target), None, "a file is no app");
        fs::remove_file(&aside).unwrap();
        fs::rename(tree.temp.0.join("away"), &aside).unwrap();
        assert_eq!(stranded_at(&target), Some(aside.clone()));
        fs::create_dir(&target).unwrap();
        assert_eq!(stranded_at(&target), None, "the place is filled");
    }
    assert_eq!(stranded_at(Path::new("/no/such/folder/Toolcrab.app")), None);
}

#[test]
fn an_app_put_in_place_fills_a_stranded_one_s_place_and_keeps_the_hidden_app() {
    for index in [0, 1] {
        let tree = Tree::new();
        let target = tree.target();
        let aside = hidden_names(&target)[index].clone();
        fs::rename(&target, &aside).unwrap();
        let refused = &mut |_: &Path, _: &Path| Err(io::Error::other("refused"));
        assert_eq!(
            put_in_place(&tree.new_app(), &target, refused),
            Err(SwapError::Stranded)
        );
        assert_eq!(stranded_at(&target), Some(aside.clone()));
        let rename = &mut |from: &Path, to: &Path| fs::rename(from, to);
        assert_eq!(put_in_place(&tree.new_app(), &target, rename), Ok(()));
        assert_eq!(Tree::mark(&target).as_deref(), Some("new"));
        assert_eq!(Tree::mark(&aside).as_deref(), Some("old"));
    }
}

#[test]
fn an_app_put_in_place_clears_only_its_own_leftover() {
    let tree = Tree::new();
    let target = tree.target();
    let beta = hidden(&target.with_file_name("Toolcrab Beta.app"));
    let shared = target.with_file_name(SHARED_HIDDEN_NAME);
    for leftover in [&tree.aside(), &beta, &shared] {
        fs::create_dir(leftover).unwrap();
        fs::write(leftover.join("leftover"), "").unwrap();
    }
    let rename = &mut |from: &Path, to: &Path| fs::rename(from, to);
    assert_eq!(put_in_place(&tree.new_app(), &target, rename), Ok(()));
    assert_eq!(Tree::mark(&target).as_deref(), Some("new"));
    assert_eq!(Tree::mark(&tree.aside()).as_deref(), Some("old"));
    assert!(!tree.aside().join("leftover").exists());
    assert!(beta.join("leftover").exists() && shared.join("leftover").exists());
}

#[test]
fn a_leftover_is_cleared_only_while_an_app_is_at_its_place() {
    let tree = Tree::new();
    let target = tree.target();
    clear_leftover(&target);
    fs::write(tree.aside(), "").unwrap();
    clear_leftover(&target);
    assert!(!tree.aside().exists(), "a file");
    fs::rename(&target, tree.aside()).unwrap();
    clear_leftover(&target);
    assert_eq!(Tree::mark(&tree.aside()).as_deref(), Some("old"));
    fs::create_dir(&target).unwrap();
    clear_leftover(&target);
    assert!(!tree.aside().exists());
}

/// A real release: `TOOLCRAB_RELEASE_ZIP=<zip> TOOLCRAB_RELEASE_VERSION=<x.y.z> cargo test -p
/// toolcrab_update real_release -- --ignored`.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs a release zip"]
fn a_real_release_zip_unpacks_and_passes_every_check() {
    let zip = PathBuf::from(std::env::var("TOOLCRAB_RELEASE_ZIP").unwrap());
    let version = v(&std::env::var("TOOLCRAB_RELEASE_VERSION").unwrap());
    let temp = Temp::new();
    let app = unpack(&RealTools, &zip, &temp.0).unwrap();
    assert_eq!(check(&RealTools, &app, &version), Ok(()));
    let newer = v(&format!(
        "{}.{}.{}",
        version.major,
        version.minor,
        version.patch + 1
    ));
    assert_eq!(check(&RealTools, &app, &newer), Err(Refusal::OtherVersion));
    let copied = temp.0.join("copy").join(APP_NAME);
    fs::create_dir(temp.0.join("copy")).unwrap();
    assert!(copy(&RealTools, &app, &copied));
    assert_eq!(
        check(&RealTools, &copied, &version),
        Ok(()),
        "ditto keeps the seal"
    );
    fs::write(app.join("Contents").join("MacOS").join("extra"), b"x").unwrap();
    assert_eq!(check(&RealTools, &app, &version), Err(Refusal::Signature));
}
