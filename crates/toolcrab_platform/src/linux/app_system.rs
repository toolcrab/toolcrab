//! The system side of [`super::apps`] and [`super::icon_theme`]: `/proc`, the environment's data
//! folders, the cached desktop-entry index, the icon theme name and SVG rasterising.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use super::apps::{self, DesktopEntry, Index, Locale};
use super::icon_theme;
use super::procfs::Dir;
use crate::{AppGroup, AppId, AppIdKind, AppInfo, InstalledApp, Pid};

/// How long the index is trusted before its folders' modification times are compared again.
const INDEX_CHECK: Duration = Duration::from_secs(5);
/// How long the icon theme names are trusted.
const THEME_CHECK: Duration = Duration::from_secs(60);
const PORTAL_TIMEOUT: Duration = Duration::from_millis(500);
/// The largest side an SVG is rasterised at.
const MAX_SVG_PIXELS: u32 = 1024;

fn proc() -> Dir {
    Dir(PathBuf::from("/proc"))
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn data_dirs() -> Vec<PathBuf> {
    apps::data_dirs(env)
}

struct Cached {
    index: Arc<Index>,
    stamp: Vec<(PathBuf, Option<SystemTime>)>,
    checked: Instant,
}

fn modified(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).and_then(|meta| meta.modified()).ok()
}

/// The program's canonical path: a path as is, a bare name through `PATH`.
fn resolve(program: &str) -> Option<String> {
    let path = if program.contains('/') {
        PathBuf::from(program)
    } else {
        let search = env("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
        search
            .split(':')
            .filter(|dir| dir.starts_with('/'))
            .map(|dir| Path::new(dir).join(program))
            .find(|path| path.is_file())?
    };
    let canonical = std::fs::canonicalize(path).ok()?;
    Some(canonical.to_string_lossy().into_owned())
}

/// The index, rebuilt when an `applications` folder (or one below it) was created, removed or
/// changed since the last build; checked at most every [`INDEX_CHECK`].
pub(super) fn index() -> Arc<Index> {
    static CACHE: Mutex<Option<Cached>> = Mutex::new(None);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let roots: Vec<PathBuf> = data_dirs()
        .into_iter()
        .map(|dir| dir.join("applications"))
        .collect();
    if let Some(cached) = cache.as_mut() {
        if cached.checked.elapsed() < INDEX_CHECK {
            return cached.index.clone();
        }
        let same_roots = roots
            .iter()
            .all(|root| cached.stamp.iter().any(|(dir, _)| dir == root) || !root.is_dir());
        let unchanged = cached
            .stamp
            .iter()
            .all(|(dir, time)| modified(dir) == *time);
        cached.checked = Instant::now();
        if same_roots && unchanged {
            return cached.index.clone();
        }
    }
    let (files, visited) = apps::scan(&roots);
    let index = Arc::new(Index::build(
        &files,
        &Locale::from_env(env),
        |path| std::fs::read(path).ok(),
        resolve,
    ));
    *cache = Some(Cached {
        index: index.clone(),
        stamp: visited
            .into_iter()
            .map(|dir| {
                let time = modified(&dir);
                (dir, time)
            })
            .collect(),
        checked: Instant::now(),
    });
    index
}

pub(crate) fn owning_app(pid: Pid) -> Option<AppInfo> {
    apps::owning_app(&proc(), &index(), pid)
}

pub(crate) fn desktop_entry(identity: &str) -> Option<DesktopEntry> {
    index().find(identity).cloned()
}

pub(crate) fn running_apps() -> Vec<AppInfo> {
    apps::running_apps(&proc(), &index(), crate::unix::current_uid())
}

pub(crate) fn installed_app(app: &AppId, pixels: u32) -> Option<InstalledApp> {
    if app.kind != AppIdKind::Desktop {
        return None;
    }
    let index = index();
    let entry = index.get(&app.value)?;
    Some(InstalledApp {
        name: entry.name.clone(),
        icon_png: entry
            .icon
            .as_deref()
            .and_then(|icon| icon_png(icon, pixels)),
    })
}

pub(crate) fn app_icon_png(pid: Pid, pixels: u32) -> Option<Vec<u8>> {
    let index = index();
    let app = apps::app_at(&proc(), &index, pid)?;
    let entry = index.get(&app.app_id?.value)?;
    icon_png(entry.icon.as_deref()?, pixels)
}

pub(crate) fn app_group(pid: Pid) -> Option<AppGroup> {
    apps::app_group(&proc(), &index(), pid)
}

fn icon_png(icon: &str, pixels: u32) -> Option<Vec<u8>> {
    let home = crate::dirs::absolute(&env, "HOME");
    let bases = icon_theme::base_dirs(home.as_deref(), &data_dirs());
    let path = icon_theme::icon_file(&bases, &themes(), icon, pixels)?;
    icon_theme::icon_png(&path, pixels, svg_png)
}

/// The icon themes searched ([`icon_theme::configured_themes`]), read at most every
/// [`THEME_CHECK`].
fn themes() -> Vec<String> {
    static CACHE: Mutex<Option<(Vec<String>, Instant)>> = Mutex::new(None);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((names, read)) = cache.as_ref()
        && read.elapsed() < THEME_CHECK
    {
        return names.clone();
    }
    let config = crate::dirs::absolute(&env, "XDG_CONFIG_HOME")
        .or_else(|| crate::dirs::absolute(&env, "HOME").map(|home| home.join(".config")));
    let portal = super::tray::within(PORTAL_TIMEOUT, portal_icon_theme).flatten();
    let names = icon_theme::configured_themes(
        portal,
        |file| std::fs::read_to_string(config.as_ref()?.join(file)).ok(),
        env("XDG_CURRENT_DESKTOP").as_deref(),
    );
    *cache = Some((names.clone(), Instant::now()));
    names
}

/// `org.gnome.desktop.interface icon-theme` through the portal's Settings.
fn portal_icon_theme() -> Option<String> {
    let connection = zbus::blocking::Connection::session().ok()?;
    let args = ("org.gnome.desktop.interface", "icon-theme");
    ["ReadOne", "Read"].into_iter().find_map(|method| {
        let reply = connection
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.Settings"),
                method,
                &args,
            )
            .ok()?;
        let value: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
        string_in(&value)
    })
}

/// The string in a value, through the variant `Read` wraps it in.
fn string_in(value: &zbus::zvariant::Value<'_>) -> Option<String> {
    match value {
        zbus::zvariant::Value::Str(text) => Some(text.to_string()),
        zbus::zvariant::Value::Value(inner) => string_in(inner),
        _ => None,
    }
}

/// `svg` rendered as PNG `pixels` wide and high, its aspect kept and centred.
fn svg_png(svg: &[u8], pixels: u32) -> Option<Vec<u8>> {
    use resvg::{tiny_skia, usvg};
    let side = pixels.clamp(1, MAX_SVG_PIXELS);
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale = side as f32 / size.width().max(size.height());
    let (dx, dy) = (
        (side as f32 - size.width() * scale) / 2.0,
        (side as f32 - size.height() * scale) / 2.0,
    );
    let mut pixmap = tiny_skia::Pixmap::new(side, side)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale).post_translate(dx, dy),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_svg_renders_as_a_square_png_of_the_asked_size() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
            <rect width="20" height="10" fill="red"/></svg>"#;
        let png = svg_png(svg, 32).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
        assert_eq!((side(16), side(20)), (32, 32));
        let clamped = svg_png(svg, 100_000).unwrap();
        let clamped_side = u32::from_be_bytes(clamped[16..20].try_into().unwrap());
        assert_eq!(clamped_side, MAX_SVG_PIXELS);
        assert_eq!(svg_png(b"<not svg", 32), None);
        assert_eq!(svg_png(b"", 32), None);
    }

    #[test]
    fn string_values_are_found_through_variants() {
        use zbus::zvariant::Value;
        let wrapped = Value::Value(Box::new(Value::Str("Theme".into())));
        assert_eq!(string_in(&wrapped).as_deref(), Some("Theme"));
        assert_eq!(string_in(&Value::U32(1)), None);
    }
}
