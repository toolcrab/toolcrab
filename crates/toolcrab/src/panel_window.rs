//! The windows of the panels that take the keyboard (the popover, the launcher window): how
//! they open and close.

use gpui::prelude::*;
use gpui::{
    App, Bounds, Div, Entity, Render, WeakEntity, Window, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, div, point, px, size,
};
use gpui_component::{ActiveTheme, Root};
use toolcrab_platform::{PanelWindow, ScreenRect};
use toolcrab_ui::glass::{self, Place};

/// An open panel, kept so a later request can close or change it. It may already be closed by
/// losing focus.
pub(crate) struct OpenPanel<V> {
    pub(crate) window: WindowHandle<Root>,
    /// Weak, so the view goes when the window closes.
    pub(crate) view: WeakEntity<V>,
}

impl<V: Render> OpenPanel<V> {
    /// Opens a window at `frame` (global points) that takes the keyboard and does not bring the
    /// main window forward, with the view `build` makes. `name` is what the log calls it.
    pub(crate) fn open(
        name: &str,
        frame: ScreenRect,
        cx: &mut App,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
    ) -> anyhow::Result<Self> {
        let look = glass::look(Place::Filled);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(frame.x as f32), px(frame.y as f32)),
                size(px(frame.width as f32), px(frame.height as f32)),
            ))),
            titlebar: None,
            kind: window_kind(toolcrab_platform::panel_window()),
            focus: true,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            app_id: Some(crate::APP_ID.into()),
            window_background: look.window,
            ..Default::default()
        };
        let mut created = None;
        let window = cx.open_window(options, |window, cx| {
            let view = build(window, cx);
            created = Some(view.clone());
            cx.new(|cx| {
                toolcrab_ui::paste::report_focus(window, cx);
                let root = Root::new(view, window, cx);
                if look.glass {
                    root.bg(gpui::transparent_black())
                } else {
                    root
                }
            })
        })?;
        let view = created.ok_or_else(|| anyhow::anyhow!("the {name} view was not created"))?;
        let finished = window.update(cx, |_, window, _| {
            toolcrab_platform::finish_panel(window, frame)
        })?;
        if let Err(error) = finished {
            log::warn!("the {name} is not finished as a panel: {error:#}");
        }
        Ok(Self {
            window,
            view: view.downgrade(),
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.view.upgrade().is_some()
    }

    /// Closes the window; false when it was closed already.
    pub(crate) fn close(self, cx: &mut App) -> bool {
        self.window
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    }
}

/// The GPUI window kind for the backend's `PanelWindow`.
fn window_kind(panel: PanelWindow) -> WindowKind {
    match panel {
        PanelWindow::PopUp => WindowKind::PopUp,
        PanelWindow::Managed => WindowKind::Normal,
    }
}

/// The panel's own edge where the system draws none. An overlay, so the content keeps its size.
pub(crate) fn edge(cx: &App) -> Option<Div> {
    (!toolcrab_platform::SYSTEM_FRAMES_PANELS).then(|| {
        div()
            .absolute()
            .inset_0()
            .border_1()
            .border_color(cx.theme().border)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_panel_window_is_created_as_its_gpui_kind() {
        assert_eq!(window_kind(PanelWindow::PopUp), WindowKind::PopUp);
        assert_eq!(window_kind(PanelWindow::Managed), WindowKind::Normal);
    }
}
