use iced::widget::{column, container, text, text_editor, text_input};
use iced::{Background, Border, Element, Length};

use crate::app::AppState;
use crate::message::{Message, SettingsMsg, WindowMsg};
use crate::ui::components::{Surface, field};
use crate::ui::theme::{
    CONTROL_MD, HAIRLINE, LINE_SM, MONO, RADIUS_SM, SPACE_2XL, SPACE_MD, SPACE_XL, SPACE_XS,
    TEXT_SM, Tokens, UI_FONT_MEDIUM, line,
};

use super::{rows, section, setting_row, switch};

const TIMEOUT_FIELD: f32 = 120.0;
const SCRIPT_HEIGHT: f32 = 120.0;

pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let timeout = text_input("30000", &state.default_timeout_text)
        .on_input(|v| Message::Settings(SettingsMsg::DefaultTimeoutChanged(v)))
        .size(TEXT_SM)
        .padding([SPACE_XS + 1.0, SPACE_MD])
        .width(TIMEOUT_FIELD)
        .style(move |_, s| field::field_on(t, s, Surface::Raised));
    let scripts = column![
        script(t, crate::i18n::tr("Pre-request"), text_editor(&state.global_pre_request_editor).on_action(|a| {
            Message::Settings(SettingsMsg::GlobalPreRequestScriptEdited(a))
        })),
        script(t, crate::i18n::tr("Test"), text_editor(&state.global_test_editor).on_action(|a| {
            Message::Settings(SettingsMsg::GlobalTestScriptEdited(a))
        })),
    ]
    .spacing(SPACE_XL);
    let content = column![
        rows(
            t,
            vec![
                setting_row(
                    t,
                    crate::i18n::tr("Use system title bar"),
                    crate::i18n::tr("Use your desktop's window frame instead of Rustman's title bar."),
                    switch(t, state.window_prefs.system_title_bar, Message::Window(WindowMsg::SystemTitleBarToggled)),
                ),
                setting_row(
                    t,
                    crate::i18n::tr("Request timeout (ms)"),
                    if state.timeout_overridden() {
                        crate::i18n::tr("Under 1000 or not a number, so requests use 30000.")
                    } else {
                        crate::i18n::tr("For requests without their own. Under 1000 falls back to 30000.")
                    },
                    container(timeout).height(CONTROL_MD).center_y(CONTROL_MD),
                ),
            ],
        ),
        section(
            t,
            crate::i18n::tr("Global scripts"),
            crate::i18n::tr("Run before every request's own pre-request and test scripts, for setup you'd otherwise repeat."),
            scripts,
        ),
    ];
    #[cfg(feature = "mcp")]
    let content = content.push(agent(state, t));
    content.spacing(SPACE_2XL)
    .into()
}

fn script<'a>(
    t: &'static Tokens,
    label: &'static str,
    editor: text_editor::TextEditor<'a, iced::advanced::text::highlighter::PlainText, Message>,
) -> Element<'a, Message> {
    let editor = editor
        .font(MONO)
        .size(TEXT_SM)
        .height(Length::Fill)
        .padding(SPACE_MD)
        .style(move |_, status| text_editor::Style {
            background: Background::Color(t.surface),
            border: Border {
                color: field::field_border(t, Surface::Raised, !matches!(status, text_editor::Status::Active | text_editor::Status::Disabled)),
                width: HAIRLINE,
                radius: RADIUS_SM.into(),
            },
            placeholder: t.text_subtle,
            value: t.text,
            selection: field::selection(t),
        });
    column![
        text(label).size(TEXT_SM).line_height(line(LINE_SM)).font(UI_FONT_MEDIUM).color(t.on_raised.text_muted),
        container(editor).height(SCRIPT_HEIGHT),
    ]
    .spacing(SPACE_XS + 2.0)
    .into()
}

#[cfg(feature = "mcp")]
fn agent<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    use crate::ui::components::button::{Size, Variant, button_on};
    let action = |label: &'a str, msg| {
        button_on(t, Surface::Raised, label, Variant::Secondary, Size::Regular)
            .on_press(Message::Settings(msg))
    };
    let mut controls = column![].spacing(SPACE_MD);
    let hint = if let Some(session) = &state.chrome.agent {
        if let Some(scope) = state.collections.iter().find(|c| c.id == session.scope) {
            controls = controls.push(text(&scope.name).size(TEXT_SM));
        }
        if !state.chrome.agent_ready {
            controls = controls.push(action(crate::i18n::tr("Copy pairing code"), SettingsMsg::CopyPairCode));
        }
        controls = controls.push(action(crate::i18n::tr("Disconnect"), SettingsMsg::DisconnectAgent));
        if state.chrome.agent_ready {
            crate::i18n::tr("Connected. Close Settings to review agent requests.")
        } else {
            crate::i18n::tr("Pair within two minutes: have your agent's MCP client run rustman mcp with the code in RUSTMAN_MCP_PAIR.")
        }
    } else {
        for scope in &state.collections {
            if crate::app::mcp::eligible(state, &scope.id) {
                controls = controls.push(action(&scope.name, SettingsMsg::PairAgent(scope.id.clone())));
            }
        }
        crate::i18n::tr("Off. Choose a writable collection to start pairing. Each action requires your approval.")
    };
    section(t, crate::i18n::tr("Agent access (MCP)"), hint, controls)
}
