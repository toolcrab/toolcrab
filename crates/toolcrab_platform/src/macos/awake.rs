//! Keeping the Mac awake: a `caffeinate -di -w <our pid>` child keeps the display and the
//! system awake and ends by itself when Toolcrab ends (`-w`), even after a crash.

use std::process::Command;

use anyhow::Result;

use crate::{AwakeGuard, ChildGuard};

pub(crate) fn keep_awake() -> Result<Box<dyn AwakeGuard>> {
    let child = Command::new("/usr/bin/caffeinate")
        .arg("-di")
        .arg("-w")
        .arg(std::process::id().to_string())
        .spawn()?;
    Ok(Box::new(ChildGuard::new(child)))
}
