//! The undo history: what each message means for it, and walking it.

use crate::app::AppState;
use crate::message::{AuthEdit, FormMsg, KvField, RequestMsg, RowEdit, Rows};
use crate::state::tabs::{EditKind, Keeps, RequestTabState, editor_message_edits_content};

use super::rows::show_rows_in_bulk_editors;

/// Takes one step back (or, `forward`, ahead) in the active tab's history.
/// The tab is unmodified again once it holds what it was last saved as.
pub(super) fn walk_history(state: &mut AppState, forward: bool) {
    let tab = state.tabs.active_tab_mut();
    if tab.step_history(forward) {
        tab.modified = match &tab.saved_as {
            Some(link) => !crate::app::tree::saved_request(&state.requests, link)
                .is_some_and(|saved| tab.matches_saved(Some(saved))),
            None => !tab.matches_saved(None),
        };
        show_rows_in_bulk_editors(tab);
    }
}

/// What an incoming message means for the undo history.
pub(super) enum EditClass {
    /// Changes nothing a step restores (navigation, undo/redo itself, a
    /// pick of what is already picked, a row already gone, …).
    Skip,
    /// Ends a run of typing without recording: a send, a sub-tab switch, or
    /// a paste about to land as a step of its own.
    Break,
    /// A text edit; consecutive edits of the same kind collapse into one entry.
    Coalesce(EditKind, Keeps),
    /// A structural edit (add/remove/toggle/pick) or a paste; always its own entry.
    Discrete(Keeps),
    /// Body text changed in an editor with its own history. Recorded only
    /// while a step would restore body text: undoing an import then reverts
    /// the import alone.
    BodyText,
}

/// Record an undo checkpoint of the request fields *before* a mutating message is
/// applied, coalescing runs of keystrokes in one field into a single entry.
/// Returns whether the message is a paste, which typing after it must not join.
pub(super) fn record_undo(tab: &mut RequestTabState, msg: &RequestMsg) -> bool {
    match edit_class(tab, msg) {
        EditClass::Skip => {}
        EditClass::Break => tab.last_edit = None,
        EditClass::Coalesce(kind, keeps) => {
            if tab.last_edit.as_ref() != Some(&kind) {
                tab.checkpoint(keeps);
                tab.last_edit = Some(kind);
            }
        }
        EditClass::Discrete(keeps) => {
            tab.checkpoint(keeps);
            tab.last_edit = None;
        }
        EditClass::BodyText => {
            if tab.last_edit != Some(EditKind::Body) {
                if tab.history_restores_body() {
                    tab.checkpoint(Keeps::Body);
                }
                tab.last_edit = Some(EditKind::Body);
            }
        }
    }
    use iced::widget::text_editor::{Action, Edit};
    matches!(msg, RequestMsg::Pasted(_) | RequestMsg::UrlEdited(Action::Edit(Edit::Paste(_))))
}

pub(super) fn edit_class(tab: &RequestTabState, msg: &RequestMsg) -> EditClass {
    use crate::domain::request::{ApiKeyLocation, AuthType, KeyValue};
    use EditClass::{Break, Coalesce, Discrete, Skip};
    use EditKind as K;
    use RequestMsg as M;
    use iced::widget::text_editor::{Action, Edit};
    let typed = |now: &str, new: &str, kind: EditKind, keeps: Keeps| if now == new { Skip } else { Coalesce(kind, keeps) };
    let field = |now: &str, new: &str, kind: EditKind| typed(now, new, kind, Keeps::Fields);
    let picked = |changes: bool, keeps: Keeps| if changes { Discrete(keeps) } else { Skip };
    let form = |id: &str| tab.form_fields.iter().find(|f| f.id == id);
    match msg {
        M::UrlChanged(v) => field(&tab.url, v, K::Url),
        // The edit lands through `UrlChanged`; an imported command
        // checkpoints itself.
        M::UrlEdited(Action::Edit(Edit::Paste(_))) | M::Pasted(_) | M::Send | M::TabSelected(_) => Break,
        M::MethodChanged(m) => picked(tab.method != *m, Keeps::Fields),
        M::Row(table, edit) => {
            let (rows, bulk) = match table {
                Rows::Headers => (&tab.headers, &tab.headers_bulk),
                Rows::Params => (&tab.params, &tab.params_bulk),
            };
            let row = |id: &str| rows.iter().find(|r| r.id == id);
            let cell = |id: &String, now: fn(&KeyValue) -> &str, new: &str, column| {
                row(id).map_or(Skip, |r| field(now(r), new, K::Cell(*table, column, id.clone())))
            };
            match edit {
                RowEdit::Added => Discrete(Keeps::Fields),
                RowEdit::Removed(id) | RowEdit::Toggled(id) => picked(row(id).is_some(), Keeps::Fields),
                RowEdit::KeyChanged(id, v) => cell(id, |r| &r.key, v, KvField::Key),
                RowEdit::ValueChanged(id, v) => cell(id, |r| &r.value, v, KvField::Value),
                RowEdit::BulkEdited(Action::Edit(Edit::Paste(_))) if bulk.is_some() => Discrete(Keeps::Fields),
                RowEdit::BulkEdited(action) if bulk.is_some() && action.is_edit() => {
                    Coalesce(K::Bulk(*table), Keeps::Fields)
                }
                RowEdit::BulkEdited(_) | RowEdit::BulkToggled => Skip,
            }
        }
        M::Auth(AuthEdit::BearerToken(v)) => field(&tab.bearer_token, v, K::Bearer),
        M::Auth(AuthEdit::BasicUser(v)) => field(&tab.basic_user, v, K::BasicUser),
        M::Auth(AuthEdit::BasicPass(v)) => field(&tab.basic_pass, v, K::BasicPass),
        M::Auth(AuthEdit::ApiKeyName(v)) => field(&tab.api_key_name, v, K::ApiKeyName),
        M::Auth(AuthEdit::ApiKeyValue(v)) => field(&tab.api_key_value, v, K::ApiKeyValue),
        M::Auth(AuthEdit::Cookies(v)) => field(&tab.cookie_string, v, K::Cookie),
        M::Auth(AuthEdit::JwtSecret(v)) => field(&tab.jwt_secret, v, K::JwtSecret),
        M::Auth(AuthEdit::JwtSubject(v)) => field(&tab.jwt_subject, v, K::JwtSubject),
        M::TimeoutChanged(v) => field(&tab.timeout_text, v, K::Timeout),
        M::Auth(AuthEdit::JwtAlgo(v)) => picked(tab.jwt_algo != *v, Keeps::Fields),
        M::Auth(AuthEdit::Type(v)) => picked(v.parse::<AuthType>().is_ok_and(|a| a != tab.auth_type), Keeps::Fields),
        M::Auth(AuthEdit::ApiKeyLocation(v)) => {
            picked(v.parse::<ApiKeyLocation>().is_ok_and(|l| l != tab.api_key_location), Keeps::Fields)
        }
        M::BodyTypeChanged(b) => picked(tab.body_type != *b, Keeps::Fields),
        M::BodyEdited(m) | M::GraphQLVariablesEdited(m) if editor_message_edits_content(m) => EditClass::BodyText,
        M::FormatBody => EditClass::BodyText,
        M::CommentToggle
            if tab.active_request_tab == crate::message::RequestTab::Body && tab.body_editor.has_keyboard_focus() =>
        {
            EditClass::BodyText
        }
        M::Form(FormMsg::Added) => Discrete(Keeps::Form),
        M::Form(FormMsg::Removed(id)) | M::Form(FormMsg::TypeToggled(id)) => picked(form(id).is_some(), Keeps::Form),
        M::Form(FormMsg::KeyChanged(id, v)) => form(id).map_or(Skip, |f| typed(&f.key, v, K::FormKey(id.clone()), Keeps::Form)),
        M::Form(FormMsg::ValueChanged(id, v)) => form(id).map_or(Skip, |f| typed(&f.value, v, K::FormValue(id.clone()), Keeps::Form)),
        M::Form(FormMsg::ValueEdited(id, iced_code_editor::Message::Paste(_))) => picked(form(id).is_some(), Keeps::Form),
        M::Form(FormMsg::ValueEdited(id, m)) if editor_message_edits_content(m) => {
            form(id).map_or(Skip, |_| Coalesce(K::FormValue(id.clone()), Keeps::Form))
        }
        // Imports and picked files checkpoint the tab they land in
        // (`import_into`, `attach_upload`): it may not be the active one.
        _ => Skip,
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;
    use crate::domain::request::sync_params_from_url;
    use crate::domain::request::BodyType;
    use std::sync::Arc;
    use crate::message::PickedFile;
    use super::super::form::guess_mime;
    use super::super::handle;
    use crate::message::CommandMsg;
    use crate::domain::request::KeyValue;
    use iced_code_editor::Message as EditorMessage;

    /// Bind as `let (_dir, state)` so the state drops before its directory.
    fn app() -> (crate::test_support::TempDir, AppState) {
        let dir = crate::test_support::TempDir::new("undo");
        let state = crate::app::scratch_state(dir.path().to_path_buf());
        (dir, state)
    }

    fn send(state: &mut AppState, msg: RequestMsg) {
        let _ = handle(state, msg);
    }

    /// Makes the active tab show a request saved in a collection.
    fn saved_tab(state: &mut AppState, url: &str) {
        use crate::domain::collection::{Collection, SavedRequest};
        let collection = Collection::new("c".into());
        let mut saved = SavedRequest::new_in(collection.id.clone(), "r".into());
        saved.url = url.into();
        saved.params = sync_params_from_url(url, &[]);
        state.requests.entry(collection.id.clone()).or_default().push(saved.clone());
        state.collections.push(collection);
        state.tabs.open_request(&saved);
    }

    fn row(id: &str) -> KeyValue {
        KeyValue { id: id.into(), ..KeyValue::new_empty() }
    }

    /// Gives `editor` the keyboard, as a click into it would.
    fn focus(editor: &mut iced_code_editor::CodeEditor) {
        editor.request_focus();
        let _ = editor.update(&EditorMessage::CanvasFocusGained);
    }

    /// Bulk edit shows its own text, which becomes the rows again when it
    /// closes; undo and redo must change that text too.
    #[test]
    fn undo_in_bulk_edit_shows_and_keeps_the_undone_rows() {
        use iced::widget::text_editor::{Action, Edit};
        let dir = crate::test_support::TempDir::new("bulk-undo");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let typed = |text: &str| Action::Edit(Edit::Paste(Arc::new(text.to_owned())));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::BulkToggled));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::BulkEdited(typed("X-A: 1"))));
        let _ = handle(&mut state, RequestMsg::Undo);
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkToggled));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkEdited(typed("q=1"))));
        let _ = handle(&mut state, RequestMsg::Undo);
        let tab = state.tabs.active_tab();
        let shown = |bulk: &Option<iced::widget::text_editor::Content>| bulk.as_ref().map(|c| c.text().trim().to_owned());
        assert_eq!(shown(&tab.headers_bulk).as_deref(), Some(""));
        assert_eq!(shown(&tab.params_bulk).as_deref(), Some(""));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::BulkToggled));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Params, RowEdit::BulkToggled));
        let tab = state.tabs.active_tab();
        assert!(tab.headers.is_empty() && tab.params.is_empty(), "{:?} {:?}", tab.headers, tab.params);

        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::BulkToggled));
        let _ = handle(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::BulkEdited(typed("X-B: 2"))));
        let _ = handle(&mut state, RequestMsg::Undo);
        let _ = handle(&mut state, RequestMsg::Redo);
        let tab = state.tabs.active_tab();
        assert_eq!(shown(&tab.headers_bulk).as_deref(), Some("X-B: 2"));
    }

    #[test]
    fn mime_guessed_from_extension() {
        assert_eq!(guess_mime("photo.PNG").as_deref(), Some("image/png"));
        assert_eq!(
            guess_mime("archive.tar.gz").as_deref(),
            Some("application/gzip")
        );
        assert_eq!(guess_mime("noext").as_deref(), None); // falls back to octet-stream
        assert_eq!(guess_mime("weird.xyz").as_deref(), None);
    }

    #[test]
    fn mime_guessed_for_office_documents() {
        assert_eq!(
            guess_mime("report.xlsx").as_deref(),
            Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet")
        );
        assert_eq!(
            guess_mime("legacy.xls").as_deref(),
            Some("application/vnd.ms-excel")
        );
        assert_eq!(
            guess_mime("doc.docx").as_deref(),
            Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document")
        );
        assert_eq!(
            guess_mime("legacy.doc").as_deref(),
            Some("application/msword")
        );
        assert_eq!(
            guess_mime("slides.pptx").as_deref(),
            Some("application/vnd.openxmlformats-officedocument.presentationml.presentation")
        );
        assert_eq!(
            guess_mime("legacy.ppt").as_deref(),
            Some("application/vnd.ms-powerpoint")
        );
    }

    #[test]
    fn coalesces_a_run_in_one_field() {
        let mut tab = RequestTabState::new();
        tab.headers.push(row("h"));
        record_undo(&mut tab, &RequestMsg::Row(Rows::Headers, RowEdit::ValueChanged("h".into(), "a".into())));
        record_undo(&mut tab, &RequestMsg::Row(Rows::Headers, RowEdit::ValueChanged("h".into(), "ab".into())));
        assert_eq!(tab.undo.len(), 1, "same field keystrokes collapse");

        record_undo(&mut tab, &RequestMsg::UrlChanged("x".into()));
        assert_eq!(tab.undo.len(), 2, "a different field starts a new entry");
    }

    #[test]
    fn structural_edits_each_get_an_entry() {
        let mut tab = RequestTabState::new();
        tab.params.push(row("p"));
        record_undo(&mut tab, &RequestMsg::Row(Rows::Headers, RowEdit::Added));
        record_undo(&mut tab, &RequestMsg::Row(Rows::Headers, RowEdit::Added));
        record_undo(&mut tab, &RequestMsg::Row(Rows::Params, RowEdit::Removed("p".into())));
        assert_eq!(tab.undo.len(), 3);
        record_undo(&mut tab, &RequestMsg::Row(Rows::Params, RowEdit::Removed("gone".into())));
        assert_eq!(tab.undo.len(), 3, "a row already removed changes nothing");
    }

    /// Picking what is already picked, or acting on a row already gone,
    /// is no step: it must not clear what redo would bring back either.
    #[test]
    fn edits_that_change_nothing_record_nothing() {
        use crate::domain::request::HttpMethod;
        let mut tab = RequestTabState::new();
        tab.redo.push(tab.edit_snapshot(Keeps::Fields));
        for msg in [
            RequestMsg::MethodChanged(HttpMethod::Get),
            RequestMsg::Auth(AuthEdit::Type("none".into())),
            RequestMsg::Auth(AuthEdit::ApiKeyLocation("header".into())),
            RequestMsg::Auth(AuthEdit::JwtAlgo("HS256".into())),
            RequestMsg::BodyTypeChanged(BodyType::None),
            RequestMsg::Row(Rows::Headers, RowEdit::Removed("gone".into())),
            RequestMsg::Row(Rows::Headers, RowEdit::Toggled("gone".into())),
            RequestMsg::Row(Rows::Headers, RowEdit::KeyChanged("gone".into(), "x".into())),
            RequestMsg::Row(Rows::Params, RowEdit::Toggled("gone".into())),
            RequestMsg::Form(FormMsg::Removed("gone".into())),
            RequestMsg::Form(FormMsg::KeyChanged("gone".into(), "x".into())),
            RequestMsg::Row(Rows::Headers, RowEdit::BulkToggled),
            RequestMsg::Row(Rows::Params, RowEdit::BulkToggled),
            RequestMsg::UrlChanged(String::new()),
        ] {
            record_undo(&mut tab, &msg);
            assert!(tab.undo.is_empty(), "{msg:?} recorded a step");
        }
        assert_eq!(tab.redo.len(), 1);

        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::Auth(AuthEdit::JwtAlgo("HS256".into())));
        assert!(!state.tabs.active_tab().modified, "picking the algorithm in use edits nothing");
    }

    /// Moving the cursor, selecting or clicking in a bulk editor edits
    /// nothing, and neither does opening and closing it: rows keep their
    /// ids, a value without a key survives, the tab stays unmodified.
    #[test]
    fn a_bulk_editor_opened_and_closed_unedited_changes_nothing() {
        use iced::widget::text_editor::{Action, Motion};
        let (_dir, mut state) = app();
        let tab = state.tabs.active_tab_mut();
        tab.headers.push(KeyValue { value: "keyless".into(), ..row("h") });
        tab.set_url("https://x.io/?b=2&a=1".into());
        tab.params = sync_params_from_url(&tab.url, &[]);
        let (headers, params, url) = (tab.headers.clone(), tab.params.clone(), tab.url.clone());
        for table in [Rows::Headers, Rows::Params] {
            send(&mut state, RequestMsg::Row(table, RowEdit::BulkToggled));
            for action in [Action::Move(Motion::Right), Action::SelectAll, Action::Move(Motion::DocumentEnd)] {
                send(&mut state, RequestMsg::Row(table, RowEdit::BulkEdited(action)));
            }
            send(&mut state, RequestMsg::Row(table, RowEdit::BulkToggled));
        }
        let tab = state.tabs.active_tab();
        assert_eq!((&tab.headers, &tab.params, &tab.url), (&headers, &params, &url));
        assert!(!tab.modified);
        assert!(tab.undo.is_empty());
    }

    #[test]
    fn a_send_or_a_sub_tab_switch_ends_a_run_of_typing() {
        let mut tab = RequestTabState::new();
        for (url, end) in [("a", RequestMsg::Send), ("ab", RequestMsg::TabSelected(crate::message::RequestTab::Headers))] {
            record_undo(&mut tab, &RequestMsg::UrlChanged(url.into()));
            tab.url = url.into();
            record_undo(&mut tab, &end);
        }
        record_undo(&mut tab, &RequestMsg::UrlChanged("abc".into()));
        assert_eq!(tab.undo.len(), 3);
    }

    #[test]
    fn typing_after_a_save_is_a_step_of_its_own() {
        let (_dir, mut state) = app();
        saved_tab(&mut state, "https://x.io");
        send(&mut state, RequestMsg::UrlChanged("https://x.io/a".into()));
        send(&mut state, RequestMsg::SaveRequest);
        assert!(!state.tabs.active_tab().modified);
        send(&mut state, RequestMsg::UrlChanged("https://x.io/ab".into()));
        send(&mut state, RequestMsg::Undo);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.url, "https://x.io/a", "undo stops where the save was");
        assert!(!tab.modified, "back to what was saved");
    }

    #[test]
    fn a_paste_is_a_step_of_its_own() {
        use iced::widget::text_editor::{Action, Edit};
        let (_dir, mut state) = app();
        state.tabs.active_tab_mut().headers.push(row("h"));
        for value in ["a", "a-pasted", "a-pastedb"] {
            let edit = RequestMsg::Row(Rows::Headers, RowEdit::KeyChanged("h".into(), value.into()));
            send(&mut state, if value == "a-pasted" { RequestMsg::Pasted(Box::new(edit)) } else { edit });
        }
        assert_eq!(state.tabs.active_tab().undo.len(), 3, "typing, the paste, typing");
        for action in [Edit::Insert('x'), Edit::Paste(Arc::new("yz".into())), Edit::Insert('w')] {
            send(&mut state, RequestMsg::UrlEdited(Action::Edit(action)));
        }
        let tab = state.tabs.active_tab();
        assert_eq!(tab.url, "xyzw");
        assert_eq!(tab.undo.len(), 6, "the URL bar paste is one step too");
    }

    #[test]
    fn typing_into_the_placeholder_row_is_one_step() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::RowAppended(Rows::Headers, crate::message::KvField::Key, "a".into()));
        let id = state.tabs.active_tab().headers[0].id.clone();
        send(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::KeyChanged(id, "ab".into())));
        assert_eq!(state.tabs.active_tab().undo.len(), 1);
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().headers.is_empty(), "one undo takes the row and its typing");
    }

    #[test]
    fn body_type_and_form_edits_are_undone_one_step_at_a_time() {
        let (_dir, mut state) = app();
        let tab_id = state.tabs.active_tab().id.clone();
        send(&mut state, RequestMsg::BodyTypeChanged(BodyType::FormData));
        send(&mut state, RequestMsg::Form(FormMsg::Added));
        let id = state.tabs.active_tab().form_fields[0].id.clone();
        send(&mut state, RequestMsg::Form(FormMsg::KeyChanged(id.clone(), "a".into())));
        send(&mut state, RequestMsg::Form(FormMsg::KeyChanged(id.clone(), "ab".into())));
        send(&mut state, RequestMsg::Form(FormMsg::ValueChanged(id.clone(), "1".into())));
        send(&mut state, RequestMsg::Form(FormMsg::TypeToggled(id.clone())));
        let file = Ok(PickedFile { name: "a.txt".into(), base64: "aGk=".into() });
        send(&mut state, RequestMsg::Form(FormMsg::FilePicked { tab_id, field_id: id, pasted_path: None, file }));
        send(&mut state, RequestMsg::Form(FormMsg::Added));
        let added = state.tabs.active_tab().form_fields[1].id.clone();
        send(&mut state, RequestMsg::Form(FormMsg::Removed(added)));

        let field = |state: &AppState| state.tabs.active_tab().form_fields.first().cloned();
        let mut undo = |check: &dyn Fn(&AppState) -> bool, what: &str| {
            send(&mut state, RequestMsg::Undo);
            assert!(check(&state), "undo brought back {what}");
        };
        undo(&|s| s.tabs.active_tab().form_fields.len() == 2, "the removed row");
        undo(&|s| s.tabs.active_tab().form_fields.len() == 1, "one row");
        undo(&|s| field(s).is_some_and(|f| f.file_name.is_none()), "no file");
        undo(&|s| field(s).is_some_and(|f| f.field_type == crate::domain::request::FormFieldType::Text), "a text row");
        undo(&|s| field(s).is_some_and(|f| f.value.is_empty() && f.key == "ab"), "the typed key alone");
        undo(&|s| field(s).is_some_and(|f| f.key.is_empty()), "an empty key");
        undo(&|s| s.tabs.active_tab().form_fields.is_empty(), "no rows");
        undo(&|s| s.tabs.active_tab().body_type == BodyType::None, "no body");
        assert!(state.tabs.active_tab().is_pristine());
    }

    #[test]
    fn an_edit_in_an_expanded_form_value_is_undoable() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::Form(FormMsg::Added));
        let id = state.tabs.active_tab().form_fields[0].id.clone();
        send(&mut state, RequestMsg::Form(FormMsg::ValueChanged(id.clone(), "line\nvalue".into())));
        send(&mut state, RequestMsg::Form(FormMsg::ExpandToggled(id.clone())));
        send(&mut state, RequestMsg::Form(FormMsg::ValueEdited(id.clone(), EditorMessage::SelectAll)));
        send(&mut state, RequestMsg::Form(FormMsg::ValueEdited(id, EditorMessage::Paste("edited".into()))));
        assert_eq!(state.tabs.active_tab().form_fields[0].value, "edited");
        send(&mut state, RequestMsg::Undo);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.form_fields[0].value, "line\nvalue");
        let viewer = &tab.form_viewers[&tab.form_fields[0].id];
        assert_eq!(viewer.editor().content(), "line\nvalue", "the open editor shows the restored value");
    }

    /// Body typed after an import is a step of its own: undoing the import
    /// never takes it along, so it can't be lost to the next edit.
    #[test]
    fn body_typed_after_an_import_is_undone_before_the_import() {
        let (_dir, mut state) = app();
        state.tabs.active_tab_mut().reset_body_editor("old");
        send(&mut state, RequestMsg::Command(CommandMsg::Curl("curl https://new.io -d 'imported'".into())));
        send(&mut state, RequestMsg::BodyEdited(EditorMessage::SelectAll));
        send(&mut state, RequestMsg::BodyEdited(EditorMessage::Paste("typed".into())));
        let body = |state: &AppState| state.tabs.active_tab().body_editor.content();

        send(&mut state, RequestMsg::Undo);
        assert_eq!(body(&state), "imported", "the typing goes first");
        assert_eq!(state.tabs.active_tab().url, "https://new.io");
        send(&mut state, RequestMsg::Undo);
        assert_eq!(body(&state), "old");
        send(&mut state, RequestMsg::Redo);
        send(&mut state, RequestMsg::Redo);
        assert_eq!(body(&state), "typed");
    }

    #[test]
    fn steps_that_would_change_nothing_are_skipped() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::UrlChanged("a".into()));
        send(&mut state, RequestMsg::TabSelected(crate::message::RequestTab::Headers));
        send(&mut state, RequestMsg::UrlChanged("ab".into()));
        send(&mut state, RequestMsg::UrlChanged("a".into()));
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().url.is_empty(), "one undo, one visible change");
    }

    #[test]
    fn undoing_back_to_what_was_saved_clears_modified() {
        let (_dir, mut state) = app();
        saved_tab(&mut state, "https://x.io/users?page=1&q=a");
        send(&mut state, RequestMsg::UrlChanged("https://x.io/users?page=2&q=a".into()));
        assert!(state.tabs.active_tab().modified);
        send(&mut state, RequestMsg::Undo);
        assert!(!state.tabs.active_tab().modified, "params rebuilt on open still match the saved ones");
        send(&mut state, RequestMsg::Redo);
        assert!(state.tabs.active_tab().modified);

        send(&mut state, RequestMsg::Undo);
        send(&mut state, RequestMsg::BodyEdited(EditorMessage::Paste("typed".into())));
        send(&mut state, RequestMsg::Row(Rows::Headers, RowEdit::Added));
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().modified, "the body still differs");
    }

    #[test]
    fn a_typed_timeout_is_undone_in_one_step_and_survives_a_save() {
        let dir = crate::test_support::TempDir::new("timeout-undo");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        for typed in ["4", "45", "4500"] {
            let _ = handle(&mut state, RequestMsg::TimeoutChanged(typed.to_owned()));
        }
        let tab = state.tabs.active_tab();
        assert!(tab.modified && !tab.matches_saved(None));
        let saved = crate::domain::collection::SavedRequest::from(tab.to_request());
        assert_eq!(saved.timeout_ms, Some(4_500));
        assert_eq!(RequestTabState::from_saved(&saved).timeout_text, "4500");
        let _ = handle(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().timeout_text, "");
    }

    #[test]
    fn undoing_every_edit_of_a_new_tab_leaves_it_pristine() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::UrlChanged("https://x.io".into()));
        send(&mut state, RequestMsg::MethodChanged(crate::domain::request::HttpMethod::Post));
        send(&mut state, RequestMsg::Undo);
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().is_pristine());
    }

    /// With the body editor focused but holding no history of its own (an
    /// import just rebuilt it), undo goes to the request and takes the
    /// import back; once the editor has history, undo is the editor's.
    #[test]
    fn undo_in_a_body_editor_rebuilt_by_an_import_undoes_the_import() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::Command(CommandMsg::Curl("curl https://new.io -d 'imported'".into())));
        let tab = state.tabs.active_tab_mut();
        assert_eq!(tab.active_request_tab, crate::message::RequestTab::Body);
        focus(&mut tab.body_editor);
        assert!(!state.code_editor_keeps_history_key(false), "the request undoes the import");
        assert!(state.code_editor_keeps_history_key(true), "nothing to redo: the editor keeps the key");

        send(&mut state, RequestMsg::BodyEdited(EditorMessage::Paste("typed".into())));
        focus(&mut state.tabs.active_tab_mut().body_editor);
        assert!(state.code_editor_keeps_history_key(false), "the editor undoes its own typing");
    }

    /// A format too large to paste through the editor rebuilds it behind a
    /// request step, as an import does: undo in the body takes it back.
    #[test]
    fn undo_in_a_body_editor_rebuilt_by_a_large_format_undoes_the_format() {
        let (_dir, mut state) = app();
        let tab = state.tabs.active_tab_mut();
        tab.active_request_tab = crate::message::RequestTab::Body;
        tab.reset_body_editor("{}");
        let _ = tab.replace_body_text(format!("{{}}{}", " ".repeat(crate::consts::BODY_PASTE_LIMIT)));
        focus(&mut tab.body_editor);
        assert!(!state.code_editor_keeps_history_key(false));
        send(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().body_editor.content(), "{}");
    }

    #[test]
    fn an_expanded_form_value_keeps_undo_for_itself() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::BodyTypeChanged(BodyType::FormData));
        send(&mut state, RequestMsg::Form(FormMsg::Added));
        let id = state.tabs.active_tab().form_fields[0].id.clone();
        send(&mut state, RequestMsg::Form(FormMsg::ExpandToggled(id.clone())));
        let tab = state.tabs.active_tab_mut();
        tab.active_request_tab = crate::message::RequestTab::Body;
        tab.form_viewers[&id].editor().request_focus();
        let _ = tab.update_form_viewer(&id, &EditorMessage::CanvasFocusGained);
        assert!(state.any_visible_code_editor_focused());
        assert!(state.code_editor_keeps_history_key(false));
    }

    #[test]
    fn non_edits_record_nothing() {
        let mut tab = RequestTabState::new();
        record_undo(&mut tab, &RequestMsg::Send);
        record_undo(&mut tab, &RequestMsg::Undo);
        record_undo(
            &mut tab,
            &RequestMsg::TabSelected(crate::message::RequestTab::Headers),
        );
        assert!(tab.undo.is_empty());
    }

    #[test]
    fn snapshot_restores_all_fields() {
        let mut tab = RequestTabState::new();
        tab.url = "first".into();
        tab.bearer_token = "tok1".into();
        record_undo(&mut tab, &RequestMsg::UrlChanged("ignored".into()));
        tab.url = "second".into();
        tab.bearer_token = "tok2".into();
        let prev = tab.undo.pop().unwrap();
        tab.restore_edit(prev);
        assert_eq!(tab.url, "first");
        assert_eq!(tab.bearer_token, "tok1");
    }
}
