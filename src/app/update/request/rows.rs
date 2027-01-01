//! Edits to the headers and params tables, as rows or as bulk text.

use iced::Task;
use iced::widget::text_editor::Content;

use crate::app::AppState;
use crate::domain::request::{KeyValue, sync_url_from_params};
use crate::message::{KvField, Message, RequestMsg, RowEdit, Rows};
use crate::state::tabs::RequestTabState;

use super::handle;
use super::undo::{EditClass, edit_class};

pub(super) fn edit(tab: &mut RequestTabState, table: Rows, edit: RowEdit) {
    // A new row is empty, so it isn't in the URL yet.
    let in_url = table == Rows::Params && !matches!(edit, RowEdit::Added);
    if change(tab, table, edit) {
        tab.modified = true;
        if in_url {
            tab.set_url(sync_url_from_params(&tab.url, &tab.params));
        }
    }
}

/// Makes the edit and tells whether it changed a row. One removed since the
/// message was made (a double click on ×) is gone: its messages change
/// nothing.
fn change(tab: &mut RequestTabState, table: Rows, edit: RowEdit) -> bool {
    let params = table == Rows::Params;
    let (rows, bulk) = match table {
        Rows::Headers => (&mut tab.headers, &mut tab.headers_bulk),
        Rows::Params => (&mut tab.params, &mut tab.params_bulk),
    };
    let on_row = |rows: &mut [KeyValue], id: &str, change: &dyn Fn(&mut KeyValue)| {
        rows.iter_mut().find(|r| r.id == id).map(change).is_some()
    };
    match edit {
        RowEdit::Toggled(id) => on_row(rows, &id, &|r| r.enabled = !r.enabled),
        RowEdit::KeyChanged(id, key) => on_row(rows, &id, &|r| r.key.clone_from(&key)),
        RowEdit::ValueChanged(id, value) => on_row(rows, &id, &|r| r.value.clone_from(&value)),
        RowEdit::Added => {
            rows.push(KeyValue::new_empty());
            true
        }
        RowEdit::Removed(id) => {
            let before = rows.len();
            rows.retain(|r| r.id != id);
            rows.len() != before
        }
        RowEdit::BulkToggled => {
            toggle_bulk_editor(bulk, rows, params);
            false
        }
        RowEdit::BulkEdited(action) => {
            let Some(content) = bulk else { return false };
            let edits = action.is_edit();
            content.perform(action);
            if edits {
                *rows = parse_bulk_kv(&content.text(), params);
            }
            edits
        }
    }
}

/// Lands what was typed into a table's placeholder row in a new row, and
/// moves the focus there.
pub(super) fn append(state: &mut AppState, table: Rows, field: KvField, text: String) -> Task<Message> {
    let _ = handle(state, RequestMsg::Row(table, RowEdit::Added));
    let tab = state.tabs.active_tab();
    let rows = match table {
        Rows::Headers => &tab.headers,
        Rows::Params => &tab.params,
    };
    let Some(row) = rows.last().map(|r| r.id.clone()) else { return Task::none() };
    let focus = focus_cell(&row, field);
    let typed = match field {
        KvField::Key => RowEdit::KeyChanged(row, text),
        KvField::Value => RowEdit::ValueChanged(row, text),
    };
    Task::batch([type_into_added_row(state, RequestMsg::Row(table, typed)), focus])
}

/// Moves the focus into `field` of the row an append just made, cursor at
/// the end, so typing carries on there: the placeholder the first key went
/// into is a row further down by the next frame.
fn focus_cell(row_id: &str, field: KvField) -> Task<Message> {
    let id = crate::ui::components::kv_table::input_id(row_id, field);
    iced::widget::operation::focus(id.clone()).chain(iced::widget::operation::move_cursor_to_end(id))
}

/// Rewrites an open bulk editor from its rows after they changed outside
/// it: the editor's next edit turns its whole text back into rows.
pub(super) fn show_rows_in_bulk_editors(tab: &mut RequestTabState) {
    if tab.headers_bulk.is_some() {
        tab.headers_bulk = Some(Content::with_text(&serialize_bulk_kv(&tab.headers, false)));
    }
    if tab.params_bulk.is_some() {
        tab.params_bulk = Some(Content::with_text(&serialize_bulk_kv(&tab.params, true)));
    }
}

/// Opens a bulk editor on `rows`, or closes it. Its edits became rows as
/// they were typed, so closing only hides it: parsing the text again would
/// rewrite rows a line can't hold exactly.
fn toggle_bulk_editor(
    bulk: &mut Option<Content>,
    rows: &[KeyValue],
    params: bool,
) {
    if bulk.take().is_none() {
        *bulk = Some(Content::with_text(&serialize_bulk_kv(rows, params)));
    }
}

/// Lands what was typed into a table's placeholder row in the row that made:
/// the step that added the row also takes that typing and what follows it.
fn type_into_added_row(state: &mut AppState, edit: RequestMsg) -> Task<Message> {
    let tab = state.tabs.active_tab_mut();
    if let EditClass::Coalesce(kind, _) = edit_class(tab, &edit) {
        tab.last_edit = Some(kind);
    }
    handle(state, edit)
}

/// Parse a bulk-edit text block into key/value rows. One entry per line,
/// `Key: Value` (params also accept `key=value`, and spell line breaks
/// `%0A`/`%0D`); a leading `#` disables the row.
fn parse_bulk_kv(text: &str, params: bool) -> Vec<KeyValue> {
    let unescape = |s: &str| if params { unescape_line_breaks(s) } else { s.to_owned() };
    text.lines()
        .filter_map(|raw| {
            let line = raw.trim();
            if line.is_empty() {
                return None;
            }
            let (enabled, line) = match line.strip_prefix('#') {
                Some(rest) => (false, rest.trim()),
                None => (true, line),
            };
            let sep = if params {
                line.find([':', '='])
            } else {
                line.find(':')
            };
            let (key, value) = match sep {
                Some(i) => (line[..i].trim(), line[i + 1..].trim()),
                None => (line, ""),
            };
            if key.is_empty() {
                return None;
            }
            Some(KeyValue {
                id: uuid::Uuid::new_v4().to_string(),
                key: unescape(key),
                value: unescape(value),
                enabled,
            })
        })
        .collect()
}

fn serialize_bulk_kv(items: &[KeyValue], params: bool) -> String {
    let escape = |s: &str| if params { escape_line_breaks(s) } else { s.to_owned() };
    items
        .iter()
        .filter(|kv| !kv.key.is_empty() || !kv.value.is_empty())
        .map(|kv| {
            let prefix = if kv.enabled { "" } else { "# " };
            format!("{prefix}{}: {}", escape(&kv.key), escape(&kv.value))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `s` for one line of the params bulk text: a query value can decode to a
/// line break, which would split its row in two. A `%` that would read as
/// an escape is written `%25`.
fn escape_line_breaks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        match c {
            '\n' => out.push_str("%0A"),
            '\r' => out.push_str("%0D"),
            '%' if line_escape(&s[i..]).is_some() => out.push_str("%25"),
            c => out.push(c),
        }
    }
    out
}

fn unescape_line_breaks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let (c, len) = line_escape(rest).map_or(('%', 1), |c| (c, 3));
        out.push(c);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

/// The character the bulk-text escape at the start of `s` stands for.
fn line_escape(s: &str) -> Option<char> {
    match s.get(..3)?.to_ascii_uppercase().as_str() {
        "%0A" => Some('\n'),
        "%0D" => Some('\r'),
        "%25" => Some('%'),
        _ => None,
    }
}

#[cfg(test)]
mod stale_row_tests {
    use super::*;
    use crate::message::FormMsg;
    use crate::test_support::TempDir;

    #[test]
    fn a_message_for_a_removed_row_never_lands_on_another() {
        let dir = TempDir::new("stale-rows");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        for _ in 0..2 {
            let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::Added));
            let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::Added));
        }
        let tab = state.tabs.active_tab();
        let (header, param) = (tab.headers[0].id.clone(), tab.params[0].id.clone());
        for _ in 0..2 {
            let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::Removed(header.clone())));
            let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::Removed(param.clone())));
        }
        for msg in [
            RequestMsg::Row(Rows::Headers, RowEdit::Toggled(header.clone())),
            RequestMsg::Row(Rows::Headers, RowEdit::KeyChanged(header.clone(), "k".into())),
            RequestMsg::Row(Rows::Headers, RowEdit::ValueChanged(header, "v".into())),
            RequestMsg::Row(Rows::Params, RowEdit::Toggled(param.clone())),
            RequestMsg::Row(Rows::Params, RowEdit::KeyChanged(param.clone(), "k".into())),
            RequestMsg::Row(Rows::Params, RowEdit::ValueChanged(param, "v".into())),
        ] {
            let _ = handle(&mut state, msg);
        }
        let tab = state.tabs.active_tab();
        assert_eq!((tab.headers.len(), tab.params.len()), (1, 1), "the double remove took one row each");
        let untouched = |r: &KeyValue| r.enabled && r.key.is_empty() && r.value.is_empty();
        assert!(untouched(&tab.headers[0]) && untouched(&tab.params[0]), "the next row was left alone");
    }

    #[test]
    fn a_message_for_a_removed_form_row_never_lands_on_another() {
        use crate::domain::request::FormFieldType;
        let dir = TempDir::new("stale-form-rows");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        for _ in 0..2 {
            let _ = handle(&mut state, RequestMsg::Form(FormMsg::Added));
        }
        let first = state.tabs.active_tab().form_fields[0].id.clone();
        for _ in 0..2 {
            let _ = handle(&mut state, RequestMsg::Form(FormMsg::Removed(first.clone())));
        }
        for msg in [
            RequestMsg::Form(FormMsg::KeyChanged(first.clone(), "k".into())),
            RequestMsg::Form(FormMsg::ValueChanged(first.clone(), "v".into())),
            RequestMsg::Form(FormMsg::TypeToggled(first)),
        ] {
            let _ = handle(&mut state, msg);
        }
        let fields = &state.tabs.active_tab().form_fields;
        assert_eq!(fields.len(), 1, "the double remove took one row");
        let next = &fields[0];
        assert!(next.key.is_empty() && next.value.is_empty() && next.field_type == FormFieldType::Text);
    }
}

#[cfg(test)]
mod append_tests {
    use super::*;
    use crate::test_support::TempDir;

    /// Types `text` into a table's placeholder `field` the way the cells
    /// see it: the first key appends a row, the rest edit that row.
    fn type_into_placeholder(
        state: &mut AppState,
        text: &str,
        append: fn(KvField, String) -> RequestMsg,
        edit: fn(String, String) -> RequestMsg,
        rows: fn(&RequestTabState) -> &[KeyValue],
        field: KvField,
    ) {
        let mut typed = String::new();
        for (i, c) in text.chars().enumerate() {
            typed.push(c);
            if i == 0 {
                let focus = handle(state, append(field, typed.clone()));
                assert!(focus.units() > 0, "the append moves the focus");
            } else {
                let id = rows(state.tabs.active_tab()).last().unwrap().id.clone();
                let _ = handle(state, edit(id, typed.clone()));
            }
        }
    }

    #[test]
    fn typing_into_the_placeholder_builds_one_row_and_follows_it() {
        let dir = TempDir::new("kv-append");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        type_into_placeholder(&mut state, "abc", |field, text| RequestMsg::RowAppended(Rows::Params, field, text), |id, text| RequestMsg::Row(Rows::Params, RowEdit::KeyChanged(id, text)), |t| &t.params, KvField::Key);
        type_into_placeholder(&mut state, "xyz", |field, text| RequestMsg::RowAppended(Rows::Headers, field, text), |id, text| RequestMsg::Row(Rows::Headers, RowEdit::ValueChanged(id, text)), |t| &t.headers, KvField::Value);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.params.len(), 1);
        assert_eq!(tab.params[0].key, "abc");
        assert_eq!(tab.headers.len(), 1);
        assert_eq!(tab.headers[0].value, "xyz");
        assert!(tab.url.ends_with("?abc"), "the URL follows: {}", tab.url);
    }
}

#[cfg(test)]
mod bulk_edit_tests {
    use super::*;
    use crate::message::CommandMsg;
    use crate::test_support::TempDir;
    use iced::widget::text_editor::{Action, Edit, Motion};

    #[test]
    fn params_bulk_edit_keeps_a_value_holding_a_line_break() {
        let dir = TempDir::new("bulk-line-break");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let url = "https://x.test/?q=a%0Ab&flag";
        let _ = handle(&mut state, RequestMsg::UrlChanged(url.into()));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkToggled));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkToggled));
        assert_eq!(state.tabs.active_tab().url, url, "opening and closing changes nothing");

        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkToggled));
        for action in [Action::Move(Motion::DocumentEnd), Action::Edit(Edit::Insert('1'))] {
            let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkEdited(action)));
        }
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkToggled));
        assert_eq!(state.tabs.active_tab().url, "https://x.test/?q=a%0Ab&flag=1", "an edit on another line");
    }

    fn bulk_text(bulk: &Option<Content>) -> String {
        bulk.as_ref().map(Content::text).unwrap_or_default()
    }

    #[test]
    fn a_url_edit_shows_in_an_open_params_bulk_editor() {
        let dir = TempDir::new("bulk-url-edit");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let _ = handle(&mut state, RequestMsg::UrlChanged("https://x.test/?q=a".into()));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkToggled));
        let _ = handle(&mut state, RequestMsg::UrlChanged("https://x.test/?q=a&page=2".into()));
        assert_eq!(bulk_text(&state.tabs.active_tab().params_bulk), "q: a\npage: 2");
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkEdited(Action::Move(Motion::DocumentEnd))));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkEdited(Action::Edit(Edit::Insert('0')))));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkToggled));
        assert_eq!(state.tabs.active_tab().url, "https://x.test/?q=a&page=20");
    }

    #[test]
    fn a_pasted_command_shows_in_open_bulk_editors() {
        let dir = TempDir::new("bulk-import");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::Added));
        let id = state.tabs.active_tab().headers[0].id.clone();
        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::KeyChanged(id, "X-Old".into())));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::BulkToggled));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkToggled));
        let _ = handle(&mut state, RequestMsg::Command(CommandMsg::Curl("curl 'https://y.test/?a=1' -H 'X-New: 1'".into())));
        let tab = state.tabs.active_tab();
        assert_eq!((bulk_text(&tab.headers_bulk).as_str(), bulk_text(&tab.params_bulk).as_str()), ("X-New: 1", "a: 1"));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::BulkEdited(Action::Move(Motion::DocumentEnd))));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::BulkEdited(Action::Edit(Edit::Insert('0')))));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::BulkToggled));
        let headers: Vec<_> = state.tabs.active_tab().headers.iter().map(|h| (h.key.as_str(), h.value.as_str())).collect();
        assert_eq!(headers, [("X-New", "10")]);
    }

    #[test]
    fn line_break_escapes_round_trip() {
        assert_eq!(escape_line_breaks("a\r\nb"), "a%0D%0Ab");
        assert_eq!(escape_line_breaks("100% %41"), "100% %41");
        for s in ["a\nb", "%0A", "%250a", "%%0D", "50%2", "%25\n", "é%"] {
            assert_eq!(unescape_line_breaks(&escape_line_breaks(s)), s);
        }
    }
}
