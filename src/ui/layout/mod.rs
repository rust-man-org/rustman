use iced::{
    Background, Border, Element, Length,
    widget::{Space, Text, button, column, container, mouse_area, row},
};

use crate::{
    app::AppState,
    message::{LayoutMsg, Message, RequestMsg, RequestTab, SidebarMsg, SidebarPanel, WindowMsg},
    ui::{
        icons, request, response, sidebar,
        styles::tip_at,
        components::{hairline, vhairline},
        theme::{HAIRLINE, ICON_LG, Palette, RADIUS_SM, RAIL_WIDTH, REQUEST_PANE, Tokens},
        widgets::panel_splitter::{Orientation, pane_extent, panel_splitter},
    },
};

mod dialogs;
mod status_bar;
mod style;
mod tab_bar;
mod title_bar;

pub(crate) use tab_bar::{reveal_active_tab, sync_strip_labels};

use style::{canvas_style, icon_btn_style};

pub fn view(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let custom_frame = !state.window_prefs.system_title_bar;
    // A press anywhere also closes an open collection row menu; the nested
    // control's own message is published after this one and wins.
    let body: Element<Message> =
        mouse_area(row![crate::ui::widgets::typing_scope::typing_scope(left_panel(state)), main_area(state, t)].height(Length::Fill))
            .on_press(Message::Sidebar(SidebarMsg::ContextMenuClosed))
            .on_right_press(Message::Sidebar(SidebarMsg::ContextMenuClosed))
            .into();
    let mut frame = column![];
    if custom_frame {
        frame = frame.push(title_bar::view(state, t));
    }
    frame = frame.push(body).push(hairline(t)).push(status_bar::status_bar(state, t));
    let root = crate::ui::widgets::resize_frame::resize_frame(
        frame,
        custom_frame && !state.chrome.maximized,
        |direction| Message::Window(WindowMsg::DragResize(direction)),
    );

    let modal = if state.palette_open {
        crate::ui::command_palette::view(state)
    } else if state.close_confirm_tab.is_some() {
        dialogs::close_confirm_dialog(state)
    } else if state.git_restore_confirm.is_some() {
        dialogs::restore_confirm_dialog(state)
    } else if state.export_dialog_collection.is_some() {
        dialogs::export_dialog(state)
    } else if state.sidebar.import_clash.is_some() {
        dialogs::import_clash_dialog(state)
    } else if state.refresh.is_some() {
        dialogs::refresh_dialog(state)
    } else if state.sidebar.confirm_delete.is_some() {
        dialogs::delete_confirm_dialog(state)
    } else if state.sidebar.folder_dialog.is_some() {
        dialogs::folder_dialog(state)
    } else if state.sidebar.folder_auth_dialog.is_some() {
        dialogs::folder_auth_dialog(state)
    } else if state.sidebar.variables_dialog.is_some() {
        dialogs::variables_dialog(state)
    } else if state.save_dialog.is_some() {
        dialogs::save_dialog(state)
    } else if state.create_example_dialog.is_some() {
        dialogs::create_example_dialog(state)
    } else if state.save_example_dialog.is_some() {
        dialogs::save_example_dialog(state)
    } else if state.runner.open {
        dialogs::runner_dialog(state)
    } else if state.codegen_open {
        dialogs::codegen_modal(state)
    } else if state.import_dialog_open {
        dialogs::import_dialog(state)
    } else if state.settings_page.is_some() {
        crate::ui::settings::view(state)
    } else {
        return root;
    };
    iced::widget::stack![root, iced::widget::container(modal).id(MODAL_ID)].into()
}

/// The open modal's layer, the scope of Tab focus traversal while it is up.
pub(crate) const MODAL_ID: &str = "modal";

fn left_panel(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let rail = row![icon_rail(state), vhairline(t)];
    if state.sidebar.collapsed {
        return container(rail).style(canvas_style).height(Length::Fill).into();
    }
    let panel_content: Element<Message> = match state.sidebar.panel {
        SidebarPanel::Collections => sidebar::collections::view(state),
        SidebarPanel::History => sidebar::history::view(state),
        SidebarPanel::Environments => sidebar::environments::view(state),
        SidebarPanel::Git => sidebar::git::view(state),
    };
    let content_width = state.sidebar_width.clamp(160.0, 600.0);
    row![
        container(
            row![rail, container(panel_content).width(content_width).height(Length::Fill)]
                .height(Length::Fill),
        )
        .style(canvas_style)
        .height(Length::Fill),
        crate::ui::widgets::sidebar_splitter::sidebar_splitter(t, RAIL_WIDTH + content_width, |w| {
            Message::Layout(crate::message::LayoutMsg::SidebarWidthChanged(w - RAIL_WIDTH))
        }),
    ]
    .height(Length::Fill)
    .into()
}

type RailIcon = (SidebarPanel, fn() -> Text<'static>, &'static str);

fn icon_rail(state: &AppState) -> Element<'_, Message> {
    let top_icons: [RailIcon; 4] = [
        (SidebarPanel::Collections, icons::collections, "Collections"),
        (SidebarPanel::History, icons::history, "History"),
        (
            SidebarPanel::Environments,
            icons::environments,
            "Environments",
        ),
        (SidebarPanel::Git, icons::git_branch, "Source Control"),
    ];

    let mut top_col = column![].spacing(crate::ui::theme::SPACE_XS);
    for (panel, icon, label) in top_icons {
        let active = state.sidebar.panel == panel;
        top_col = top_col.push(icon_btn(icon(), Message::Sidebar(SidebarMsg::PanelSelected(panel)), active, label));
    }

    let settings_active = state.settings_page.is_some();
    let collapsed = state.sidebar.collapsed;
    container(
        column![
            top_col,
            Space::new().height(Length::Fill),
            collapse_toggle_btn(collapsed),
            icon_btn(
                icons::settings(),
                Message::Settings(crate::message::SettingsMsg::PageSelected(crate::ui::settings::Page::General)),
                settings_active,
                "Settings"
            ),
        ]
        .height(Length::Fill)
        .padding(iced::Padding {
            top: 0.0,
            right: 0.0,
            bottom: 6.0,
            left: 0.0,
        })
        .spacing(2),
    )
    .width(RAIL_WIDTH - HAIRLINE)
    .height(Length::Fill)
    .style(canvas_style)
    .into()
}

fn collapse_toggle_btn(collapsed: bool) -> Element<'static, Message> {
    let icon = if collapsed {
        icons::arrow_right()
    } else {
        icons::arrow_left()
    };

    let btn = button(
        container(icon.size(13).color(Palette::text_subtle()))
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .on_press(Message::Sidebar(SidebarMsg::ToggleCollapsed))
    .style(|_t, s| iced::widget::button::Style {
        background: if matches!(s, iced::widget::button::Status::Hovered) {
            Some(Background::Color(Palette::hover()))
        } else {
            None
        },
        text_color: Palette::text_subtle(),
        border: Border {
            radius: RADIUS_SM.into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .width(30)
    .height(26)
    .padding(0);
    let btn = tip_at(
        btn,
        if collapsed {
            "Expand sidebar"
        } else {
            "Collapse sidebar"
        },
        iced::widget::tooltip::Position::Right,
    );

    container(btn)
        .width(RAIL_WIDTH - HAIRLINE)
        .height(30)
        .align_x(iced::alignment::Horizontal::Center)
        .align_y(iced::alignment::Vertical::Center)
        .into()
}

fn icon_btn(
    icon: Text<'static>,
    on_press: Message,
    active: bool,
    label: &'static str,
) -> Element<'static, Message> {
    let btn = button(
        container(icon.size(ICON_LG).color(if active {
            Palette::accent()
        } else {
            Palette::text_subtle()
        }))
        .center_x(Length::Fill)
        .center_y(Length::Fill),
    )
    .on_press(on_press)
    .style(move |t, s| icon_btn_style(t, s, active))
    .width(34)
    .height(34)
    .padding(0);
    // The rail is icon-only: without a label on hover, "layers" for
    // Environments and "branch" for Source Control are guesswork.
    let btn = tip_at(btn, label, iced::widget::tooltip::Position::Right);

    container(btn)
        .width(RAIL_WIDTH - HAIRLINE)
        .height(40)
        .align_x(iced::alignment::Horizontal::Center)
        .align_y(iced::alignment::Vertical::Center)
        .into()
}

fn main_area<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let active_tab = state.tabs.active_tab();
    let collection_open = state.collection_page.is_some();
    let example_open = state.example_view.is_some();
    let page_open = collection_open || example_open;
    let url_bar = request::url_bar::view(active_tab, state, t);

    // Any *currently visible* code editor having focus means Cmd+Z/Cmd+Shift+Z
    // should stay scoped to that editor's own undo/redo, not the app-level
    // request undo stack. See `AppState::any_visible_code_editor_focused` for
    // why this can't just OR every editor's has_keyboard_focus() together
    // regardless of which tab is showing — a hidden editor's focus flag goes
    // stale and never clears once you've typed in it.
    let history = |redo: bool, message: RequestMsg| {
        (!page_open && !state.code_editor_keeps_history_key(redo))
            .then_some(Message::Request(message))
    };
    let undo_delete = (!page_open
        && state.sidebar.undo.is_some()
        && !state.any_visible_code_editor_focused())
    .then_some(Message::Sidebar(SidebarMsg::UndoDelete));

    // App shortcuts belong to the main window, not to whatever modal is on
    // top of it: Ctrl+Tab must not switch tabs behind an open dialog.
    let modal_open = state.modal_open();
    let completion_open = active_tab.completion.is_some();
    let graphql_completion_open = active_tab.active_request_tab == RequestTab::Body
        && active_tab.body_type == crate::domain::request::BodyType::GraphQL
        && active_tab.graphql.completion.is_some();
    let loading = active_tab.is_loading;
    let shortcuts: Option<crate::ui::widgets::key_guard::ShortcutMap<'_, Message>> = if modal_open {
        None
    } else if collection_open {
        Some(Box::new(collection_shortcuts))
    } else if page_open {
        None
    } else {
        Some(Box::new(move |key: &iced::keyboard::Key, modifiers| {
            if graphql_completion_open
                && let Some(message) = graphql_completion_shortcuts(key, modifiers)
            {
                return Some(message);
            }
            if completion_open
                && let Some(message) = completion_shortcuts(key, modifiers)
            {
                return Some(message);
            }
            if loading {
                loading_shortcuts(key, modifiers)
            } else {
                app_shortcuts(key, modifiers)
            }
        }) as crate::ui::widgets::key_guard::ShortcutMap<'_, Message>)
    };

    let content: Element<'_, Message> = if collection_open {
        crate::ui::collection::view(state, t)
    } else if example_open {
        crate::ui::examples::view(state, t)
    } else if state.tabs.shows_start() {
        column![tab_bar::multi_tab_bar(state, !custom_frame(state), t), crate::ui::start::view(t)]
            .spacing(0)
            .height(Length::Fill)
            .into()
    } else {
        column![tab_bar::multi_tab_bar(state, !custom_frame(state), t), url_bar, panes(state, t)]
            .spacing(0)
            .height(Length::Fill)
            .into()
    };

    container(crate::ui::widgets::key_guard::key_guard(
        content,
        history(false, RequestMsg::Undo),
        history(true, RequestMsg::Redo),
        Message::Request(RequestMsg::Send),
    )
    .on_idle_undo(undo_delete)
    .untracked(&UNTRACKED_INPUTS)
    .enabled(!modal_open && !page_open)
    .shortcuts(shortcuts))
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// While the variable-completion popup is open, Tab / Enter insert the
/// highlighted entry, arrows move it and Escape dismisses it.
fn completion_shortcuts(
    key: &iced::keyboard::Key,
    modifiers: iced::keyboard::Modifiers,
) -> Option<Message> {
    use iced::keyboard::{Key, key::Named};
    if modifiers.command() || modifiers.alt() {
        return None;
    }
    match key.as_ref() {
        Key::Named(Named::Tab) | Key::Named(Named::Enter) => {
            Some(Message::Request(RequestMsg::CompletionAcceptedSelected))
        }
        Key::Named(Named::ArrowDown) => Some(Message::Request(RequestMsg::CompletionMoved(1))),
        Key::Named(Named::ArrowUp) => Some(Message::Request(RequestMsg::CompletionMoved(-1))),
        Key::Named(Named::Escape) => Some(Message::Request(RequestMsg::CompletionDismissed)),
        _ => None,
    }
}

/// While the GraphQL field-completion popup is open, Tab / Enter insert the
/// highlighted field, arrows move it and Escape dismisses it.
fn graphql_completion_shortcuts(
    key: &iced::keyboard::Key,
    modifiers: iced::keyboard::Modifiers,
) -> Option<Message> {
    use iced::keyboard::{Key, key::Named};
    if modifiers.command() || modifiers.alt() {
        return None;
    }
    match key.as_ref() {
        Key::Named(Named::Tab) | Key::Named(Named::Enter) => Some(Message::Request(
            RequestMsg::GraphQlCompletionAcceptedSelected,
        )),
        Key::Named(Named::ArrowDown) => {
            Some(Message::Request(RequestMsg::GraphQlCompletionMoved(1)))
        }
        Key::Named(Named::ArrowUp) => {
            Some(Message::Request(RequestMsg::GraphQlCompletionMoved(-1)))
        }
        Key::Named(Named::Escape) => {
            Some(Message::Request(RequestMsg::GraphQlCompletionDismissed))
        }
        _ => None,
    }
}

/// The collection page's only app shortcut: Ctrl/Cmd+S saves its draft. The
/// request keys stay off while it is open.
fn collection_shortcuts(key: &iced::keyboard::Key, modifiers: iced::keyboard::Modifiers) -> Option<Message> {
    use iced::keyboard::Key;
    if !modifiers.command() || modifiers.alt() || modifiers.shift() {
        return None;
    }
    match key.as_ref() {
        Key::Character(c) if c.eq_ignore_ascii_case("s") => {
            Some(Message::Collection(crate::message::CollectionMsg::Saved))
        }
        _ => None,
    }
}

/// Main-area inputs no undo step records: the find bar, the socket draft and
/// the script console.
static UNTRACKED_INPUTS: [iced::widget::Id; 3] = [
    iced::widget::Id::new(response::body::SEARCH_INPUT_ID),
    iced::widget::Id::new(request::websocket::DRAFT_INPUT_ID),
    iced::widget::Id::new(response::console::CONSOLE_ID),
];

/// Shortcuts every API client has that the global key listener lacks:
/// Ctrl+L focuses the URL (browser muscle memory), Ctrl+K opens the palette
/// (Postman/Insomnia/Bruno all use it), Ctrl+Tab / Ctrl+PageDown cycle tabs.
fn app_shortcuts(key: &iced::keyboard::Key, modifiers: iced::keyboard::Modifiers) -> Option<Message> {
    use iced::keyboard::{Key, key::Named};
    use crate::message::{AppMsg, PaletteMsg};
    if matches!(key.as_ref(), Key::Named(Named::Space))
        && !modifiers.shift()
        && ((modifiers.alt() && !modifiers.command())
            || (modifiers.control() && !modifiers.logo()))
    {
        return Some(Message::Request(RequestMsg::CompletionRequested));
    }
    if !modifiers.command() || modifiers.alt() {
        return None;
    }
    match key.as_ref() {
        Key::Character(c) if c.eq_ignore_ascii_case("l") && !modifiers.shift() => {
            Some(Message::App(AppMsg::FocusUrlBar))
        }
        Key::Character(c) if c.eq_ignore_ascii_case("k") && !modifiers.shift() => {
            Some(Message::Palette(PaletteMsg::Open))
        }
        // Taken here, ahead of the fields, so a text input never types the
        // "s" and the code editors' own Ctrl+S and Ctrl+/ never also run.
        Key::Character(c) if c.eq_ignore_ascii_case("s") && !modifiers.shift() => {
            Some(Message::Request(RequestMsg::SaveRequest))
        }
        Key::Character("/") => Some(Message::Request(RequestMsg::CommentToggle)),
        Key::Named(Named::Tab) => Some(Message::App(AppMsg::CycleTab(if modifiers.shift() {
            -1
        } else {
            1
        }))),
        Key::Named(Named::PageDown) => Some(Message::App(AppMsg::CycleTab(1))),
        Key::Named(Named::PageUp) => Some(Message::App(AppMsg::CycleTab(-1))),
        _ => None,
    }
}

fn custom_frame(state: &AppState) -> bool {
    !state.window_prefs.system_title_bar
}

/// Request and response, split by a hairline at the saved size (or the
/// default geometry), with the splitter overlaid on the boundary.
fn panes<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let tab = state.tabs.active_tab();
    if tab.is_websocket() {
        return container(request::websocket::view(tab))
            .style(canvas_style)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
    }
    let side_by_side = state.horizontal_layout;
    let prefs = state.window_prefs;
    iced::widget::responsive(move |size| {
        let (total, default, saved, orientation) = if side_by_side {
            (size.width, REQUEST_PANE.width, prefs.request_width, Orientation::SideBySide)
        } else {
            (size.height, REQUEST_PANE.height, prefs.request_height, Orientation::Stacked)
        };
        let extent = pane_extent(saved, default, total);
        let request = container(request_pane(state, t)).style(canvas_style);
        let response = container(response::pane(tab, t))
            .style(canvas_style)
            .width(Length::Fill)
            .height(Length::Fill);
        let split: Element<Message> = if side_by_side {
            row![request.width(extent - HAIRLINE).height(Length::Fill), vhairline(t), response].into()
        } else {
            column![request.height(extent - HAIRLINE).width(Length::Fill), hairline(t), response].into()
        };
        iced::widget::stack![
            split,
            panel_splitter(t, extent, orientation, |px| Message::Layout(LayoutMsg::RequestPaneResized(px))),
        ]
        .into()
    })
    .into()
}

fn request_pane<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let tab = state.tabs.active_tab();
    let content: Element<Message> = match tab.active_request_tab {
        RequestTab::Params => request::params::view(tab, state, t),
        RequestTab::Settings => request::settings::view(tab, state, t),
        RequestTab::Headers => request::headers::view(tab, state, t),
        RequestTab::Body => request::body::view(tab, t),
        RequestTab::Auth => request::auth::view(tab, state),
        RequestTab::Vars => request::vars::view(tab, state, t),
        RequestTab::Scripts => request::scripts::view(tab),
        RequestTab::WebSocket => request::websocket::view(tab),
    };
    let mut pane = column![];
    if state.git.changed_upstream.contains(&tab.id) {
        pane = pane.push(request::upstream::view(&tab.id, t));
    }
    pane = pane.push(request::tabs::view(tab, t, state.chrome.open_menu));
    pane.push(content).height(Length::Fill).into()
}

/// While a request runs, a bare Escape cancels it.
fn loading_shortcuts(key: &iced::keyboard::Key, modifiers: iced::keyboard::Modifiers) -> Option<Message> {
    use iced::keyboard::{Key, key::Named};
    match key.as_ref() {
        Key::Named(Named::Escape) if modifiers.is_empty() => Some(Message::Request(RequestMsg::Abort)),
        _ => app_shortcuts(key, modifiers),
    }
}

#[cfg(test)]
mod view_cost {
    use crate::domain::response::HttpResponse;

    /// Builds the main window 1,000 times for a tab with a JSON response,
    /// and again while it loads. Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "bench: main view build"]
    fn main_view_build_time() {
        let dir = crate::test_support::TempDir::new("view-cost");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let body = r#"{"data":[{"id":1,"name":"Ada"}],"total":1}"#.to_owned();
        let tab = state.tabs.active_tab_mut();
        tab.url = "http://127.0.0.1:18931/users?page=1".to_owned();
        tab.set_response(
            HttpResponse {
                status: 200,
                status_text: "OK".to_owned(),
                body_size: body.len(),
                body,
                duration_ms: 2,
                ..Default::default()
            },
            30_000,
        );
        let time = |state: &crate::app::AppState| {
            let start = std::time::Instant::now();
            for _ in 0..1000 {
                std::hint::black_box(super::view(state));
            }
            start.elapsed() / 1000
        };
        let idle = time(&state);
        state.tabs.active_tab_mut().is_loading = true;
        let loading = time(&state);
        println!("main view build: {idle:?} with a response, {loading:?} while loading");
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;
    use iced::keyboard::{Key, Modifiers, key::Named};

    fn cmd() -> Modifiers {
        if cfg!(target_os = "macos") {
            Modifiers::LOGO
        } else {
            Modifiers::CTRL
        }
    }

    #[test]
    fn ctrl_tab_cycles_forward_and_shift_reverses() {
        let fwd = app_shortcuts(&Key::Named(Named::Tab), cmd());
        assert!(matches!(fwd, Some(Message::App(crate::message::AppMsg::CycleTab(1)))));
        let back = app_shortcuts(&Key::Named(Named::Tab), cmd() | Modifiers::SHIFT);
        assert!(matches!(back, Some(Message::App(crate::message::AppMsg::CycleTab(-1)))));
    }

    #[test]
    fn escape_cancels_only_while_loading() {
        let esc = Key::Named(Named::Escape);
        assert!(matches!(
            loading_shortcuts(&esc, Modifiers::empty()),
            Some(Message::Request(RequestMsg::Abort))
        ));
        assert!(app_shortcuts(&esc, Modifiers::empty()).is_none());
        assert!(loading_shortcuts(&esc, Modifiers::SHIFT).is_none());
    }

    #[test]
    fn plain_keys_are_never_shortcuts() {
        // Typing "l" or "k" in a field, or Tab for focus traversal, must pass.
        assert!(app_shortcuts(&Key::Character("l".into()), Modifiers::empty()).is_none());
        assert!(app_shortcuts(&Key::Character("k".into()), Modifiers::SHIFT).is_none());
        assert!(app_shortcuts(&Key::Named(Named::Tab), Modifiers::empty()).is_none());
    }

    #[test]
    fn ctrl_s_and_ctrl_slash_are_taken_ahead_of_the_fields() {
        assert!(matches!(
            app_shortcuts(&Key::Character("s".into()), cmd()),
            Some(Message::Request(RequestMsg::SaveRequest))
        ));
        assert!(matches!(
            app_shortcuts(&Key::Character("/".into()), cmd()),
            Some(Message::Request(RequestMsg::CommentToggle))
        ));
        assert!(app_shortcuts(&Key::Character("s".into()), Modifiers::empty()).is_none());
    }

    #[test]
    fn ctrl_l_and_ctrl_k_map_to_url_focus_and_palette() {
        assert!(matches!(
            app_shortcuts(&Key::Character("l".into()), cmd()),
            Some(Message::App(crate::message::AppMsg::FocusUrlBar))
        ));
        assert!(matches!(
            app_shortcuts(&Key::Character("k".into()), cmd()),
            Some(Message::Palette(crate::message::PaletteMsg::Open))
        ));
    }

    #[test]
    fn ctrl_s_on_the_collection_page_saves_the_collection() {
        assert!(matches!(
            collection_shortcuts(&Key::Character("s".into()), cmd()),
            Some(Message::Collection(crate::message::CollectionMsg::Saved))
        ));
        assert!(collection_shortcuts(&Key::Character("s".into()), Modifiers::empty()).is_none());
        assert!(
            collection_shortcuts(&Key::Character("s".into()), cmd() | Modifiers::SHIFT).is_none()
        );
        assert!(collection_shortcuts(&Key::Character("l".into()), cmd()).is_none());
    }

    #[test]
    fn graphql_completion_shortcuts_take_tab_enter_arrows_and_escape() {
        let accepted = |message| {
            matches!(
                message,
                Some(Message::Request(RequestMsg::GraphQlCompletionAcceptedSelected))
            )
        };
        assert!(accepted(graphql_completion_shortcuts(
            &Key::Named(Named::Tab),
            Modifiers::empty()
        )));
        assert!(accepted(graphql_completion_shortcuts(
            &Key::Named(Named::Enter),
            Modifiers::empty()
        )));
        assert!(matches!(
            graphql_completion_shortcuts(&Key::Named(Named::ArrowDown), Modifiers::empty()),
            Some(Message::Request(RequestMsg::GraphQlCompletionMoved(1)))
        ));
        assert!(matches!(
            graphql_completion_shortcuts(&Key::Named(Named::ArrowUp), Modifiers::empty()),
            Some(Message::Request(RequestMsg::GraphQlCompletionMoved(-1)))
        ));
        assert!(matches!(
            graphql_completion_shortcuts(&Key::Named(Named::Escape), Modifiers::empty()),
            Some(Message::Request(RequestMsg::GraphQlCompletionDismissed))
        ));
        assert!(
            graphql_completion_shortcuts(&Key::Named(Named::Tab), cmd()).is_none()
        );
        assert!(
            graphql_completion_shortcuts(&Key::Named(Named::Tab), Modifiers::ALT).is_none()
        );
        assert!(
            graphql_completion_shortcuts(&Key::Character("x".into()), Modifiers::empty())
                .is_none()
        );
    }

    #[test]
    fn ctrl_space_and_alt_space_request_completion() {
        let space = Key::Named(Named::Space);
        for modifiers in [Modifiers::CTRL, Modifiers::ALT] {
            assert!(
                matches!(
                    app_shortcuts(&space, modifiers),
                    Some(Message::Request(RequestMsg::CompletionRequested))
                ),
                "{modifiers:?} should request completion"
            );
        }
        assert!(app_shortcuts(&space, Modifiers::CTRL | Modifiers::SHIFT).is_none());
        assert!(app_shortcuts(&space, Modifiers::ALT | Modifiers::SHIFT).is_none());
        assert!(app_shortcuts(&space, Modifiers::empty()).is_none());
    }
}

#[cfg(test)]
mod graphql_shortcut_priority_tests {
    use super::*;
    use iced::advanced::renderer::Headless;
    use iced::keyboard::{self, Key, Location, Modifiers, key};
    use iced::{Event, Pixels, Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use crate::app::AppState;
    use crate::domain::request::BodyType;
    use crate::message::RequestTab;
    use crate::state::graphql::GraphQlCompletion;
    use crate::state::tabs::{Completion, CompletionField};
    use crate::test_support::TempDir;
    use rustman_core::graphql::CompletionCandidate;

    fn press(state: &AppState, key: Key, physical: key::Code) -> Vec<Message> {
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::ui_font(),
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            super::view(state),
            Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let event = Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: key::Physical::Code(physical),
            location: Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        });
        let mut messages = Vec::new();
        let _ = ui.update(
            &[event],
            mouse::Cursor::Unavailable,
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        messages
    }

    #[test]
    fn an_open_graphql_popup_owns_tab_and_escape_ahead_of_field_completion() {
        let dir = TempDir::new("graphql-shortcut-priority");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.body_type = BodyType::GraphQL;
        tab.active_request_tab = RequestTab::Body;
        tab.graphql.completion = Some(GraphQlCompletion {
            line: 0,
            col: 2,
            prefix: "na".into(),
            replace_chars: 2,
            candidates: vec![CompletionCandidate {
                name: "name".into(),
                detail: "String".into(),
                description: None,
            }],
            selected: 0,
        });
        tab.completion = Some(Completion {
            field: CompletionField::Url,
            query: "x".into(),
            selected: 0,
            cursor: 0,
        });

        let messages = press(
            &state,
            Key::Named(iced::keyboard::key::Named::Tab),
            key::Code::Tab,
        );
        assert!(
            messages.iter().any(|m| matches!(
                m,
                Message::Request(RequestMsg::GraphQlCompletionAcceptedSelected)
            )),
            "{messages:?}"
        );
        assert!(
            !messages.iter().any(|m| matches!(
                m,
                Message::Request(RequestMsg::CompletionAcceptedSelected)
            )),
            "the GraphQL popup wins over the field completion: {messages:?}"
        );

        let escape = press(
            &state,
            Key::Named(iced::keyboard::key::Named::Escape),
            key::Code::Escape,
        );
        assert!(
            escape.iter().any(|m| matches!(
                m,
                Message::Request(RequestMsg::GraphQlCompletionDismissed)
            )),
            "{escape:?}"
        );

        // With the GraphQL popup closed, the request field completion keeps
        // Tab and Escape.
        let tab = state.tabs.active_tab_mut();
        tab.graphql.completion = None;
        let messages = press(
            &state,
            Key::Named(iced::keyboard::key::Named::Tab),
            key::Code::Tab,
        );
        assert!(
            messages.iter().any(|m| matches!(
                m,
                Message::Request(RequestMsg::CompletionAcceptedSelected)
            )),
            "{messages:?}"
        );
    }
}

#[cfg(test)]
mod collection_page_shortcut_tests {
    use super::*;
    use iced::advanced::renderer::Headless;
    use iced::keyboard::{self, Key, Location, Modifiers, key};
    use iced::{Event, Pixels, Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use crate::app::AppState;
    use crate::domain::collection::Collection;
    use crate::message::{CollectionMsg, Message};
    use crate::test_support::TempDir;

    fn cmd() -> Modifiers {
        if cfg!(target_os = "macos") {
            Modifiers::LOGO
        } else {
            Modifiers::CTRL
        }
    }

    fn press(state: &AppState, character: &str, modifiers: Modifiers) -> Vec<Message> {
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::ui_font(),
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            super::view(state),
            Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let event = Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Character(character.into()),
            modified_key: Key::Character(character.into()),
            physical_key: key::Physical::Code(key::Code::KeyS),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        });
        let mut messages = Vec::new();
        let _ = ui.update(
            &[event],
            mouse::Cursor::Unavailable,
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        messages
    }

    #[test]
    fn ctrl_s_on_the_open_collection_page_publishes_save() {
        let dir = TempDir::new("collection-page-ctrl-s");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let collection = Collection::new("API".into());
        state.collections.push(collection.clone());
        state.collection_page = Some(crate::state::collection_page::CollectionPageState::load(
            &collection,
        ));
        state.collection_page.as_mut().unwrap().tags_text = "smoke".into();
        state.collection_page.as_mut().unwrap().dirty = true;

        let messages = press(&state, "s", cmd());
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::Collection(CollectionMsg::Saved))),
            "{messages:?}"
        );
        assert!(
            !messages
                .iter()
                .any(|m| matches!(m, Message::Request(RequestMsg::SaveRequest))),
            "the request save must stay off the collection page"
        );
    }
}

#[cfg(test)]
mod undo_key_tests {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::Operation as _;
    use iced::advanced::widget::operation::{self, Outcome, focusable};
    use iced::keyboard::{self, Key, Location, Modifiers, key};
    use iced::{Event, Pixels, Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use crate::app::AppState;
    use crate::message::{Message, RequestMsg, SidebarMsg};
    use crate::test_support::TempDir;

    fn app(name: &str) -> (TempDir, AppState) {
        let dir = TempDir::new(name);
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.reveal_active();
        state.tabs.active_tab_mut().set_url("https://x.io".into());
        (dir, state)
    }

    /// What Ctrl+Z in the window publishes while the widget `focused` has
    /// the focus, or nothing does.
    fn ctrl_z(state: &AppState, focused: Option<&'static str>) -> Vec<Message> {
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::ui_font(),
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(super::view(state), Size::new(1280.0, 800.0), Cache::default(), &mut renderer);
        if let Some(id) = focused {
            ui.operate(&renderer, &mut focusable::focus(id.into()));
            let mut probe = focusable::is_focused(id.into());
            ui.operate(&renderer, &mut operation::black_box(&mut probe));
            assert!(matches!(probe.finish(), Outcome::Some(true)), "{id} is on screen and took the focus");
        }
        let press = Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Character("z".into()),
            modified_key: Key::Character("z".into()),
            physical_key: key::Physical::Code(key::Code::KeyZ),
            location: Location::Standard,
            modifiers: if cfg!(target_os = "macos") { Modifiers::LOGO } else { Modifiers::CTRL },
            text: None,
            repeat: false,
        });
        let mut messages = Vec::new();
        let _ = ui.update(&[press], mouse::Cursor::Unavailable, &mut renderer, &mut iced::advanced::clipboard::Null, &mut messages);
        messages
    }

    fn undoes_request(messages: &[Message]) -> bool {
        messages.iter().any(|m| matches!(m, Message::Request(RequestMsg::Undo)))
    }

    /// Ctrl+Z in an input no step records must not revert the request.
    #[test]
    fn ctrl_z_in_an_untracked_input_leaves_the_request_alone() {
        let (_dir, mut state) = app("undo-key-untracked");
        let tab = state.tabs.active_tab_mut();
        tab.set_response(crate::domain::response::HttpResponse { status: 200, body: "{}".into(), ..Default::default() }, 30_000);
        tab.set_viewer_content("{}".into(), true);
        tab.viewer_search.open("{}");
        assert!(undoes_request(&ctrl_z(&state, Some(crate::ui::request::url_bar::URL_EDITOR_ID))), "the URL bar's edits are the request's");
        assert!(!undoes_request(&ctrl_z(&state, Some(crate::ui::response::body::SEARCH_INPUT_ID))), "find bar");

        let tab = state.tabs.active_tab_mut();
        tab.active_response_tab = crate::message::ResponseTab::Tests;
        tab.set_script_logs(vec![rustman_core::script::ScriptLog {
            source: rustman_core::script::ScriptSource::Test,
            text: "printed".into(),
        }]);
        assert!(!undoes_request(&ctrl_z(&state, Some(crate::ui::response::console::CONSOLE_ID))), "console");

        state.tabs.active_tab_mut().set_url("ws://x.io".into());
        assert!(!undoes_request(&ctrl_z(&state, Some(crate::ui::request::websocket::DRAFT_INPUT_ID))), "socket draft");
    }

    /// With a deletion on offer and no field focused, Ctrl+Z takes the
    /// deletion back; a field being typed in still undoes its own edits.
    #[test]
    fn ctrl_z_with_nothing_focused_takes_a_deletion_back() {
        use crate::state::sidebar::{Deleted, Undo};
        let (_dir, mut state) = app("undo-key-delete");
        let env = crate::domain::environment::AppEnvironment {
            id: "dev".into(),
            name: "dev".into(),
            variables: Default::default(),
            is_active: false,
            color: None,
            parent_id: None,
        };
        state.sidebar.undo = Some(Undo { seq: 1, item: Deleted::Environment { env, index: 0 } });
        let restores = |messages: &[Message]| messages.iter().any(|m| matches!(m, Message::Sidebar(SidebarMsg::UndoDelete)));

        let idle = ctrl_z(&state, None);
        assert!(restores(&idle) && !undoes_request(&idle), "{idle:?}");
        let typing = ctrl_z(&state, Some(crate::ui::request::url_bar::URL_EDITOR_ID));
        assert!(undoes_request(&typing) && !restores(&typing), "{typing:?}");
        state.sidebar.undo = None;
        assert!(undoes_request(&ctrl_z(&state, None)), "without a deletion, undo is the request's");
    }
}

#[cfg(test)]
mod codegen_ui_tests {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Pixels, Rectangle};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use crate::app::AppState;
    use crate::services::codegen::Target;
    use crate::test_support::TempDir;

    #[derive(Default)]
    struct Texts(Vec<String>);

    impl Operation for Texts {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn text(&mut self, _id: Option<&Id>, _bounds: Rectangle, text: &str) {
            self.0.push(text.to_owned());
        }
    }

    fn rendered_texts(state: &AppState) -> Vec<String> {
        let mut renderer = iced::futures::executor::block_on(
            <iced::Renderer as Headless>::new(crate::ui::theme::ui_font(), Pixels(16.0), Some("tiny-skia")),
        )
        .expect("software renderer");
        let mut ui = UserInterface::build(
            super::view(state),
            iced::Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let mut texts = Texts::default();
        ui.operate(&renderer, &mut texts);
        texts.0
    }

    #[test]
    fn the_code_dialog_renders_its_controls_without_a_url_bar_icon() {
        let dir = TempDir::new("codegen-ui");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().set_url("https://api.example.com/items".into());

        let texts = rendered_texts(&state);
        assert!(texts.iter().all(|t| t != "</>"), "standalone code icon still rendered: {texts:?}");
        assert!(texts.iter().all(|t| t != "Generate code"), "menu should start closed: {texts:?}");

        state.codegen_open = true;
        state.chrome.codegen_target = Target::Python;
        state.codegen_snippet = "import requests\n\nresponse = requests.get(url)\n".into();
        let texts = rendered_texts(&state);
        let joined = texts.join("\n");
        for expected in [
            "Code generator",
            "Language",
            "Copy",
            "Keep {{variables}}",
        ] {
            assert!(
                texts.iter().any(|t| t == expected),
                "missing {expected:?} in {joined:?}"
            );
        }
        assert!(
            texts.iter().any(|t| t.contains("import requests")),
            "snippet not rendered: {joined:?}"
        );

        state.chrome.codegen_target = Target::JavaScript;
        state.codegen_snippet = "const url = \"https://api.example.com/items\";\n".into();
        let texts = rendered_texts(&state);
        assert!(
            texts.iter().any(|t| t.contains("const url")),
            "switched snippet not rendered: {:?}",
            texts.join("\n")
        );

        state.chrome.codegen_target = Target::Curl;
        state.codegen_snippet = "curl https://api.example.com/items".into();
        let texts = rendered_texts(&state);
        assert!(texts.iter().any(|t| t == "Copy as cURL"));
        assert!(texts.iter().any(|t| t.contains("curl https://api.example.com/items")));
    }
}

#[cfg(test)]
mod completion_focus_tests {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::Operation as _;
    use iced::advanced::widget::operation::{self, Outcome, focusable};
    use iced::{Pixels, Size};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use crate::app::AppState;
    use crate::domain::request::KeyValue;
    use crate::message::{KvField, Message, RequestTab};
    use crate::state::tabs::{Completion, CompletionField};
    use crate::test_support::TempDir;

    fn renderer() -> iced::Renderer {
        iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::ui_font(),
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer")
    }

    fn is_focused(
        ui: &mut UserInterface<'_, Message, iced::Theme, iced::Renderer>,
        renderer: &iced::Renderer,
        id: iced::widget::Id,
    ) -> bool {
        let mut probe = focusable::is_focused(id);
        ui.operate(renderer, &mut operation::black_box(&mut probe));
        matches!(probe.finish(), Outcome::Some(true))
    }

    fn build<'a>(
        state: &'a AppState,
        renderer: &mut iced::Renderer,
        cache: Cache,
    ) -> UserInterface<'a, Message, iced::Theme, iced::Renderer> {
        UserInterface::build(super::view(state), Size::new(1280.0, 800.0), cache, renderer)
    }

    fn url_completion() -> Completion {
        Completion {
            field: CompletionField::Url,
            query: String::new(),
            selected: 0,
            cursor: 2,
        }
    }

    #[test]
    fn opening_and_closing_completion_keeps_the_url_editor_focused() {
        let dir = TempDir::new("completion-focus-url");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.reveal_active();
        state
            .tabs
            .active_tab_mut()
            .set_url("/api/mon-h58/get-data-outroute".into());
        let id = iced::widget::Id::from(crate::ui::request::url_bar::URL_EDITOR_ID);
        let mut renderer = renderer();

        let mut ui = build(&state, &mut renderer, Cache::default());
        ui.operate(&renderer, &mut focusable::focus(id.clone()));
        assert!(is_focused(&mut ui, &renderer, id.clone()));
        let cache = ui.into_cache();

        state.tabs.active_tab_mut().completion = Some(url_completion());
        let mut ui = build(&state, &mut renderer, cache);
        assert!(
            is_focused(&mut ui, &renderer, id.clone()),
            "opening the popup must not recreate the URL editor"
        );
        let cache = ui.into_cache();

        state.tabs.active_tab_mut().completion = None;
        let mut ui = build(&state, &mut renderer, cache);
        assert!(
            is_focused(&mut ui, &renderer, id),
            "closing the popup must not recreate the URL editor"
        );
    }

    #[test]
    fn opening_completion_keeps_a_table_cell_focused() {
        let dir = TempDir::new("completion-focus-header");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.reveal_active();
        let tab = state.tabs.active_tab_mut();
        tab.active_request_tab = RequestTab::Headers;
        let mut header = KeyValue::new_empty();
        header.id = "h1".into();
        header.key = "X-Test".into();
        header.value = "{{".into();
        tab.headers.push(header);
        let id = crate::ui::components::kv_table::input_id("h1", KvField::Value);
        let mut renderer = renderer();

        let mut ui = build(&state, &mut renderer, Cache::default());
        ui.operate(&renderer, &mut focusable::focus(id.clone()));
        assert!(is_focused(&mut ui, &renderer, id.clone()));
        let cache = ui.into_cache();

        state.tabs.active_tab_mut().completion = Some(Completion {
            field: CompletionField::HeaderValue("h1".into()),
            query: String::new(),
            selected: 0,
            cursor: 2,
        });
        let mut ui = build(&state, &mut renderer, cache);
        assert!(
            is_focused(&mut ui, &renderer, id),
            "opening the popup must not recreate the table cell"
        );
    }
}

#[cfg(test)]
mod env_chip_tests {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Event, Pixels, Point, Rectangle, Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use crate::app::AppState;
    use crate::domain::environment::AppEnvironment;
    use crate::message::{AppMsg, MenuId, Message, WindowMsg};
    use crate::test_support::TempDir;
    use crate::ui::theme::TAB_STRIP_HEIGHT;

    #[derive(Default)]
    struct Texts(Vec<(String, Rectangle)>);

    impl Operation for Texts {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
            self.0.push((text.to_owned(), bounds));
        }
    }

    fn renderer() -> iced::Renderer {
        iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::ui_font(),
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer")
    }

    fn text_bounds(state: &AppState, label: &str) -> Vec<Rectangle> {
        let mut renderer = renderer();
        let mut ui = UserInterface::build(
            super::view(state),
            Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let mut texts = Texts::default();
        ui.operate(&renderer, &mut texts);
        texts
            .0
            .into_iter()
            .filter(|(text, _)| text == label)
            .map(|(_, bounds)| bounds)
            .collect()
    }

    #[test]
    fn the_environment_chip_lives_in_the_title_bar_and_falls_back_to_the_url_row() {
        let dir = TempDir::new("env-chip");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.reveal_active();
        state.tabs.active_tab_mut().set_url("https://api.example.com/items".into());

        let chips = text_bounds(&state, "No env");
        assert_eq!(chips.len(), 1, "the chip renders once, not in both rows");
        assert!(
            chips[0].y < TAB_STRIP_HEIGHT,
            "the chip is in the title bar: {:?}",
            chips[0]
        );

        state.window_prefs.system_title_bar = true;
        let chips = text_bounds(&state, "No env");
        assert_eq!(chips.len(), 1, "the chip falls back to the URL row without a custom title bar");
        assert!(
            chips[0].y > TAB_STRIP_HEIGHT,
            "the chip is below the tab strip in the URL row: {:?}",
            chips[0]
        );
    }

    #[test]
    fn the_active_environment_name_shows_in_the_title_bar_chip() {
        let dir = TempDir::new("env-chip-active");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.reveal_active();
        state.environments.push(AppEnvironment {
            id: "staging".into(),
            name: "Staging".into(),
            variables: Vec::new(),
            is_active: true,
            color: None,
            parent_id: None,
        });

        let labels = text_bounds(&state, "Staging");
        assert_eq!(labels.len(), 1, "the active environment names the chip");
        assert!(labels[0].y < TAB_STRIP_HEIGHT, "the chip is in the title bar: {:?}", labels[0]);
        assert!(text_bounds(&state, "No env").is_empty());
    }

    #[test]
    fn clicking_the_title_bar_chip_toggles_the_environment_menu_not_a_window_drag() {
        let dir = TempDir::new("env-chip-click");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.reveal_active();
        let chip = text_bounds(&state, "No env").remove(0);
        let at = Point::new(chip.x + chip.width / 2.0, chip.y + chip.height / 2.0);
        let mut renderer = renderer();
        let mut ui = UserInterface::build(
            super::view(&state),
            Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        let mut messages = Vec::new();
        let _ = ui.update(
            &[press, release],
            mouse::Cursor::Available(at),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::App(AppMsg::MenuToggled(MenuId::Environment)))),
            "clicking the chip opens the environment menu: {messages:?}"
        );
        assert!(
            !messages.iter().any(|m| matches!(m, Message::Window(WindowMsg::Drag))),
            "the chip must not start a window drag: {messages:?}"
        );
    }
}
