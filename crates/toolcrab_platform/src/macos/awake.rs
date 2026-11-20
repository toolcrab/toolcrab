//! Keeping the Mac awake: a `caffeinate -di -w <our pid>` child keeps the display and the
//! system awake and ends by itself when Toolcrab ends (`-w`), even after a crash.

use std::process::{Child, Command};

use anyhow::Result;

use crate::AwakeGuard;

pub(crate) fn keep_awake() -> Result<Box<dyn AwakeGuard>> {
    let child = Command::new("/usr/bin/caffeinate")
        .arg("-di")
        .arg("-w")
        .arg(std::process::id().to_string())
        .spawn()?;
    Ok(Box::new(Caffeinate(child)))
}

/// The `caffeinate` this app started; `end` kills exactly this pid and waits for it.
struct Caffeinate(Child);

impl AwakeGuard for Caffeinate {
    fn has_ended(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }

    fn end(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
