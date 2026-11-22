//! The console window of a GUI start on Windows. `toolcrab.exe` is a console program (it is the
//! CLI too), so a start from Explorer or the `Run` value gets a console of its own, and closing
//! it would end the app; a start from a terminal shares the terminal's.

/// Whether a start lets go of its console: a GUI start (`gui_start`) whose console holds no
/// other process (`console_processes`, as `GetConsoleProcessList` counts them; 0 without one).
pub fn detaches(gui_start: bool, console_processes: u32) -> bool {
    gui_start && console_processes == 1
}

/// Lets go of the console when `detaches` says so; the std handles are cleared with it, so a
/// later write to stderr goes nowhere instead of to a closed (or reused) handle.
#[cfg(target_os = "windows")]
pub(crate) fn leave_own(gui_start: bool) {
    use ::windows::Win32::Foundation::HANDLE;
    use ::windows::Win32::System::Console::{
        FreeConsole, GetConsoleProcessList, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        SetStdHandle,
    };
    let mut processes = [0u32; 2];
    // SAFETY: the call writes at most `processes.len()` ids into the array it is given.
    let count = unsafe { GetConsoleProcessList(&mut processes) };
    if !detaches(gui_start, count) {
        return;
    }
    // SAFETY: plain calls without pointers; nothing in this process holds the console's
    // handles across them (std looks its handles up again each time it locks stderr).
    unsafe {
        if FreeConsole().is_err() {
            return;
        }
        for handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let _ = SetStdHandle(handle, HANDLE::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_gui_start_alone_in_its_console_lets_go_of_it() {
        let cases = [
            (true, 1, true),
            (true, 0, false),
            (true, 2, false),
            (true, 3, false),
            (true, u32::MAX, false),
            (false, 1, false),
            (false, 0, false),
            (false, 2, false),
        ];
        for (gui_start, processes, detach) in cases {
            assert_eq!(
                detaches(gui_start, processes),
                detach,
                "{gui_start} {processes}"
            );
        }
    }
}
