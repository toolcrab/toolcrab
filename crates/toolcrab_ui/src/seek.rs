//! A line one clicks to go to a place in it (a recording, a text read aloud): it measures
//! itself as laid out and reports a click as the x from its own left edge and its width; each
//! user maps those to its own place.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Div, ElementId, MouseButton, Stateful, Window, canvas, div};

use crate::clicks::OnEachPress;

/// The track's left edge in the window and its width, in points, as last laid out; the width is
/// 0 until then.
#[derive(Clone, Default)]
pub struct SeekTrack(Rc<Cell<(f32, f32)>>);

impl SeekTrack {
    /// The width as last laid out, 0 before the first layout.
    pub fn width(&self) -> f32 {
        self.0.get().1
    }

    /// The track, element `id`: a relative flex row centred on the cross axis, for the caller to
    /// size and fill. When `seekable`, a left mouse-down calls `on_x(x, width, window, cx)` with
    /// `x` from the track's left edge. A changed width draws the window again, so content that
    /// depends on [`SeekTrack::width`] follows.
    pub fn element(
        &self,
        id: impl Into<ElementId>,
        seekable: bool,
        on_x: impl Fn(f32, f32, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let measured = self.0.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let (left, width) = (f32::from(bounds.origin.x), f32::from(bounds.size.width));
                let (_, was) = measured.replace((left, width));
                if (width - was).abs() > 0.5 {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let bounds = self.0.clone();
        div()
            .id(id)
            .relative()
            .flex()
            .items_center()
            .child(measure)
            .when(seekable, |track| {
                track.cursor_pointer().on_each_press(
                    Some(MouseButton::Left),
                    move |event, window, cx| {
                        let (left, width) = bounds.get();
                        on_x(f32::from(event.position.x) - left, width, window, cx);
                    },
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::{
        Context, Modifiers, MouseButton, Render, TestAppContext, VisualTestContext, point, px,
    };

    use super::*;

    /// A track 200 points wide, 100 points from the window's left edge.
    struct Page {
        track: SeekTrack,
        clicks: Rc<RefCell<Vec<(f32, f32)>>>,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            div().size_full().pl(px(100.)).child(
                self.track
                    .element("track", true, move |x, width, _, _| {
                        clicks.borrow_mut().push((x, width))
                    })
                    .w(px(200.))
                    .h(px(30.)),
            )
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn a_click_reports_x_from_the_tracks_own_left_edge_and_its_width(cx: &mut TestAppContext) {
        let track = SeekTrack::default();
        assert_eq!(track.width(), 0.0, "nothing guessed before the layout");
        let clicks: Rc<RefCell<Vec<(f32, f32)>>> = Rc::default();
        let (_, cx) = cx.add_window_view({
            let (track, clicks) = (track.clone(), clicks.clone());
            move |_, _| Page { track, clicks }
        });
        draw(cx);
        assert_eq!(track.width(), 200.0);
        for x in [100.0, 150.0, 299.0] {
            cx.simulate_mouse_down(point(px(x), px(10.)), MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(point(px(x), px(10.)), MouseButton::Left, Modifiers::none());
        }
        assert_eq!(
            *clicks.borrow(),
            [(0.0, 200.0), (50.0, 200.0), (199.0, 200.0)],
            "the start, the middle, the last point"
        );
        cx.simulate_mouse_down(
            point(px(50.), px(10.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert_eq!(clicks.borrow().len(), 3, "left of the track: no seek");
    }
}
