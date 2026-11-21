//! Sizes the UI takes from the OS. Linux's default UI font is wider and its shortcut hints are
//! words (`Ctrl+1`) where macOS has glyphs (`⌘1`), so its popover needs more room.

/// The popover's width in points on macOS.
pub const MACOS_PANEL_WIDTH: f32 = 332.0;
/// The popover's width in points on Linux.
pub const LINUX_PANEL_WIDTH: f32 = 380.0;
/// The popover's width in points on Windows.
pub const WINDOWS_PANEL_WIDTH: f32 = 332.0;
/// Every OS's popover width, for checks that must hold on all of them.
pub const PANEL_WIDTHS: [f32; 3] = [MACOS_PANEL_WIDTH, LINUX_PANEL_WIDTH, WINDOWS_PANEL_WIDTH];

/// The popover width of the OS Toolcrab was built for (Linux's on any other Unix).
pub const PANEL_WIDTH: f32 = if cfg!(target_os = "macos") {
    MACOS_PANEL_WIDTH
} else if cfg!(target_os = "windows") {
    WINDOWS_PANEL_WIDTH
} else {
    LINUX_PANEL_WIDTH
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_os_has_its_popover_width_and_only_linux_is_wider() {
        assert_eq!(PANEL_WIDTHS, [332.0, 380.0, 332.0]);
        let expected = if cfg!(target_os = "macos") || cfg!(target_os = "windows") {
            332.0
        } else {
            380.0
        };
        assert_eq!(PANEL_WIDTH, expected);
    }
}
