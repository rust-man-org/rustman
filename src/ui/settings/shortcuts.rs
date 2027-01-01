use std::sync::LazyLock;

use iced::widget::{column, container, row, text};
use iced::{Alignment, Element, Length};

use crate::message::Message;
use crate::ui::components::tooltip::shortcut;
use crate::ui::components::Surface;
use crate::ui::components::kbd::{KeyCap, kbd};
use crate::ui::theme::{CONTROL_LG, TEXT_MD, Tokens};

use super::rule;

/// What each shortcut does, its keys, and whether they take the platform modifier.
const SHORTCUTS: [(&str, &str, bool); 13] = [
    (crate::i18n::key("Send request"), "Enter", true),
    (crate::i18n::key("New tab"), "T", true),
    (crate::i18n::key("Close tab"), "W", true),
    (crate::i18n::key("Save request"), "S", true),
    (crate::i18n::key("Search or run a command"), "K", true),
    (crate::i18n::key("Focus the URL"), "L", true),
    (crate::i18n::key("Find in the response"), "F", true),
    (crate::i18n::key("Copy as cURL"), "E", true),
    (crate::i18n::key("Import cURL from the clipboard"), "I", true),
    (crate::i18n::key("Next tab"), "Tab", true),
    (crate::i18n::key("Switch to tab 1–9"), "Alt 1–9", false),
    (crate::i18n::key("Zoom in, out, reset"), "= − 0", true),
    (crate::i18n::key("Close a dialog or menu"), "Esc", false),
];

/// The key labels, with the platform modifier where it applies.
static KEYS: LazyLock<Vec<String>> = LazyLock::new(|| {
    SHORTCUTS
        .iter()
        .map(|&(_, keys, with_modifier)| if with_modifier { shortcut(keys) } else { keys.to_owned() })
        .collect()
});

pub fn view<'a>(t: &'static Tokens) -> Element<'a, Message> {
    let mut list = column![];
    for (i, ((action, ..), keys)) in SHORTCUTS.iter().zip(KEYS.iter()).enumerate() {
        if i > 0 {
            list = list.push(rule(t));
        }
        list = list.push(
            container(
                row![
                    text(crate::i18n::tr(action)).size(TEXT_MD).color(t.text).width(Length::Fill),
                    kbd(t, KeyCap::Text(keys), Surface::Raised),
                ]
                .align_y(Alignment::Center),
            )
            .height(CONTROL_LG)
            .align_y(Alignment::Center),
        );
    }
    list.into()
}
