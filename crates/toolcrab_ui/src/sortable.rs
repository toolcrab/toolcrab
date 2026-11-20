//! Reorder by drag (and by ⌥⇧ + arrow keys) for tabs, quick-strip items, monitor cards and
//! mixer rows. `reorder`, `move_by` and `merge_subset` are pure; `Sortable` attaches the drag,
//! the drop zones and the keys to elements.
//!
//! While any drag runs, every sortable item is covered by two drop zones (its halves). They
//! take the hover, so the item under the pointer never sees the release as a click, and the
//! hovered half shows an insertion line on its outer edge.

use std::rc::Rc;

use gpui::CursorStyle;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Axis, Context, FocusHandle, KeyBinding, SharedString, Window, actions, div,
    px, relative,
};
use gpui_component::{ActiveTheme, Icon};

use crate::{Lucide, tokens};

/// The grip icon's size.
pub const GRIP_SIZE: f32 = 12.0;
/// The tooltip of a draggable item: `tooltip` and how to reorder it.
pub fn with_drag_hint(tooltip: &str) -> String {
    crate::t!("ui.sortable.with_drag_hint", tooltip = tooltip)
}

/// Which side of the target the dragged item goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Before,
    After,
}

/// `ids` with `dragged` moved to `side` of `target`; `None` when nothing changes (a drop on
/// itself, the same place, or an id that is not in the list).
pub fn reorder<T: PartialEq + Clone>(
    ids: &[T],
    dragged: &T,
    target: &T,
    side: Side,
) -> Option<Vec<T>> {
    if dragged == target || !ids.contains(dragged) || !ids.contains(target) {
        return None;
    }
    let mut order: Vec<T> = ids.iter().filter(|id| *id != dragged).cloned().collect();
    let at = order.iter().position(|id| id == target)?;
    let at = if side == Side::After { at + 1 } else { at };
    order.insert(at, dragged.clone());
    (order != ids).then_some(order)
}

/// `ids` with `item` moved `delta` places (negative: earlier), stopping at the ends; `None`
/// when it does not move.
pub fn move_by<T: PartialEq + Clone>(ids: &[T], item: &T, delta: isize) -> Option<Vec<T>> {
    let from = ids.iter().position(|id| id == item)?;
    let to = (from as isize + delta).clamp(0, ids.len() as isize - 1) as usize;
    if to == from {
        return None;
    }
    let mut order = ids.to_vec();
    let moved = order.remove(from);
    order.insert(to, moved);
    Some(order)
}

/// `full` with the items of `reordered` (a subset of it, such as the shown tabs) put in their
/// new order, in the places the subset held; the other items stay where they were. Items of
/// `reordered` that are not in `full` go at the end.
pub fn merge_subset<T: PartialEq + Clone>(full: &[T], reordered: &[T]) -> Vec<T> {
    let mut next = reordered.iter().filter(|id| full.contains(id));
    let mut merged: Vec<T> = full
        .iter()
        .map(|id| {
            if reordered.contains(id) {
                next.next().cloned().unwrap_or_else(|| id.clone())
            } else {
                id.clone()
            }
        })
        .collect();
    merged.extend(reordered.iter().filter(|id| !full.contains(id)).cloned());
    merged
}

/// The new full list after the shown items of `full` were replaced by `shown` (reordered, some
/// left out, new ones added): the items `hidden` names stay where they were among the shown
/// ones, as `merge_subset` keeps them; a shown item left out of `shown` goes; a new one takes
/// the place `shown` gives it. With nothing hidden in `full` this is `shown`.
pub fn merge_shown<T: PartialEq + Clone>(
    full: &[T],
    shown: &[T],
    hidden: impl Fn(&T) -> bool,
) -> Vec<T> {
    let mut slots: Vec<T> = Vec::new();
    for item in full {
        if hidden(item) || (shown.contains(item) && !slots.contains(item)) {
            slots.push(item.clone());
        }
    }
    slots.extend(shown.iter().filter(|item| !full.contains(item)).cloned());
    merge_subset(&slots, shown)
}

/// `items` put in `order` (by `id_of`); items not named in `order` keep their place after
/// the named ones, in their old order.
pub fn arrange<T>(items: Vec<T>, order: &[SharedString], id_of: impl Fn(&T) -> &str) -> Vec<T> {
    let (mut named, rest): (Vec<T>, Vec<T>) = items
        .into_iter()
        .partition(|item| order.iter().any(|id| id.as_ref() == id_of(item)));
    named.sort_by_key(|item| order.iter().position(|id| id.as_ref() == id_of(item)));
    named.extend(rest);
    named
}

actions!(
    sortable,
    [
        /// Move the focused item one place earlier.
        MoveEarlier,
        /// Move the focused item one place later.
        MoveLater,
    ]
);

const CONTEXT: &str = "Sortable";

/// Registers ⌥⇧← / ⌥⇧→ (and ↑ / ↓) for focused sortable items. Call once.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("alt-shift-left", MoveEarlier, Some(CONTEXT)),
        KeyBinding::new("alt-shift-up", MoveEarlier, Some(CONTEXT)),
        KeyBinding::new("alt-shift-right", MoveLater, Some(CONTEXT)),
        KeyBinding::new("alt-shift-down", MoveLater, Some(CONTEXT)),
    ]);
}

/// What travels with a drag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dragged {
    pub group: &'static str,
    pub id: SharedString,
    label: SharedString,
}

/// The small label that follows the pointer.
struct Ghost {
    label: SharedString,
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(tokens::RADIUS_CONTROL))
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_size(px(tokens::TEXT_SMALL))
            .text_color(cx.theme().foreground)
            .child(self.label.clone())
    }
}

/// Called with the new order after a drop or a key that moved something.
pub type OnReorder = Rc<dyn Fn(Vec<SharedString>, &mut Window, &mut App)>;

/// One sortable list: its items' ids in the order shown, how its items sit (side by side or
/// stacked) and where a new order goes.
#[derive(Clone)]
pub struct Sortable {
    group: &'static str,
    order: Rc<Vec<SharedString>>,
    axis: Axis,
    on_reorder: OnReorder,
}

impl Sortable {
    pub fn new(
        group: &'static str,
        order: Vec<SharedString>,
        axis: Axis,
        on_reorder: OnReorder,
    ) -> Self {
        Self {
            group,
            order: Rc::new(order),
            axis,
            on_reorder,
        }
    }

    /// `element` as a sortable item: draggable as a whole, movable with ⌥⇧ + arrows while it
    /// (or something in it) has focus, and a drop target. `focus` makes the item itself
    /// focusable when nothing in it is.
    pub fn item(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        focus: Option<&FocusHandle>,
        element: impl IntoElement,
        cx: &App,
    ) -> AnyElement {
        self.item_styled(id, label, focus, element, |item| item, cx)
    }

    /// Like `item`, with `style` applied to the item's wrapper (for example to let it grow).
    pub fn item_styled(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        focus: Option<&FocusHandle>,
        element: impl IntoElement,
        style: impl FnOnce(gpui::Div) -> gpui::Div,
        cx: &App,
    ) -> AnyElement {
        let id = id.into();
        let zones = self.drop_zones(&id, cx);
        let item = style(div())
            .id(SharedString::from(format!("sortable-{}-{id}", self.group)))
            .relative()
            .child(element)
            .children(zones);
        let item = self.keys(
            &id,
            item.when_some(focus, |this, focus| this.track_focus(focus)),
        );
        self.handle(&id, label, item).into_any_element()
    }

    /// Makes `element` start a drag of item `id` (for an item whose handle is only a part,
    /// such as a mixer row's icon and name).
    pub fn handle<E: StatefulInteractiveElement>(
        &self,
        id: &SharedString,
        label: impl Into<SharedString>,
        element: E,
    ) -> E {
        let dragged = Dragged {
            group: self.group,
            id: id.clone(),
            label: label.into(),
        };
        element.on_drag(dragged, |dragged, _, _, cx| {
            let label = dragged.label.clone();
            cx.new(|_| Ghost { label })
        })
    }

    /// The grip that marks a draggable item: a dim vertical dots icon, brighter on hover, with
    /// the open-hand cursor. Put it at the start of the item's drag handle.
    pub fn grip(&self, id: &SharedString, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (dim, bright) = (theme.muted_foreground.opacity(0.6), theme.foreground);
        div()
            .id(SharedString::from(format!("grip-{}-{id}", self.group)))
            .flex_none()
            .cursor(CursorStyle::OpenHand)
            .text_color(dim)
            .hover(move |style| style.text_color(bright))
            .child(Icon::from(Lucide::GripVertical).size(px(GRIP_SIZE)))
    }

    /// The ⌥⇧ + arrow keys for item `id` on `element`.
    pub fn keys<E: InteractiveElement>(&self, id: &SharedString, element: E) -> E {
        let (earlier, later) = (self.clone(), self.clone());
        let (earlier_id, later_id) = (id.clone(), id.clone());
        element
            .key_context(CONTEXT)
            .on_action(move |_: &MoveEarlier, window, cx| earlier.step(&earlier_id, -1, window, cx))
            .on_action(move |_: &MoveLater, window, cx| later.step(&later_id, 1, window, cx))
    }

    fn step(&self, id: &SharedString, delta: isize, window: &mut Window, cx: &mut App) {
        if let Some(order) = move_by(&self.order, id, delta) {
            (self.on_reorder)(order, window, cx);
        }
    }

    /// The two drop zones over item `id` while a drag runs (`None` otherwise). Put them as the
    /// last children of a `relative` element.
    pub fn drop_zones(&self, id: &SharedString, cx: &App) -> Option<AnyElement> {
        if !cx.has_active_drag() {
            return None;
        }
        let line = cx.theme().primary;
        let zone = |side: Side| {
            let this = self.clone();
            let target = id.clone();
            let group = self.group;
            let base = div()
                .id(SharedString::from(format!(
                    "drop-{}-{id}-{side:?}",
                    self.group
                )))
                .absolute()
                .occlude()
                .border_color(gpui::transparent_black());
            let base = match (self.axis, side) {
                (Axis::Horizontal, Side::Before) => {
                    base.left_0().top_0().h_full().w(relative(0.5)).border_l_2()
                }
                (Axis::Horizontal, Side::After) => base
                    .right_0()
                    .top_0()
                    .h_full()
                    .w(relative(0.5))
                    .border_r_2(),
                (Axis::Vertical, Side::Before) => {
                    base.left_0().top_0().w_full().h(relative(0.5)).border_t_2()
                }
                (Axis::Vertical, Side::After) => base
                    .left_0()
                    .bottom_0()
                    .w_full()
                    .h(relative(0.5))
                    .border_b_2(),
            };
            base.drag_over::<Dragged>(move |style, dragged, _, _| {
                if dragged.group == group {
                    style.border_color(line)
                } else {
                    style
                }
            })
            .on_drop(move |dragged: &Dragged, window, cx| {
                if dragged.group != this.group {
                    return;
                }
                if let Some(order) = reorder(&this.order, &dragged.id, &target, side) {
                    (this.on_reorder)(order, window, cx);
                }
            })
        };
        Some(
            div()
                .absolute()
                .size_full()
                .top_0()
                .left_0()
                .child(zone(Side::Before))
                .child(zone(Side::After))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&'static str]) -> Vec<&'static str> {
        list.to_vec()
    }

    #[test]
    fn first_and_last_swap_places_before_and_after() {
        let list = ids(&["a", "b", "c", "d"]);
        assert_eq!(
            reorder(&list, &"a", &"d", Side::After),
            Some(ids(&["b", "c", "d", "a"]))
        );
        assert_eq!(
            reorder(&list, &"d", &"a", Side::Before),
            Some(ids(&["d", "a", "b", "c"]))
        );
        assert_eq!(
            reorder(&list, &"a", &"d", Side::Before),
            Some(ids(&["b", "c", "a", "d"]))
        );
        assert_eq!(
            reorder(&list, &"d", &"a", Side::After),
            Some(ids(&["a", "d", "b", "c"]))
        );
        assert_eq!(
            reorder(&list, &"b", &"c", Side::After),
            Some(ids(&["a", "c", "b", "d"]))
        );
    }

    #[test]
    fn a_drop_that_changes_nothing_gives_none() {
        let list = ids(&["a", "b", "c"]);
        assert_eq!(
            reorder(&list, &"b", &"b", Side::Before),
            None,
            "onto itself"
        );
        assert_eq!(
            reorder(&list, &"a", &"b", Side::Before),
            None,
            "already there"
        );
        assert_eq!(
            reorder(&list, &"b", &"a", Side::After),
            None,
            "already there"
        );
        assert_eq!(
            reorder(&list, &"x", &"a", Side::Before),
            None,
            "unknown dragged id"
        );
        assert_eq!(
            reorder(&list, &"a", &"x", Side::Before),
            None,
            "unknown target"
        );
        assert_eq!(
            reorder(&ids(&["a"]), &"a", &"a", Side::After),
            None,
            "a single item"
        );
        assert_eq!(reorder::<&str>(&[], &"a", &"b", Side::After), None, "empty");
    }

    #[test]
    fn keys_move_one_place_and_stop_at_the_ends() {
        let list = ids(&["a", "b", "c"]);
        assert_eq!(move_by(&list, &"b", -1), Some(ids(&["b", "a", "c"])));
        assert_eq!(move_by(&list, &"b", 1), Some(ids(&["a", "c", "b"])));
        assert_eq!(move_by(&list, &"a", -1), None, "already first");
        assert_eq!(move_by(&list, &"c", 1), None, "already last");
        assert_eq!(move_by(&list, &"x", 1), None);
        assert_eq!(move_by(&ids(&["a"]), &"a", 1), None);
        assert_eq!(move_by::<&str>(&[], &"a", 1), None);
    }

    #[test]
    fn items_follow_a_new_order_and_unnamed_ones_go_after() {
        let order: Vec<SharedString> = ["c", "a"].into_iter().map(SharedString::from).collect();
        let items = vec![("a", 1), ("b", 2), ("c", 3)];
        assert_eq!(
            arrange(items, &order, |item| item.0),
            [("c", 3), ("a", 1), ("b", 2)]
        );
        assert_eq!(
            arrange(Vec::<(&str, i32)>::new(), &order, |item| item.0),
            []
        );
    }

    #[test]
    fn a_reordered_subset_keeps_the_other_items_in_place() {
        let full = ids(&["clipboard", "audio", "color", "monitor"]);
        assert_eq!(
            merge_subset(&full, &ids(&["monitor", "audio"])),
            ids(&["clipboard", "monitor", "color", "audio"])
        );
        assert_eq!(merge_subset(&full, &full), full, "the same order");
        assert_eq!(merge_subset(&full, &[]), full);
        assert_eq!(
            merge_subset(&ids(&["a", "b"]), &ids(&["new", "b", "a"])),
            ids(&["b", "a", "new"]),
            "unknown items go at the end"
        );
    }

    #[test]
    fn a_new_shown_list_keeps_the_hidden_items_in_their_places() {
        let full = ids(&["clipboard", "audio", "timer"]);
        let audio = |id: &&str| *id == "audio";
        let merged = |shown: &[&'static str]| merge_shown(&full, &ids(shown), audio);
        assert_eq!(merged(&["clipboard", "timer"]), full, "the same order");
        assert_eq!(
            merged(&["timer", "clipboard"]),
            ids(&["timer", "audio", "clipboard"]),
            "reordered around it"
        );
        assert_eq!(
            merged(&["timer"]),
            ids(&["audio", "timer"]),
            "the first left out"
        );
        assert_eq!(
            merged(&["clipboard"]),
            ids(&["clipboard", "audio"]),
            "the last left out"
        );
        assert_eq!(merged(&[]), ids(&["audio"]), "every shown one left out");
        assert_eq!(
            merged(&["clipboard", "color", "timer"]),
            ids(&["clipboard", "audio", "color", "timer"]),
            "a new one takes the place it is given"
        );
        assert_eq!(
            merged(&["color", "clipboard", "timer"]),
            ids(&["color", "audio", "clipboard", "timer"])
        );
        assert_eq!(
            merge_shown(&[], &ids(&["a", "b"]), audio),
            ids(&["a", "b"]),
            "nothing before"
        );
        assert_eq!(
            merge_shown(&ids(&["audio", "audio"]), &ids(&["a"]), audio),
            ids(&["audio", "audio", "a"]),
            "hidden items are kept as they are"
        );
        let none = |_: &&str| false;
        for shown in [&["b", "a"][..], &["a"], &[], &["c", "a"]] {
            assert_eq!(
                merge_shown(&ids(&["a", "b", "a"]), &ids(shown), none),
                ids(shown),
                "nothing hidden: {shown:?}"
            );
        }
    }
}
