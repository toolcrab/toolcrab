//! App icons by the freedesktop Icon Theme spec: the theme's `index.theme` folders, the best
//! size for the pixels asked, its `Inherits` chain then `hicolor`, then the unthemed folders.
//! Plain Rust, so it builds and is tested on every OS; SVG rasterising is passed in.

use std::path::{Path, PathBuf};

use super::apps::{ini, ini_value};

/// The theme every chain ends with.
pub const FALLBACK_THEME: &str = "hicolor";
/// The largest icon file read.
pub const MAX_ICON_BYTES: u64 = 8 * 1024 * 1024;
/// The most themes one lookup walks (a guard against long or looping `Inherits`).
const MAX_THEMES: usize = 32;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirType {
    Fixed,
    Scalable,
    Threshold,
}

/// One icon folder of a theme, as its `index.theme` group describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeDir {
    pub path: String,
    pub size: u32,
    pub scale: u32,
    pub kind: DirType,
    pub min_size: u32,
    pub max_size: u32,
    pub threshold: u32,
}

impl ThemeDir {
    /// The icon widths in pixels this folder serves, inclusive.
    fn pixels(&self) -> (u32, u32) {
        let (low, high) = match self.kind {
            DirType::Fixed => (self.size, self.size),
            DirType::Scalable => (self.min_size, self.max_size),
            DirType::Threshold => (
                self.size.saturating_sub(self.threshold),
                self.size.saturating_add(self.threshold),
            ),
        };
        (
            low.saturating_mul(self.scale),
            high.saturating_mul(self.scale),
        )
    }
}

/// A theme's folders (`Directories` and `ScaledDirectories`, in that order; one without a
/// valid `Size` is left out) and its `Inherits` list.
pub fn parse_index(text: &str) -> (Vec<ThemeDir>, Vec<String>) {
    let lines = ini(text);
    let list = |key: &str| -> Vec<String> {
        ini_value(&lines, "Icon Theme", key)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let mut paths = list("Directories");
    paths.extend(list("ScaledDirectories"));
    paths.dedup();
    let dirs = paths
        .into_iter()
        .filter_map(|path| {
            let number = |key: &str| ini_value(&lines, &path, key)?.parse::<u32>().ok();
            let size = number("Size").filter(|size| *size > 0)?;
            let kind = match ini_value(&lines, &path, "Type") {
                Some("Fixed") => DirType::Fixed,
                Some("Scalable") => DirType::Scalable,
                _ => DirType::Threshold,
            };
            Some(ThemeDir {
                size,
                scale: number("Scale").filter(|scale| *scale > 0).unwrap_or(1),
                kind,
                min_size: number("MinSize").unwrap_or(size),
                max_size: number("MaxSize").unwrap_or(size),
                threshold: number("Threshold").unwrap_or(2),
                path,
            })
        })
        .collect();
    (dirs, list("Inherits"))
}

/// The icon folders, first wins: `~/.icons`, each data dir's `icons`, then `/usr/share/pixmaps`.
pub fn base_dirs(home: Option<&Path>, data_dirs: &[PathBuf]) -> Vec<PathBuf> {
    home.map(|home| home.join(".icons"))
        .into_iter()
        .chain(data_dirs.iter().map(|dir| dir.join("icons")))
        .chain([PathBuf::from("/usr/share/pixmaps")])
        .collect()
}

/// A theme name that is safe to join to a folder.
fn usable(name: &str) -> Option<String> {
    let name = name.trim().trim_matches(['"', '\'']);
    let bad = name.is_empty() || name.contains('/') || name == "." || name == "..";
    (!bad).then(|| name.to_owned())
}

/// The icon themes to search, first wins: the one the user chose (the portal's GNOME setting
/// `portal`, else KDE's `kdeglobals` `[Icons] Theme`, else GTK 4's then GTK 3's `settings.ini`
/// `gtk-icon-theme-name`; `config` reads a file below the config folder), else the defaults of
/// the desktop `XDG_CURRENT_DESKTOP` names (GNOME: Ubuntu's `Yaru`, then `Adwaita`), else none
/// (only `hicolor`, which every search ends with).
pub fn configured_themes(
    portal: Option<String>,
    config: impl Fn(&str) -> Option<String>,
    desktop: Option<&str>,
) -> Vec<String> {
    let from_file = |file: &str, group: &str, key: &str| {
        let text = config(file)?;
        usable(ini_value(&ini(&text), group, key)?)
    };
    let chosen = portal
        .and_then(|name| usable(&name))
        .or_else(|| from_file("kdeglobals", "Icons", "Theme"))
        .or_else(|| from_file("gtk-4.0/settings.ini", "Settings", "gtk-icon-theme-name"))
        .or_else(|| from_file("gtk-3.0/settings.ini", "Settings", "gtk-icon-theme-name"));
    if let Some(chosen) = chosen {
        return vec![chosen];
    }
    let gnome = desktop
        .unwrap_or_default()
        .split(':')
        .any(|name| name.eq_ignore_ascii_case("GNOME"));
    if gnome {
        vec!["Yaru".into(), "Adwaita".into()]
    } else {
        Vec::new()
    }
}

/// A theme found in `bases`: its name and folders.
struct Theme {
    name: String,
    dirs: Vec<ThemeDir>,
}

fn read_theme(bases: &[PathBuf], name: &str) -> Option<(Vec<ThemeDir>, Vec<String>)> {
    bases
        .iter()
        .find_map(|base| std::fs::read_to_string(base.join(name).join("index.theme")).ok())
        .map(|text| parse_index(&text))
}

/// Each of `themes` and the themes it inherits, depth first, each once, then `hicolor` last
/// (also when a theme inherits it); a theme without an `index.theme` in any base folder is
/// skipped.
fn chain(bases: &[PathBuf], themes: &[String]) -> Vec<Theme> {
    let mut found: Vec<Theme> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut stack: Vec<String> = themes.iter().rev().cloned().collect();
    while let Some(name) = stack.pop() {
        if name == FALLBACK_THEME || seen.contains(&name) || seen.len() >= MAX_THEMES {
            continue;
        }
        seen.push(name.clone());
        let Some((dirs, inherits)) = read_theme(bases, &name) else {
            continue;
        };
        stack.extend(
            inherits
                .into_iter()
                .rev()
                .filter_map(|parent| usable(&parent)),
        );
        found.push(Theme { name, dirs });
    }
    if let Some((dirs, _)) = read_theme(bases, FALLBACK_THEME) {
        found.push(Theme {
            name: FALLBACK_THEME.into(),
            dirs,
        });
    }
    found
}

/// The icon file `name` in the first of `themes` (or the themes they inherit, then `hicolor`)
/// that has it, closest to `pixels` wide: one in a folder that serves that width, else the
/// smallest bigger one, else the biggest; then `<base>/<name>.png|svg`. PNG before SVG at the
/// same fit; XPM is not read.
pub fn find_icon(bases: &[PathBuf], themes: &[String], name: &str, pixels: u32) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        return None;
    }
    for theme in chain(bases, themes) {
        let mut found: Vec<(&ThemeDir, PathBuf)> = Vec::new();
        for dir in &theme.dirs {
            for base in bases {
                for extension in ["png", "svg"] {
                    let path = base
                        .join(&theme.name)
                        .join(&dir.path)
                        .join(format!("{name}.{extension}"));
                    if path.is_file() {
                        found.push((dir, path));
                    }
                }
            }
        }
        let exact = found.iter().position(|(dir, _)| {
            let (low, high) = dir.pixels();
            (low..=high).contains(&pixels)
        });
        let sizes: Vec<i64> = found
            .iter()
            .map(|(dir, _)| {
                let (low, high) = dir.pixels();
                i64::from(pixels.clamp(low, high.max(low)))
            })
            .collect();
        if let Some(at) = exact.or_else(|| crate::best_size(&sizes, i64::from(pixels))) {
            return Some(found.swap_remove(at).1);
        }
    }
    bases.iter().find_map(|base| {
        ["png", "svg"]
            .into_iter()
            .map(|extension| base.join(format!("{name}.{extension}")))
            .find(|path| path.is_file())
    })
}

/// The file an `Icon=` value names: an absolute path as is (when it is a file), else a themed
/// icon (a `.png`, `.svg` or `.xpm` ending dropped, as some entries write one).
pub fn icon_file(bases: &[PathBuf], themes: &[String], icon: &str, pixels: u32) -> Option<PathBuf> {
    if icon.starts_with('/') {
        let path = PathBuf::from(icon);
        return path.is_file().then_some(path);
    }
    let name = [".png", ".svg", ".xpm"]
        .into_iter()
        .find_map(|extension| icon.strip_suffix(extension))
        .unwrap_or(icon);
    find_icon(bases, themes, name, pixels)
}

/// The icon at `path` as PNG: a PNG file as is, an SVG through `rasterise` at `pixels` wide;
/// `None` for a file above [`MAX_ICON_BYTES`], another format or one that does not read.
pub fn icon_png(
    path: &Path,
    pixels: u32,
    rasterise: impl FnOnce(&[u8], u32) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    if std::fs::metadata(path).ok()?.len() > MAX_ICON_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.starts_with(PNG_SIGNATURE) {
        return Some(bytes);
    }
    let svg = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"));
    svg.then(|| rasterise(&bytes, pixels)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "toolcrab-test-{}-icon-theme-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn an_index_gives_its_folders_with_defaults_and_its_parents() {
        let text = "[Icon Theme]\nName=T\nInherits= Base , hicolor,\n\
                    Directories=16x16/apps,scalable/apps,bad,48x48/apps\n\
                    ScaledDirectories=16x16@2/apps\n\
                    [16x16/apps]\nSize=16\nType=Fixed\n\
                    [scalable/apps]\nSize=128\nType=Scalable\nMinSize=8\nMaxSize=512\n\
                    [bad]\nSize=zero\n\
                    [48x48/apps]\nSize=48\n\
                    [16x16@2/apps]\nSize=16\nScale=2\nType=Fixed\n";
        let (dirs, inherits) = parse_index(text);
        assert_eq!(inherits, ["Base", "hicolor"]);
        let paths: Vec<&str> = dirs.iter().map(|dir| dir.path.as_str()).collect();
        assert_eq!(
            paths,
            ["16x16/apps", "scalable/apps", "48x48/apps", "16x16@2/apps"]
        );
        assert_eq!(dirs[0].pixels(), (16, 16));
        assert_eq!(dirs[1].pixels(), (8, 512));
        assert_eq!(
            (dirs[2].kind, dirs[2].pixels()),
            (DirType::Threshold, (46, 50))
        );
        assert_eq!(dirs[3].pixels(), (32, 32));
        assert_eq!(parse_index(""), (Vec::new(), Vec::new()));
        let tiny = parse_index("[Icon Theme]\nDirectories=1\n[1]\nSize=1\nThreshold=5\n").0;
        assert_eq!(tiny[0].pixels(), (0, 6));
    }

    #[test]
    fn the_theme_name_comes_from_the_first_source_that_has_one() {
        let files = |kde: Option<&'static str>, gtk4: Option<&'static str>| {
            move |file: &str| match file {
                "kdeglobals" => kde.map(str::to_owned),
                "gtk-4.0/settings.ini" => gtk4.map(str::to_owned),
                "gtk-3.0/settings.ini" => {
                    Some("[Settings]\ngtk-icon-theme-name = \"Gtk3Theme\"\n".to_owned())
                }
                _ => None,
            }
        };
        let kde = Some("[General]\nTheme=wrong\n[Icons]\nTheme=KdeTheme\n");
        let gtk4 = Some("[Settings]\ngtk-icon-theme-name=Gtk4Theme\n");
        let gnome = Some("ubuntu:GNOME");
        let one = |portal: Option<&str>, config| {
            let themes = configured_themes(portal.map(str::to_owned), config, gnome);
            assert_eq!(themes.len(), 1, "a chosen theme is searched alone");
            themes[0].clone()
        };
        assert_eq!(one(Some("Yaru-dark"), files(kde, gtk4)), "Yaru-dark");
        assert_eq!(one(None, files(kde, gtk4)), "KdeTheme");
        assert_eq!(one(Some(" "), files(None, gtk4)), "Gtk4Theme");
        assert_eq!(one(None, files(None, None)), "Gtk3Theme");
        let unsafe_names = files(Some("[Icons]\nTheme=../etc\n"), Some("[Settings]\n"));
        assert_eq!(one(Some(".."), unsafe_names), "Gtk3Theme");
    }

    #[test]
    fn without_a_choice_the_desktop_gives_its_default_themes() {
        let none = |desktop| configured_themes(None, |_| None, desktop);
        assert_eq!(none(Some("ubuntu:GNOME")), ["Yaru", "Adwaita"]);
        assert_eq!(none(Some("gnome")), ["Yaru", "Adwaita"]);
        assert_eq!(none(Some("GNOME-Classic:GNOME")), ["Yaru", "Adwaita"]);
        assert_eq!(none(Some("GNOME-Flashback")), Vec::<String>::new());
        assert_eq!(none(Some("KDE")), Vec::<String>::new());
        assert_eq!(none(Some("")), Vec::<String>::new());
        assert_eq!(none(None), Vec::<String>::new());
    }

    fn names(themes: &[&str]) -> Vec<String> {
        themes.iter().map(|name| name.to_string()).collect()
    }

    fn theme(base: &Path, name: &str, index: &str) {
        write(&base.join(name).join("index.theme"), index.as_bytes());
    }

    const SIZES: &str = "Directories=16x16/apps,48x48/apps,256x256/apps,scalable/apps\n\
                         [16x16/apps]\nSize=16\nType=Fixed\n[48x48/apps]\nSize=48\nType=Fixed\n\
                         [256x256/apps]\nSize=256\nType=Fixed\n\
                         [scalable/apps]\nSize=128\nType=Scalable\nMinSize=100\nMaxSize=200\n";

    #[test]
    fn the_best_size_wins_png_before_svg_and_bigger_before_smaller() {
        let base = temp_dir("sizes");
        theme(&base, "T", &format!("[Icon Theme]\n{SIZES}"));
        for dir in ["16x16/apps", "48x48/apps", "256x256/apps"] {
            write(&base.join("T").join(dir).join("app.png"), b"png");
        }
        write(&base.join("T/48x48/apps/app.svg"), b"svg");
        write(&base.join("T/scalable/apps/app.svg"), b"svg");
        let bases = [base.clone()];
        let find = |pixels: u32| {
            find_icon(&bases, &names(&["T"]), "app", pixels)
                .map(|path| path.strip_prefix(base.join("T")).unwrap().to_path_buf())
        };
        assert_eq!(find(16), Some("16x16/apps/app.png".into()));
        assert_eq!(find(48), Some("48x48/apps/app.png".into()));
        assert_eq!(find(32), Some("48x48/apps/app.png".into()));
        assert_eq!(find(150), Some("scalable/apps/app.svg".into()));
        assert_eq!(find(220), Some("256x256/apps/app.png".into()));
        assert_eq!(find(1024), Some("256x256/apps/app.png".into()));
        assert_eq!(find(1), Some("16x16/apps/app.png".into()));
        assert_eq!(find_icon(&bases, &names(&["T"]), "missing", 48), None);
        assert_eq!(find_icon(&bases, &names(&["T"]), "../T/index", 48), None);
        assert_eq!(find_icon(&bases, &names(&["T"]), "", 48), None);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn scaled_folders_count_in_pixels() {
        let base = temp_dir("scale");
        theme(
            &base,
            "T",
            "[Icon Theme]\nDirectories=32x32/apps\nScaledDirectories=16x16@2/apps\n\
             [32x32/apps]\nSize=32\nType=Fixed\n[16x16@2/apps]\nSize=16\nScale=2\nType=Fixed\n",
        );
        write(&base.join("T/16x16@2/apps/app.png"), b"png");
        let found = find_icon(std::slice::from_ref(&base), &names(&["T"]), "app", 32).unwrap();
        assert!(found.ends_with("16x16@2/apps/app.png"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_theme_falls_back_through_its_parents_to_hicolor_and_survives_loops() {
        let home = temp_dir("inherit-home");
        let system = temp_dir("inherit-system");
        theme(
            &home,
            "Child",
            &format!("[Icon Theme]\nInherits=Parent\n{SIZES}"),
        );
        theme(&system, "Child", "[Icon Theme]\nInherits=Ignored\n");
        theme(
            &system,
            "Parent",
            &format!("[Icon Theme]\nInherits=Child,Parent\n{SIZES}"),
        );
        theme(&system, "Ignored", &format!("[Icon Theme]\n{SIZES}"));
        theme(&system, "hicolor", &format!("[Icon Theme]\n{SIZES}"));
        write(&system.join("Parent/48x48/apps/parent.png"), b"png");
        write(&system.join("Ignored/48x48/apps/ignored.png"), b"png");
        write(&system.join("hicolor/16x16/apps/base.png"), b"png");
        write(&system.join("Child/48x48/apps/split.png"), b"png");
        write(&system.join("loose.svg"), b"svg");
        let bases = [home.clone(), system.clone()];
        let find = |name: &str| find_icon(&bases, &names(&["Child"]), name, 48);
        assert_eq!(
            find("parent"),
            Some(system.join("Parent/48x48/apps/parent.png"))
        );
        assert_eq!(find("ignored"), None);
        assert_eq!(
            find("base"),
            Some(system.join("hicolor/16x16/apps/base.png"))
        );
        assert_eq!(
            find("split"),
            Some(system.join("Child/48x48/apps/split.png"))
        );
        assert_eq!(find("loose"), Some(system.join("loose.svg")));
        assert_eq!(
            find_icon(&bases, &names(&["Unknown"]), "base", 48),
            find("base")
        );
        let walked: Vec<String> = chain(&bases, &names(&["Child"]))
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(walked, ["Child", "Parent", "hicolor"]);
        let _ = std::fs::remove_dir_all(home);
        let _ = std::fs::remove_dir_all(system);
    }

    #[test]
    fn an_ubuntu_dark_theme_finds_app_icons_through_yaru_then_hicolor_last() {
        let user = temp_dir("ubuntu-user");
        let system = temp_dir("ubuntu-system");
        theme(
            &system,
            "Yaru-dark",
            "[Icon Theme]\nInherits=Yaru,hicolor\nDirectories=16x16/actions\n\
             [16x16/actions]\nSize=16\nType=Fixed\n",
        );
        theme(
            &system,
            "Yaru",
            &format!("[Icon Theme]\nInherits=hicolor,Humanity\n{SIZES}"),
        );
        theme(&system, "Humanity", &format!("[Icon Theme]\n{SIZES}"));
        theme(&system, "Adwaita", &format!("[Icon Theme]\n{SIZES}"));
        theme(
            &system,
            "hicolor",
            "[Icon Theme]\nDirectories=32x32/apps,48x48/apps,256x256/apps,scalable/apps\n\
             [32x32/apps]\nSize=32\nType=Threshold\n[48x48/apps]\nSize=48\nType=Threshold\n\
             [256x256/apps]\nSize=256\nType=Threshold\n\
             [scalable/apps]\nSize=128\nMinSize=8\nMaxSize=512\nType=Scalable\n",
        );
        write(
            &system.join("Yaru/48x48/apps/org.gnome.Nautilus.png"),
            b"png",
        );
        write(
            &system.join("hicolor/scalable/apps/org.gnome.Nautilus.svg"),
            b"svg",
        );
        write(&system.join("Humanity/48x48/apps/shared.png"), b"png");
        write(&system.join("hicolor/48x48/apps/shared.png"), b"png");
        for dir in ["32x32/apps", "256x256/apps"] {
            write(
                &system
                    .join("hicolor")
                    .join(dir)
                    .join("org.gnome.Ptyxis.png"),
                b"png",
            );
        }
        write(
            &system.join("hicolor/scalable/apps/org.gnome.Ptyxis.svg"),
            b"svg",
        );
        write(&system.join("Adwaita/48x48/apps/adwaita-only.png"), b"png");
        let bases = [user.clone(), system.clone()];
        let dark = names(&["Yaru-dark"]);
        let find = |name: &str, pixels: u32| find_icon(&bases, &dark, name, pixels);
        assert_eq!(
            find("org.gnome.Nautilus", 48),
            Some(system.join("Yaru/48x48/apps/org.gnome.Nautilus.png"))
        );
        assert_eq!(
            find("shared", 48),
            Some(system.join("Humanity/48x48/apps/shared.png")),
            "hicolor comes after every inherited theme"
        );
        assert_eq!(
            find("org.gnome.Ptyxis", 32),
            Some(system.join("hicolor/32x32/apps/org.gnome.Ptyxis.png")),
            "a PNG of the size"
        );
        assert_eq!(
            find("org.gnome.Ptyxis", 64),
            Some(system.join("hicolor/scalable/apps/org.gnome.Ptyxis.svg")),
            "no PNG near 64: the scalable SVG"
        );
        assert_eq!(find("adwaita-only", 48), None);
        assert_eq!(find("missing", 48), None);
        let defaults = names(&["Yaru", "Adwaita"]);
        assert_eq!(
            find_icon(&bases, &defaults, "adwaita-only", 48),
            Some(system.join("Adwaita/48x48/apps/adwaita-only.png"))
        );
        let walked: Vec<String> = chain(&bases, &dark).into_iter().map(|t| t.name).collect();
        assert_eq!(walked, ["Yaru-dark", "Yaru", "Humanity", "hicolor"]);
        let only_hicolor: Vec<String> = chain(&bases, &[]).into_iter().map(|t| t.name).collect();
        assert_eq!(only_hicolor, ["hicolor"]);
        let _ = std::fs::remove_dir_all(user);
        let _ = std::fs::remove_dir_all(system);
    }

    #[cfg(unix)]
    #[test]
    fn a_snap_icon_is_an_absolute_png_through_the_current_link() {
        let root = temp_dir("snap");
        let png = [PNG_SIGNATURE, b"firefox"].concat();
        write(&root.join("firefox/8762/default256.png"), &png);
        std::os::unix::fs::symlink("8762", root.join("firefox/current")).unwrap();
        let icon = root.join("firefox/current/default256.png");
        let file = icon_file(&[], &names(&["Yaru-dark"]), icon.to_str().unwrap(), 48);
        assert_eq!(file.as_deref(), Some(icon.as_path()));
        assert_eq!(icon_png(&icon, 48, |_, _| None), Some(png));
        let gone = root.join("firefox/current/missing.png");
        assert_eq!(icon_file(&[], &[], gone.to_str().unwrap(), 48), None);
        let _ = std::fs::remove_dir_all(root);
    }

    // XDG and Linux paths are Unix paths: `/…` is absolute and `/`-joined only there.
    #[cfg(unix)]
    #[test]
    fn data_dirs_with_trailing_slashes_give_each_icon_folder_once() {
        let env = |name: &str| match name {
            "HOME" => Some("/data/home".to_owned()),
            "XDG_DATA_DIRS" => Some(
                "/usr/share/ubuntu:/usr/share/gnome:/usr/local/share/:/usr/share/:\
                 /var/lib/snapd/desktop:/usr/share"
                    .to_owned(),
            ),
            _ => None,
        };
        let data = super::super::apps::data_dirs(env);
        let bases = base_dirs(Some(Path::new("/data/home")), &data);
        let expected: Vec<PathBuf> = [
            "/data/home/.icons",
            "/data/home/.local/share/icons",
            "/usr/share/ubuntu/icons",
            "/usr/share/gnome/icons",
            "/usr/local/share/icons",
            "/usr/share/icons",
            "/var/lib/snapd/desktop/icons",
            "/usr/share/pixmaps",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(bases, expected);
    }

    // XDG and Linux paths are Unix paths: `/…` is absolute and `/`-joined only there.
    #[cfg(unix)]
    #[test]
    fn an_icon_value_is_a_path_or_a_name_with_its_ending_dropped() {
        let base = temp_dir("value");
        theme(&base, "hicolor", &format!("[Icon Theme]\n{SIZES}"));
        write(&base.join("hicolor/48x48/apps/app.png"), b"png");
        let bases = [base.clone()];
        let file = |icon: &str| icon_file(&bases, &[], icon, 48);
        let absolute = base.join("hicolor/48x48/apps/app.png");
        assert_eq!(file(absolute.to_str().unwrap()), Some(absolute.clone()));
        assert_eq!(file("/data/none/app.png"), None);
        assert_eq!(file("app"), Some(absolute.clone()));
        assert_eq!(file("app.png"), Some(absolute.clone()));
        assert_eq!(file("app.xpm"), Some(absolute));
        assert_eq!(file("apps/app"), None);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn png_passes_as_is_svg_is_rasterised_and_the_rest_is_refused() {
        let base = temp_dir("png");
        let png = [PNG_SIGNATURE, b"rest"].concat();
        write(&base.join("a.png"), &png);
        write(&base.join("b.svg"), b"<svg/>");
        write(&base.join("c.png"), b"not a png");
        write(&base.join("d.xpm"), b"/* XPM */");
        let rasterise =
            |bytes: &[u8], pixels: u32| Some(format!("{}:{pixels}", bytes.len()).into_bytes());
        assert_eq!(icon_png(&base.join("a.png"), 48, rasterise), Some(png));
        assert_eq!(
            icon_png(&base.join("b.svg"), 48, rasterise),
            Some(b"6:48".to_vec())
        );
        assert_eq!(icon_png(&base.join("b.svg"), 48, |_, _| None), None);
        assert_eq!(icon_png(&base.join("c.png"), 48, rasterise), None);
        assert_eq!(icon_png(&base.join("d.xpm"), 48, rasterise), None);
        assert_eq!(icon_png(&base.join("none.png"), 48, rasterise), None);
        let big = std::fs::File::create(base.join("big.png")).unwrap();
        big.set_len(MAX_ICON_BYTES + 1).unwrap();
        assert_eq!(icon_png(&base.join("big.png"), 48, rasterise), None);
        let _ = std::fs::remove_dir_all(base);
    }
}
