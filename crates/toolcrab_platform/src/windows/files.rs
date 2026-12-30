//! Opening and showing files: the shell's "open" opens a file in its default app and a folder in
//! Explorer; `SHOpenFolderAndSelectItems` shows files selected in an Explorer window per folder.
//! Both run on a shell thread of their own ([`super::on_shell_thread`]).

use std::path::{Path, PathBuf};

use ::windows::Win32::UI::Shell::Common::ITEMIDLIST;
use ::windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
use ::windows::core::HSTRING;
use anyhow::{Result, ensure};

/// Opens `path`: a file in its default app, a folder in Explorer.
pub(crate) fn open(path: &Path) -> Result<()> {
    let target = HSTRING::from(path.as_os_str());
    super::on_shell_thread(&path.display().to_string(), move || {
        super::shell_open(target)
    })
}

/// Shows `paths` selected, one Explorer window per folder; a root opens as itself.
pub(crate) fn reveal(paths: &[PathBuf]) -> Result<()> {
    ensure!(!paths.is_empty(), "no files to show");
    let paths = paths.to_vec();
    super::on_shell_thread("the files", move || {
        for root in paths.iter().filter(|path| path.parent().is_none()) {
            super::shell_open(HSTRING::from(root.as_os_str()))?;
        }
        for (folder, items) in crate::files_by_folder(&paths) {
            select(folder, &items)?;
        }
        Ok(())
    })
}

/// Selects `items` in an Explorer window on `folder`.
fn select(folder: &Path, items: &[&Path]) -> Result<()> {
    let folder_id = Pidl::of(folder)?;
    let item_ids = items
        .iter()
        .map(|item| Pidl::of(item))
        .collect::<Result<Vec<_>>>()?;
    let raw: Vec<*const ITEMIDLIST> = item_ids.iter().map(|id| id.0.cast_const()).collect();
    // SAFETY: every id is a live item id list owned by a `Pidl` alive across the call.
    unsafe { SHOpenFolderAndSelectItems(folder_id.0, Some(&raw), 0) }.map_err(|error| {
        let what = format!("could not show {}", folder.display());
        super::ShellError { what, error }.into()
    })
}

/// A shell item id list, freed when dropped.
struct Pidl(*mut ITEMIDLIST);

impl Pidl {
    fn of(path: &Path) -> Result<Self> {
        // SAFETY: the string is NUL-terminated and outlives the call, which copies it.
        let id = unsafe { ILCreateFromPathW(&HSTRING::from(path.as_os_str())) };
        ensure!(!id.is_null(), "{} cannot be shown", path.display());
        Ok(Pidl(id))
    }
}

impl Drop for Pidl {
    fn drop(&mut self) {
        // SAFETY: `ILCreateFromPathW` allocated it; it is freed once.
        unsafe { ILFree(Some(self.0.cast_const())) };
    }
}
