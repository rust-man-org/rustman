//! The request's own settings: its timeout.

use std::time::Duration;

use iced::widget::{column, container, row, text, text_input};
use iced::{Alignment, Element, Length};

use crate::i18n::tr;
use crate::message::{Message, RequestMsg};
use crate::state::tabs::RequestTabState;
use crate::ui::styles;
use crate::ui::theme::{Palette, SPACE_MD, SPACE_XS, TEXT_CAPTION, TEXT_SM};

const FIELD_WIDTH: f32 = 120.0;

pub fn view(tab: &RequestTabState, app_timeout: Duration) -> Element<'_, Message> {
    let changed = |ms| Message::Request(RequestMsg::TimeoutChanged(ms));
    let field = text_input(&app_timeout.as_millis().to_string(), &tab.timeout_text)
        .on_input(changed)
        .on_paste(move |ms| changed(ms).pasted())
        .size(TEXT_SM)
        .padding([6, 10])
        .width(FIELD_WIDTH)
        .style(styles::field_input);
    container(
        column![
            row![text(tr("Request timeout (ms)")).size(TEXT_SM).color(Palette::text_muted()), field]
                .spacing(SPACE_MD)
                .align_y(Alignment::Center),
            text(hint(tab, app_timeout)).size(TEXT_CAPTION).color(Palette::text_subtle()),
        ]
        .spacing(SPACE_XS),
    )
    .padding([12, 14])
    .width(Length::Fill)
    .into()
}

fn hint(tab: &RequestTabState, app_timeout: Duration) -> &'static str {
    // Two defaults tell an ignored value from one that happens to match the app's.
    let own = |default| rustman_core::run::timeout_or(tab.timeout_ms(), default);
    let used = own(app_timeout) == own(Duration::ZERO);
    if tab.timeout_text.trim().is_empty() {
        tr("Empty uses the timeout in the app's settings.")
    } else if used {
        tr("Applies to this request only, in place of the app's timeout.")
    } else {
        tr("Under 1000 or not a number, so the app's timeout is used.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_says_which_timeout_applies() {
        let mut tab = RequestTabState::new();
        for (typed, start) in [("", "Empty"), ("5000", "Applies"), ("30000", "Applies"), ("500", "Under"), ("soon", "Under")] {
            tab.timeout_text = typed.to_owned();
            assert!(hint(&tab, Duration::from_secs(30)).starts_with(start), "{typed}");
        }
    }
}
