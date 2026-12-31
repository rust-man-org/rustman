//! The URL row: one 36 px field holding the method menu and the URL, then
//! Send (or Cancel), the "…" menu for import, code generation and cURL
//! export, and — when the system title bar hides the title row — the
//! environment chip.

use std::ops::Range;

use iced::widget::{Space, column, container, mouse_area, row, text_editor};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::app::AppState;
use crate::domain::request::HttpMethod;
use crate::message::{AppMsg, MenuId, Message, RequestMsg, VariableScopeChoice};
use crate::state::tabs::{CompletionField, RequestTabState};
use crate::ui::components::button::{Size, Variant, button};
use crate::ui::components::env_menu::env_menu;
use crate::ui::components::icon_button::{IconSize, icon_button_toggled};
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::tooltip::shortcut;
use crate::ui::components::hover_box::hover_box;
use crate::ui::components::{Surface, field, tooltip};
use crate::ui::request::completion;
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_XL, HAIRLINE, mono, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XS, TEXT_CAPTION, TEXT_MD,
    TEXT_SM, Tokens,
};
use crate::ui::widgets::font::text;
use rustman_core::vars::VariableScope;

/// Widget id of the URL editor, for Ctrl+L focus.
pub const URL_EDITOR_ID: &str = "url-bar";

/// Width of the method menu inside the field.
const METHOD_WIDTH: f32 = 92.0;
/// Width of the "…" and environment menus.
const MENU_WIDTH: f32 = 280.0;
/// Expanded URLs longer than this are cut for the preview line.
const PREVIEW_MAX_BYTES: usize = 256;
/// Row height of the URL bar (the field plus its vertical padding).
const URL_BAR_HEIGHT: f32 = CONTROL_XL + SPACE_MD * 2.0;
/// JetBrains Mono's advance width is 0.6 em.
const GLYPH_WIDTH: f32 = TEXT_MD * 0.6;

pub fn view<'a>(tab: &'a RequestTabState, state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let env = state.active_env();
    let open_menu = state.chrome.open_menu;
    let ws = tab.is_websocket();
    let scope = if ws {
        VariableScope::empty()
    } else {
        state.scope_for_tab(tab, env)
    };
    let lead: Element<'a, Message> = if ws {
        ws_badge(t)
    } else {
        method_menu(tab, open_menu == Some(MenuId::Method), t)
    };
    let completion = completion::panel_for(tab, &scope, &CompletionField::Url, t);
    let mut bar = row![url_field(lead, tab, scope.clone(), completion, t)]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center)
        .padding([SPACE_MD, SPACE_LG]);
    bar = bar.push(if ws { ws_action(tab, t) } else { send_or_cancel(tab, t) });
    if !ws {
        bar = bar.push(actions_menu(open_menu == Some(MenuId::UrlActions), t));
    }
    // The environment chip lives in the title bar; when the system title bar
    // hides that row, the URL row keeps it.
    if state.window_prefs.system_title_bar {
        bar = bar.push(
            container(env_menu(env, &state.environments, open_menu == Some(MenuId::Environment), t))
                .padding(Padding { left: SPACE_MD, ..Padding::ZERO }),
        );
    }
    let mut outer = column![bar];
    if let Some(preview) = hover_preview(tab, state, &scope, ws, t) {
        outer = outer.push(preview);
    }
    mouse_area(outer)
        .on_move(move |p| {
            Message::Request(RequestMsg::UrlHovered(
                (p.y <= URL_BAR_HEIGHT).then_some(p.x),
            ))
        })
        .on_exit(Message::Request(RequestMsg::UrlHoverExited))
        .into()
}

fn url_field<'a>(
    lead: Element<'a, Message>,
    tab: &'a RequestTabState,
    scope: VariableScope,
    completion: Option<Element<'a, Message>>,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let settings = UrlHighlightSettings {
        scope,
        resolved: t.status.success,
        unresolved: t.status.error,
    };
    let editor: Element<'a, Message> = text_editor(&tab.url_editor)
        .id(URL_EDITOR_ID)
        .placeholder("Enter a URL, or paste a cURL command")
        .on_action(|action| Message::Request(RequestMsg::UrlEdited(action)))
        .font(mono())
        .size(TEXT_MD)
        .height(Length::Shrink)
        .padding([0.0, SPACE_LG])
        .wrapping(iced_core::text::Wrapping::None)
        .style(move |_, _| editor_style(t))
        .highlight_with::<UrlHighlighter>(settings, |color, _| iced_core::text::highlighter::Format {
            color: Some(*color),
            font: None,
        })
        .into();
    let editor = completion::anchored(editor, completion);
    let field = container(
        row![lead, container(editor).center_y(Length::Fill).width(Length::Fill)]
            .align_y(Alignment::Center)
            .height(Length::Fill),
    )
    .height(CONTROL_XL)
    .width(Length::Fill);
    hover_box(field, move |hovered| container::Style {
        background: Some(Background::Color(t.surface)),
        border: Border {
            color: field::field_border(t, Surface::Canvas, hovered),
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        ..Default::default()
    })
}

fn editor_style(t: &Tokens) -> text_editor::Style {
    text_editor::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border::default(),
        placeholder: t.text_subtle,
        value: t.text,
        selection: field::selection(t),
    }
}

fn method_menu<'a>(tab: &'a RequestTabState, open: bool, t: &'a Tokens) -> Element<'a, Message> {
    let trigger = iced::widget::button(
        row![
            text(tab.method.as_str()).font(mono()).size(TEXT_SM).color(t.method_color(tab.method.as_str())),
            Space::new().width(Length::Fill),
            icons::chevron_down().size(TEXT_SM).color(t.text_muted),
        ]
        .align_y(Alignment::Center)
        .height(Length::Fill),
    )
    .on_press(Message::App(AppMsg::MenuToggled(MenuId::Method)))
    .width(METHOD_WIDTH)
    .height(Length::Fill)
    .padding(Padding {
        left: SPACE_LG,
        right: SPACE_MD,
        ..Padding::ZERO
    })
    .style(move |_, status| method_trigger_style(t, status, open));
    let panel = open.then(|| menu::panel(t, method_entries(tab, t), METHOD_WIDTH + SPACE_LG * 4.0));
    row![
        menu::popover(trigger, panel, Align::Start, Message::App(AppMsg::MenuDismissed)),
        crate::ui::components::vsep(t, CONTROL_XL - 2.0),
    ]
    .into()
}

fn method_trigger_style(t: &Tokens, status: iced::widget::button::Status, open: bool) -> iced::widget::button::Style {
    use iced::widget::button::Status;
    let lit = open || matches!(status, Status::Hovered | Status::Pressed);
    iced::widget::button::Style {
        background: lit.then_some(Background::Color(t.surface_hover)),
        border: Border {
            radius: iced::border::Radius::default().left(RADIUS_SM),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn method_entries<'a>(tab: &RequestTabState, t: &'a Tokens) -> Vec<Entry<'a, Message>> {
    HttpMethod::all()
        .iter()
        .map(|m| {
            Item::new(m.as_str(), Message::Request(RequestMsg::MethodChanged(m.clone())))
                .styled(t.on_raised.methods.for_method(m.as_str()), mono())
                .checked(&tab.method == m)
                .into()
        })
        .collect()
}

fn ws_badge(t: &Tokens) -> Element<'_, Message> {
    container(text("WS").font(mono()).size(TEXT_SM).color(t.accent_text))
        .center_y(Length::Fill)
        .width(METHOD_WIDTH)
        .padding(Padding {
            left: SPACE_LG,
            ..Padding::ZERO
        })
        .into()
}

fn send_or_cancel<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let hero = |label, variant| crate::ui::components::button::fixed(t, label, variant, Size::Hero, Size::Hero.min_width());
    if tab.is_loading {
        return tooltip(
            t,
            hero("Cancel", Variant::Secondary).on_press(Message::Request(RequestMsg::Abort)),
            "Cancel",
            Some("Esc".to_owned()),
        );
    }
    let ready = !tab.url.trim().is_empty();
    tooltip(
        t,
        hero("Send", Variant::Primary).on_press_maybe(ready.then_some(Message::Request(RequestMsg::Send))),
        "Send",
        Some(shortcut("Enter")),
    )
}

fn ws_action<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let (label, variant, msg) = if tab.ws.connected {
        ("Disconnect", Variant::Secondary, Some(RequestMsg::WsDisconnect))
    } else if tab.ws.connecting {
        ("Connecting…", Variant::Primary, None)
    } else {
        ("Connect", Variant::Primary, Some(RequestMsg::WsConnect))
    };
    button(t, label, variant, Size::Hero)
        .on_press_maybe(msg.map(Message::Request))
        .into()
}

fn actions_menu(open: bool, t: &Tokens) -> Element<'_, Message> {
    let trigger = icon_button_toggled(t, icons::ellipsis(), IconSize::Large, open)
        .on_press(Message::App(AppMsg::MenuToggled(MenuId::UrlActions)));
    let panel = open.then(|| {
        menu::panel(
            t,
            vec![
                Item::new("Import cURL / HTTPie…", Message::Request(RequestMsg::OpenImportDialog))
                    .icon(icons::import())
                    .shortcut(shortcut("I"))
                    .into(),
                Item::new("Generate code", Message::Request(RequestMsg::OpenCodeGenerator))
                    .icon(icons::code())
                    .into(),
                Item::new("Copy as cURL", Message::Request(RequestMsg::ExportCurl))
                    .icon(icons::curl())
                    .shortcut(shortcut("E"))
                    .into(),
            ],
            MENU_WIDTH,
        )
    });
    tooltip(
        t,
        menu::popover(trigger, panel, Align::End, Message::App(AppMsg::MenuDismissed)),
        "Import cURL, generate code or copy as cURL",
        None,
    )
}

/// A `{{name}}` placeholder in `text`: its byte range (braces included)
/// and trimmed name.
fn variable_spans(text: &str) -> Vec<(Range<usize>, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find("{{") {
        let start = from + i;
        let after = &text[start + 2..];
        let name_len = after.find(['{', '}']).unwrap_or(after.len());
        if after[name_len..].starts_with("}}") {
            let end = start + name_len + 4;
            out.push((start..end, after[..name_len].trim().to_owned()));
            from = end;
        } else {
            from = start + 1;
        }
    }
    out
}

/// The placeholder under pointer x, measured from the URL bar's left edge.
fn hovered_placeholder(url: &str, x: f32) -> Option<String> {
    let text_left = SPACE_LG + METHOD_WIDTH + HAIRLINE + SPACE_LG;
    for (span, name) in variable_spans(url) {
        let start_chars = url[..span.start].chars().count() as f32;
        let end_chars = url[..span.end].chars().count() as f32;
        let left = text_left + start_chars * GLYPH_WIDTH;
        let right = text_left + end_chars * GLYPH_WIDTH;
        if x >= left && x <= right {
            return Some(name);
        }
    }
    None
}

#[derive(Clone, PartialEq)]
pub struct UrlHighlightSettings {
    scope: VariableScope,
    resolved: Color,
    unresolved: Color,
}

/// Colors `{{variable}}` spans in the URL: teal/green when a scope defines
/// the name, red when nothing does.
pub struct UrlHighlighter {
    settings: UrlHighlightSettings,
    next_line: usize,
}

impl UrlHighlighter {
    fn spans(&self, line: &str) -> Vec<(Range<usize>, Color)> {
        variable_spans(line)
            .into_iter()
            .filter(|(_, name)| !name.is_empty())
            .map(|(range, name)| {
                let color = if self.settings.scope.defines(&name) {
                    self.settings.resolved
                } else {
                    self.settings.unresolved
                };
                (range, color)
            })
            .collect()
    }
}

impl iced_core::text::Highlighter for UrlHighlighter {
    type Settings = UrlHighlightSettings;
    type Highlight = Color;
    type Iterator<'a>
        = std::vec::IntoIter<(Range<usize>, Color)>
    where
        Self: 'a;

    fn new(settings: &Self::Settings) -> Self {
        UrlHighlighter {
            settings: settings.clone(),
            next_line: 0,
        }
    }

    fn update(&mut self, new_settings: &Self::Settings) {
        self.settings = new_settings.clone();
        self.next_line = 0;
    }

    fn change_line(&mut self, line: usize) {
        self.next_line = self.next_line.min(line);
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        let spans = self.spans(line);
        self.next_line += 1;
        spans.into_iter()
    }

    fn current_line(&self) -> usize {
        self.next_line
    }
}

/// The hovered variable's preview: its value and scope when resolved, or a
/// chip opening the "create in…" menu when nothing defines it.
fn hover_preview<'a>(
    tab: &RequestTabState,
    state: &'a AppState,
    scope: &VariableScope,
    ws: bool,
    t: &'a Tokens,
) -> Option<Element<'a, Message>> {
    if ws {
        return None;
    }
    let x = state.chrome.url_hover_x?;
    let name = hovered_placeholder(&tab.url, x)?;
    let entry = scope.entries().into_iter().find(|e| e.name == name);
    let mut line = row![].spacing(SPACE_MD).align_y(Alignment::Center);
    if let Some(entry) = entry {
        let value = if entry.secret {
            "••••••".to_owned()
        } else {
            let resolved = rustman_core::vars::substitute_in(&entry.value, scope);
            if resolved.len() > PREVIEW_MAX_BYTES {
                format!("{}…", rustman_core::text::head_capped(&resolved, PREVIEW_MAX_BYTES))
            } else {
                resolved
            }
        };
        line = line
            .push(
                text(format!("{{{{{}}}}}", entry.name))
                    .size(TEXT_CAPTION)
                    .font(mono())
                    .color(t.status.success),
            )
            .push(text("=").size(TEXT_CAPTION).color(t.text_subtle))
            .push(text(value).size(TEXT_CAPTION).font(mono()).color(t.text_muted))
            .push(text(entry.scope.label()).size(TEXT_CAPTION).color(t.text_subtle));
    } else {
        let menu_open = state.chrome.open_menu == Some(MenuId::UndefinedVariable)
            && state.chrome.variable_menu_name.as_deref() == Some(name.as_str());
        let chip = iced::widget::button(
            text(format!("{{{{{name}}}}}"))
                .size(TEXT_CAPTION)
                .font(mono())
                .color(t.status.error),
        )
        .on_press(Message::Request(RequestMsg::VariableMenuOpened(name.clone())))
        .padding([1.0, SPACE_XS])
        .style(move |_, status| {
            use iced::widget::button::Status;
            let lit = matches!(status, Status::Hovered | Status::Pressed);
            iced::widget::button::Style {
                background: lit.then_some(Background::Color(t.hover)),
                text_color: t.status.error,
                border: Border {
                    color: t.status.error,
                    width: 1.0,
                    radius: RADIUS_SM.into(),
                },
                ..Default::default()
            }
        });
        let chip = tooltip::tooltip(t, chip, "Undefined variable — click to create it", None);
        let panel = if menu_open {
            Some(menu::panel(t, undefined_menu_entries(name), 220.0))
        } else {
            None
        };
        line = line
            .push(menu::popover(chip, panel, Align::Start, Message::App(AppMsg::MenuDismissed)))
            .push(
                text("Undefined variable")
                    .size(TEXT_CAPTION)
                    .color(t.text_subtle),
            );
    }
    Some(
        container(line)
            .padding(Padding {
                left: SPACE_LG + METHOD_WIDTH + HAIRLINE + SPACE_LG,
                bottom: SPACE_XS,
                ..Padding::ZERO
            })
            .into(),
    )
}

fn undefined_menu_entries<'a>(name: String) -> Vec<Entry<'a, Message>> {
    let make = |label: &str, scope| {
        Item::new(
            label,
            Message::Request(RequestMsg::VariableCreated {
                name: name.clone(),
                scope,
            }),
        )
        .into()
    };
    vec![
        make("Create in Request", VariableScopeChoice::Request),
        make("Create in Collection", VariableScopeChoice::Collection),
        make("Create in Environment", VariableScopeChoice::Environment),
        make("Create in Global", VariableScopeChoice::Global),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::environment::AppEnvironment;

    fn env(id: &str, name: &str) -> AppEnvironment {
        AppEnvironment {
            id: id.to_owned(),
            name: name.to_owned(),
            variables: Vec::new(),
            is_active: false,
            color: None,
            parent_id: None,
        }
    }

    #[test]
    fn hover_maps_x_to_the_placeholder_under_it() {
        let text_left = SPACE_LG + METHOD_WIDTH + HAIRLINE + SPACE_LG;
        let url = "{{host}}/api";
        let x = text_left + 2.0 * GLYPH_WIDTH;
        assert_eq!(hovered_placeholder(url, x).as_deref(), Some("host"));
        assert_eq!(hovered_placeholder(url, text_left + 20.0 * GLYPH_WIDTH), None);
    }

    #[test]
    fn the_highlighter_colors_resolved_and_undefined_placeholders() {
        use crate::domain::environment::EnvVariable;
        use iced_core::text::Highlighter;
        let dir = crate::test_support::TempDir::new("url-highlight");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let mut environment = env("e", "Local");
        environment.is_active = true;
        environment.variables = vec![EnvVariable::new("host".into(), "https://env.test".into())];
        state.environments.push(environment);
        let tab = RequestTabState::new();
        let scope = state.scope_for_tab(&tab, state.active_env());
        let t = state.tokens();
        let highlighter = UrlHighlighter::new(&UrlHighlightSettings {
            scope,
            resolved: t.status.success,
            unresolved: t.status.error,
        });
        let spans = highlighter.spans("{{host}}/{{missing}}");
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].1, t.status.success);
        assert_eq!(spans[1].1, t.status.error);
        assert_eq!(&"{{host}}/{{missing}}"[spans[1].0.clone()], "{{missing}}");
    }
}
