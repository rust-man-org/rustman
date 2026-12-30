//! The custom title row: moving, resizing, maximizing and closing the
//! window, and switching to the system title bar.

use iced::{Task, window};

use crate::app::AppState;
use crate::app::session::persist_session;
use crate::message::{AppMsg, Message, WindowMsg};

pub(super) fn handle(state: &mut AppState, msg: WindowMsg) -> Task<Message> {
    match msg {
        WindowMsg::Drag => window::latest().and_then(window::drag),
        WindowMsg::DragResize(direction) => {
            window::latest().and_then(move |id| window::drag_resize(id, direction))
        }
        WindowMsg::ToggleMaximize => window::latest().and_then(window::toggle_maximize),
        WindowMsg::Minimize => window::latest().and_then(|id| window::minimize(id, true)),
        WindowMsg::Close => window::latest()
            .and_then(|id| Task::done(Message::App(AppMsg::WindowCloseRequested(id)))),
        WindowMsg::Resized(size) => {
            state.chrome.window = Some(size);
            let maximized = window::latest()
                .and_then(window::is_maximized)
                .map(move |maximized| {
                    Message::Window(WindowMsg::MaximizedChanged { maximized, size })
                });
            Task::batch([maximized, crate::ui::layout::reveal_active_tab(state)])
        }
        WindowMsg::MaximizedChanged { maximized, size } => {
            state.chrome.maximized = maximized;
            if !maximized {
                record_window_size(state, size);
            }
            Task::none()
        }
        WindowMsg::SystemTitleBarToggled => {
            state.window_prefs.system_title_bar = !state.window_prefs.system_title_bar;
            persist_session(state);
            decorations_toggle()
        }
    }
}

pub(crate) fn record_window_size(state: &mut AppState, size: iced::Size) {
    let Some(valid) = crate::app::valid_window_size(size.width, size.height) else {
        return;
    };
    if state.window_prefs.window_size == Some(valid)
        || (state.window_prefs.window_size.is_none() && valid == crate::app::WINDOW_SIZE)
    {
        return;
    }
    state.window_prefs.window_size = Some(valid);
    state.session_dirty = true;
    state.session_changed_at = std::time::Instant::now();
}

/// Flip the window's native decorations (iced only exposes a toggle).
pub(crate) fn decorations_toggle() -> Task<Message> {
    window::latest().and_then(window::toggle_decorations)
}
