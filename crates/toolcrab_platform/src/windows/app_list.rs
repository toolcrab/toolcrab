//! The installed apps and starting one: the entries of the shell's virtual folder
//! `shell:AppsFolder`, which holds what the Start menu lists (Win32 shortcuts and packaged apps
//! alike), each named by its AppUserModelID. Every shell call runs on a thread of its own
//! (`on_shell_thread_within`). The rules live in `app_list_model`.

use std::path::Path;
use std::time::Duration;

use ::windows::Win32::Foundation::SIZE;
use ::windows::Win32::Storage::EnhancedStorage::PKEY_Link_TargetParsingPath;
use ::windows::Win32::Storage::FileSystem::GetDriveTypeW;
use ::windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, CoAllowSetForegroundWindow, CoCreateInstance, IBindCtx,
};
use ::windows::Win32::System::WindowsProgramming::DRIVE_REMOTE;
use ::windows::Win32::UI::Shell::{
    AO_NOERRORUI, ApplicationActivationManager, BHID_EnumItems, FOLDERID_AppsFolder,
    IApplicationActivationManager, IEnumShellItems, IShellItem, IShellItem2,
    IShellItemImageFactory, KF_FLAG_DONT_VERIFY, SHCreateItemInKnownFolder, SHGetKnownFolderItem,
    SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY,
};
use ::windows::core::{HSTRING, Interface, Owned, PCWSTR};
use anyhow::{Context, Result};

use super::app_list_model::{self, Entry, drive, entry_name};
use super::formats::Bgra;
use super::{apps, audio, on_shell_thread_within, shell_open};
use crate::{AppId, AppListing, InstalledApp};

/// How long the whole list may take; the first read after a sign-in is the slow one.
const LIST_WAIT: Duration = Duration::from_secs(30);
/// How long a start may take before it goes on unwatched, and one entry's icon at most.
const ENTRY_WAIT: Duration = Duration::from_secs(10);

/// The apps of the Start menu, as found: an id may repeat. Its web links, documents, folders and
/// Inno Setup uninstallers are left out (`app_list_model::listing`).
pub(crate) fn installed_apps() -> Result<Vec<AppListing>> {
    on_shell_thread_within("the list of apps", LIST_WAIT, entries)?
        .context("Windows did not list the apps in time")
}

/// The Start menu entry `app` names: its name and its icon about `pixels` wide; `None` for
/// another kind of id or an entry that is not there.
pub(super) fn installed_app(app: &AppId, pixels: u32) -> Option<InstalledApp> {
    let entry = entry_name(app)?.to_owned();
    let (name, icon) = on_shell_thread_within("an app's icon", ENTRY_WAIT, move || {
        let item = item(&entry)?;
        let name = text(&item, SIGDN_NORMALDISPLAY).context("the app has no name")?;
        Ok((name, icon(&item, pixels)))
    })
    .ok()??;
    Some(InstalledApp {
        name,
        icon_png: icon.as_ref().and_then(apps::png),
    })
}

/// Starts the Start menu entry `app` names; a running packaged app comes to the front.
pub(crate) fn launch_app(app: &AppId) -> Result<()> {
    let entry = entry_name(app)
        .with_context(|| format!("{app} is not a Start menu app"))?
        .to_owned();
    let started = on_shell_thread_within(&entry.clone(), ENTRY_WAIT, move || start(&entry))?;
    if started.is_none() {
        log::warn!("{app} is still starting after {ENTRY_WAIT:?}");
    }
    Ok(())
}

/// Every app in the folder, on this thread, which has COM.
fn entries() -> Result<Vec<AppListing>> {
    // SAFETY: the folder id is a live constant; no token means the current user.
    let folder: IShellItem =
        unsafe { SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DONT_VERIFY, None) }
            .context("opening the apps folder")?;
    // SAFETY: a live item; the handler id is a live constant.
    let items: IEnumShellItems =
        unsafe { folder.BindToHandler(None::<&IBindCtx>, &BHID_EnumItems) }
            .context("listing the apps folder")?;
    let mut apps = Vec::new();
    loop {
        let mut next = [None];
        // SAFETY: the call writes at most the one item asked for; for one item the count may be
        // left out.
        unsafe { items.Next(&mut next, None) }.context("reading the apps folder")?;
        let [Some(item)] = next else {
            return Ok(apps);
        };
        apps.extend(facts(&item).and_then(app_list_model::listing));
    }
}

/// What the shell knows about `item`; `None` when it has no name.
fn facts(item: &IShellItem) -> Option<Entry> {
    let target = target(item);
    Some(Entry {
        name: text(item, SIGDN_NORMALDISPLAY)?,
        parsing_name: text(item, SIGDN_PARENTRELATIVEPARSING)?,
        is_folder: target.as_deref().is_some_and(is_folder),
        target,
    })
}

/// What the shortcut behind `item` points to; a packaged app has none.
fn target(item: &IShellItem) -> Option<String> {
    let item: IShellItem2 = item.cast().ok()?;
    // SAFETY: a live item and a live constant; the string it returns is taken (and freed) at once.
    audio::take(unsafe { item.GetString(&PKEY_Link_TargetParsingPath) }.ok()?)
}

/// Whether `target` is a folder on a drive of this PC. Asked of the disk: the entries of the apps
/// folder never have `SFGAO_FOLDER`. A network drive is not asked, as one that is away would hold
/// up the whole list.
fn is_folder(target: &str) -> bool {
    drive(target).is_some_and(|drive| {
        // SAFETY: the string outlives the call.
        let kind = unsafe { GetDriveTypeW(&HSTRING::from(drive)) };
        kind != DRIVE_REMOTE && Path::new(target).is_dir()
    })
}

/// The folder's entry with the parsing name `entry`; an error when there is none.
fn item(entry: &str) -> Result<IShellItem> {
    // SAFETY: the folder id is a live constant and the string outlives the call.
    unsafe {
        SHCreateItemInKnownFolder(
            &FOLDERID_AppsFolder,
            KF_FLAG_DONT_VERIFY,
            &HSTRING::from(entry),
        )
    }
    .with_context(|| format!("{entry} is not installed"))
}

/// The name of `item` in `form`.
fn text(item: &IShellItem, form: SIGDN) -> Option<String> {
    // SAFETY: a live item; the string it returns is taken (and freed) at once.
    audio::take(unsafe { item.GetDisplayName(form) }.ok()?)
}

/// The icon of `item`, `pixels` wide (the system scales the nearest size it has).
fn icon(item: &IShellItem, pixels: u32) -> Option<Bgra> {
    let side = pixels.clamp(1, apps::MAX_ICON_SIDE) as i32;
    let images: IShellItemImageFactory = item.cast().ok()?;
    // SAFETY: a live item; the bitmap is the caller's and `Owned` deletes it once.
    let bitmap = unsafe {
        Owned::new(
            images
                .GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY)
                .ok()?,
        )
    };
    let mut image = apps::bitmap_pixels(*bitmap, None)?;
    app_list_model::straighten_alpha(&mut image.pixels);
    Some(image)
}

/// Starts `entry` on this thread, which has COM: by activation, which only packaged apps are
/// sure to support, else by the shell's "open".
fn start(entry: &str) -> Result<()> {
    item(entry)?;
    match activate(entry) {
        Err(error) if app_list_model::shell_starts_after(error.code().0) => {
            shell_open(format!(r"shell:AppsFolder\{entry}"))
        }
        _ => Ok(()),
    }
}

fn activate(entry: &str) -> ::windows::core::Result<()> {
    // SAFETY: COM is initialised on this thread; the string outlives the calls.
    unsafe {
        let manager: IApplicationActivationManager =
            CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)?;
        // The app starts from another process, which may bring it to the front only if allowed.
        let _ = CoAllowSetForegroundWindow(&manager, None);
        manager
            .ActivateApplication(&HSTRING::from(entry), PCWSTR::null(), AO_NOERRORUI)
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppIdKind;

    /// The Settings app: packaged, and part of every Windows 10 and 11.
    const SETTINGS: &str =
        "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel";
    /// File Explorer: a Win32 app with an AppUserModelID.
    const EXPLORER: &str = "Microsoft.Windows.Explorer";

    fn aumid(value: &str) -> AppId {
        AppId::new(AppIdKind::Aumid, value)
    }

    #[test]
    fn an_app_that_is_not_installed_or_not_an_aumid_does_not_start_and_has_no_icon() {
        for app in [
            aumid("Toolcrab.Test.NotInstalled"),
            aumid("Toolcrab.Test_0000000000000!NotInstalled"),
            aumid(""),
            AppId::new(AppIdKind::Desktop, EXPLORER),
            AppId::bundle(EXPLORER),
            AppId::new(AppIdKind::Exe, r"c:\windows\explorer.exe"),
        ] {
            let error = crate::launch_app(&app).unwrap_err();
            assert!(!crate::is_unsupported(&error), "{app}: {error}");
            assert_eq!(crate::installed_app(&app, 32), None, "{app}");
        }
    }

    #[test]
    fn only_a_folder_on_a_drive_of_this_pc_is_a_folder() {
        let exe = std::env::current_exe().unwrap();
        let folder = exe.parent().unwrap().to_str().unwrap();
        assert!(is_folder(folder));
        assert!(is_folder(&format!(r"{folder}\")));
        assert!(!is_folder(exe.to_str().unwrap()));
        assert!(!is_folder(&format!(r"{folder}\not there")));
        for target in ["", ".", r"\\localhost\c$", "https://example.com"] {
            assert!(!is_folder(target), "{target}");
        }
    }

    #[test]
    #[ignore = "reads this PC's Start menu"]
    fn the_apps_of_this_pc_are_listed_with_their_icons() {
        let started = std::time::Instant::now();
        let apps = crate::installed_apps().unwrap();
        println!("{} apps in {:?}", apps.len(), started.elapsed());
        for app in &apps {
            let found = crate::installed_app(&app.id, 48);
            let icon = found
                .as_ref()
                .and_then(|found| found.icon_png.as_ref())
                .map(Vec::len);
            println!("{} | {} | icon bytes: {icon:?}", app.id, app.name);
            assert_eq!(
                found.map(|found| found.name.trim().to_string()).as_ref(),
                Some(&app.name),
                "{} is found by its id",
                app.id
            );
        }
        let settings = aumid(SETTINGS);
        assert!(apps.iter().any(|app| app.id == settings));
        assert!(
            crate::installed_app(&settings, 48)
                .unwrap()
                .icon_png
                .is_some()
        );
    }

    #[test]
    #[ignore = "opens Settings and File Explorer"]
    fn a_packaged_and_a_win32_app_start() {
        for app in [SETTINGS, EXPLORER] {
            crate::launch_app(&aumid(app)).unwrap();
        }
    }
}
