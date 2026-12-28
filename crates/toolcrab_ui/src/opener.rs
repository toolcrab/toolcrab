//! Who asked for what a window shows: the user, unless an agent's command did or the pointer only
//! came to rest on it. A section that may act on an opening only for the user (the launcher chooses
//! folders and goes on with a kept text) reads it here.

use std::collections::HashSet;

use gpui::{App, Global, Window, WindowId};

#[derive(Default)]
struct Openers {
    /// The agents' commands that run now or whose effects are not done yet.
    agent_commands: usize,
    by_agent: HashSet<WindowId>,
    by_hover: HashSet<WindowId>,
}

impl Global for Openers {}

/// Runs an agent's command: what a window comes to show meanwhile, or in the effects that `run`
/// leaves behind, was asked for by an agent.
pub fn run_for_agent<R>(cx: &mut App, run: impl FnOnce(&mut App) -> R) -> R {
    cx.default_global::<Openers>().agent_commands += 1;
    let result = run(cx);
    cx.defer(|cx| cx.default_global::<Openers>().agent_commands -= 1);
    result
}

/// Whether an agent's command runs now (`run_for_agent`).
pub fn agent_acts(cx: &App) -> bool {
    cx.try_global::<Openers>()
        .is_some_and(|openers| openers.agent_commands > 0)
}

/// Notes who asks for what `window` shows from now on. To be called by a window with sections each
/// time it opens, shows another section or is asked for again; the last call counts.
///
/// Decision record: `docs/adr/0070-sections-in-their-windows.md`.
pub fn note_shown(window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let by_agent = agent_acts(cx);
    let openers = cx.default_global::<Openers>();
    openers.by_hover.remove(&id);
    if by_agent {
        openers.by_agent.insert(id);
    } else if openers.by_agent.remove(&id) {
        window.refresh();
    }
}

/// [`note_shown`] for a window that opened because the pointer rests on it. It counts as opened by
/// hover until the next [`note_shown`], also when the user goes on to work in it.
pub fn note_hovered(window: &mut Window, cx: &mut App) {
    note_shown(window, cx);
    let id = window.window_handle().window_id();
    cx.default_global::<Openers>().by_hover.insert(id);
}

/// Whether `window` opened by hover ([`note_hovered`]) and nobody asked for it since.
pub fn opened_by_hover(window: &Window, cx: &App) -> bool {
    let id = window.window_handle().window_id();
    cx.try_global::<Openers>()
        .is_some_and(|openers| openers.by_hover.contains(&id))
}

/// Whether an agent asked for what `window` shows; false for a window that nobody noted.
pub fn shown_by_agent(window: &Window, cx: &App) -> bool {
    let id = window.window_handle().window_id();
    cx.try_global::<Openers>()
        .is_some_and(|openers| openers.by_agent.contains(&id))
}
