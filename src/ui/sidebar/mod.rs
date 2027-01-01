pub mod collections;
pub mod environments;
pub mod git;
pub mod history;
pub mod undo;

use iced::widget::{Space, container, row, text};
use iced::{Alignment, Element, Length, Padding};

use crate::message::Message;
use crate::ui::theme::{
    HAIRLINE, SPACE_LG, SPACE_MD, TAB_STRIP_HEIGHT, TEXT_LG, Tokens, UI_FONT_MEDIUM,
};

/// A panel's title, as tall as the tab strip beside it, with its actions at
/// the end.
fn header<'a>(t: &'static Tokens, title: &'static str, actions: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(
        row![
            text(title).size(TEXT_LG).font(UI_FONT_MEDIUM).color(t.text),
            Space::new().width(Length::Fill),
            actions.into(),
        ]
        .align_y(Alignment::Center),
    )
    .height(TAB_STRIP_HEIGHT - HAIRLINE)
    .padding(Padding {
        left: SPACE_LG,
        right: SPACE_MD,
        ..Padding::ZERO
    })
    .align_y(Alignment::Center)
    .into()
}
