//! Launch at login on Windows: the value [`ENTRY_NAME`] under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. Task Manager and Settings switch it off in
//! `...\Explorer\StartupApproved\Run`, which is read here and only removed with the value.

use ::windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND};
use ::windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_ROUTINE_FLAGS, REG_SZ,
    RRF_NOEXPAND, RRF_RT_REG_BINARY, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteKeyValueW, RegGetValueW, RegSetValueExW,
};
use ::windows::core::{HSTRING, PCWSTR, w};
use anyhow::{Context, Result};

use super::run_key;
use crate::login_item::{ENTRY_NAME, LoginCommand, LoginEntry};
use crate::os_entry::EntryProgram;

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const APPROVED: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");

/// The command line of the value; `None` when there is none.
fn command_line() -> Result<Option<String>> {
    let text = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    let Some(bytes) = value(RUN, &HSTRING::from(ENTRY_NAME), text)? else {
        return Ok(None);
    };
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .take_while(|&unit| unit != 0)
        .collect();
    Ok(Some(String::from_utf16_lossy(&units)))
}

pub(crate) fn read_program() -> Result<Option<EntryProgram>> {
    Ok(command_line()?.as_deref().map(run_key::program))
}

pub(crate) fn read() -> Result<Option<LoginEntry>> {
    let Some(line) = command_line()? else {
        return Ok(None);
    };
    let record = value(APPROVED, &HSTRING::from(ENTRY_NAME), RRF_RT_REG_BINARY)?;
    Ok(Some(LoginEntry {
        command: run_key::parse_command_line(&line),
        enabled: record
            .as_deref()
            .and_then(run_key::approved)
            .unwrap_or(true),
    }))
}

pub(crate) fn write(command: &LoginCommand) -> Result<()> {
    let line = run_key::command_line(command)?;
    let data: Vec<u8> = line
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let key = RunKey::open()?;
    // SAFETY: `key.0` is open for setting values; the name and `data` outlive the call.
    unsafe {
        RegSetValueExW(
            key.0,
            &HSTRING::from(ENTRY_NAME),
            None,
            REG_SZ,
            Some(data.as_slice()),
        )
    }
    .ok()
    .context("cannot write the Run value")
}

/// Removes the value and its `StartupApproved` record, so a stale "switched off" record never
/// shadows a later write. The value goes last, so after a failure it is still there to be removed
/// by another try.
pub(crate) fn remove() -> Result<()> {
    delete(APPROVED).context("cannot remove the Startup apps record")?;
    delete(RUN).context("cannot remove the Run value")
}

/// Deletes the value [`ENTRY_NAME`] of `HKCU\<subkey>`; none there is no error.
fn delete(subkey: PCWSTR) -> Result<()> {
    // SAFETY: `subkey` is a NUL-terminated constant and the name outlives the call.
    let status =
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, subkey, &HSTRING::from(ENTRY_NAME)) };
    if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
        return Ok(());
    }
    Ok(status.ok()?)
}

/// The data of the value `name` of `HKCU\<subkey>` of a type `flags` allows; `None` when the key
/// or the value is not there.
fn value(subkey: PCWSTR, name: &HSTRING, flags: REG_ROUTINE_FLAGS) -> Result<Option<Vec<u8>>> {
    let mut size = 0u32;
    loop {
        let mut data = vec![0u8; size as usize];
        let buffer = (!data.is_empty()).then(|| data.as_mut_ptr().cast::<core::ffi::c_void>());
        // SAFETY: `buffer`, when given, has room for `size` bytes, which the call never passes;
        // the strings outlive the call.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey,
                name,
                flags,
                None,
                buffer,
                Some(&raw mut size),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status == ERROR_MORE_DATA || (buffer.is_none() && size > 0 && status.is_ok()) {
            continue;
        }
        status.ok().context("cannot read a startup value")?;
        data.truncate(size as usize);
        return Ok(Some(data));
    }
}

/// The open `Run` key, created when missing; dropping it closes it.
struct RunKey(HKEY);

impl RunKey {
    fn open() -> Result<Self> {
        let mut key = HKEY::default();
        // SAFETY: `RUN` is a NUL-terminated constant, no class or security attributes are
        // passed, and `key` receives the handle.
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &raw mut key,
                None,
            )
        }
        .ok()
        .context("cannot open the Run key")?;
        Ok(Self(key))
    }
}

impl Drop for RunKey {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by `open` and is closed only here.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}
