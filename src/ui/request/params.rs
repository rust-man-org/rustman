//! The Params tab: a key-value table kept in sync with the URL's query.

use iced::Element;

use crate::message::{Message, RequestMsg, RowEdit, Rows};
use crate::state::tabs::RequestTabState;
use crate::ui::components::kv_table::{Actions, Row, kv_table};
use crate::ui::components::scroll;
use crate::ui::theme::Tokens;
use crate::ui::widgets::kv_table as bulk;

const HELP: &str =
    crate::i18n::key("Query parameters stay in sync with the URL. Type ?key=value there, or add a row here.");

const ACTIONS: Actions<Message> = Actions {
    toggle: |i| Message::Request(RequestMsg::Row(Rows::Params, RowEdit::Toggled(i))),
    key: |i, s| Message::Request(RequestMsg::Row(Rows::Params, RowEdit::KeyChanged(i, s))),
    value: |i, s| Message::Request(RequestMsg::Row(Rows::Params, RowEdit::ValueChanged(i, s))),
    remove: |i| Message::Request(RequestMsg::Row(Rows::Params, RowEdit::Removed(i))),
    append: |field, s| Message::Request(RequestMsg::RowAppended(Rows::Params, field, s)),
    paste: Message::pasted,
};

pub fn view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    if let Some(content) = &tab.params_bulk {
        return bulk::bulk_panel(
            content,
            |a| Message::Request(RequestMsg::Row(Rows::Params, RowEdit::BulkEdited(a))),
            Message::Request(RequestMsg::Row(Rows::Params, RowEdit::BulkToggled)),
        );
    }
    let rows = tab
        .params
        .iter()
        .map(|p| Row {
            id: p.id.as_str(),
            enabled: p.enabled,
            key: p.key.as_str(),
            value: p.value.as_str(),
            suffix: None,
        })
        .collect();
    scroll::vertical(t, kv_table(t, rows, ACTIONS, crate::i18n::tr("Add parameter"), Some(crate::i18n::tr(HELP)))).into()
}
