//! Form fields: their rows, expanded value editors and attached files.

use base64::Engine as _;
use iced::Task;
use std::path::Path;

use rustman_core::text::human_size;

use crate::app::AppState;
use crate::consts::IMPORT_FILE_LIMIT;
use crate::domain::request::{FormField, FormFieldType};
use crate::message::{AppMsg, FormMsg, Message, PickedFile, RequestMsg};
use crate::state::tabs::{Keeps, RequestTabState};

use super::for_tab;

pub(super) fn handle(state: &mut AppState, tab_id: &str, msg: FormMsg) -> Task<Message> {
    let Some(tab) = state.tabs.get_mut(tab_id) else { return Task::none() };
    match msg {
        FormMsg::Added => {
            tab.form_fields.push(FormField {
                id: uuid::Uuid::new_v4().to_string(),
                key: String::new(),
                value: String::new(),
                field_type: FormFieldType::Text,
                enabled: true,
                file_name: None,
                file_data: None,
                mime_type: None,
            });
            tab.modified = true;
        }
        FormMsg::Removed(id) => {
            if let Some(i) = tab.form_fields.iter().position(|f| f.id == id) {
                tab.drop_form_expand(&id);
                tab.form_fields.remove(i);
                tab.modified = true;
            }
        }
        FormMsg::KeyChanged(id, key) => on_field(tab, &id, |f| f.key = key),
        FormMsg::ValueChanged(id, value) => on_field(tab, &id, |f| f.value = value),
        FormMsg::TypeToggled(id) => on_field(tab, &id, |f| {
            f.field_type = match f.field_type {
                FormFieldType::Text => FormFieldType::File,
                FormFieldType::File => FormFieldType::Text,
            };
        }),
        FormMsg::PickFile(field_id) => return pick_file(tab, field_id),
        FormMsg::FilePicked { tab_id, field_id, pasted_path, file } => {
            attach_upload(state, &tab_id, &field_id, pasted_path, file);
        }
        FormMsg::ExpandToggled(id) => tab.toggle_form_expand(&id),
        FormMsg::PagePrev(id) => tab.turn_form_page(&id, false),
        FormMsg::PageNext(id) => tab.turn_form_page(&id, true),
        FormMsg::ValueEdited(id, message) => {
            let (task, _changed) = tab.update_form_viewer(&id, &message);
            return for_tab(&tab.id, task, move |m| RequestMsg::Form(FormMsg::ValueEdited(id.clone(), m)));
        }
        FormMsg::CopyValue(id) => {
            let value = tab.form_fields.iter().find(|f| f.id == id).map(|f| f.value.clone()).unwrap_or_default();
            state.status_message = Some("Copied!".to_owned());
            return iced::clipboard::write(value);
        }
    }
    Task::none()
}

fn on_field(tab: &mut RequestTabState, id: &str, change: impl FnOnce(&mut FormField)) {
    if let Some(field) = tab.form_fields.iter_mut().find(|f| f.id == id) {
        change(field);
        tab.modified = true;
    }
}

/// The dialog is async: rows and tabs may change before the user picks, so
/// the result is addressed by ids, not by position.
fn pick_file(tab: &RequestTabState, field_id: String) -> Task<Message> {
    if !tab.form_fields.iter().any(|f| f.id == field_id) {
        return Task::none();
    }
    let tab_id = tab.id.clone();
    Task::perform(
        async move {
            let file = rfd::AsyncFileDialog::new().set_title(crate::i18n::tr("Select file")).pick_file().await?;
            Some(read_upload(file.path()).await)
        },
        move |picked| match picked {
            Some(file) => Message::Request(RequestMsg::Form(FormMsg::FilePicked {
                tab_id,
                field_id,
                pasted_path: None,
                file,
            })),
            None => Message::App(AppMsg::Noop),
        },
    )
}

/// Read a file for upload. Uploads live in the request itself (and so in
/// autosave and history), so oversized files are refused before being read.
pub(super) async fn read_upload(path: &Path) -> Result<PickedFile, String> {
    let name = path
        .file_name()
        .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let bytes = crate::services::files::read_capped(path, IMPORT_FILE_LIMIT)
        .await
        .map_err(|e| e.describe(&name, IMPORT_FILE_LIMIT))?;
    Ok(PickedFile { name, base64: base64::engine::general_purpose::STANDARD.encode(bytes) })
}

/// Land a file read for form field `field_id`. A file a pasted command named
/// is announced with its size, so a snippet can't attach one unnoticed.
pub(super) fn attach_upload(
    state: &mut AppState,
    tab_id: &str,
    field_id: &str,
    pasted_path: Option<String>,
    file: Result<PickedFile, String>,
) {
    let Some(tab) = state.tabs.get_mut(tab_id) else { return };
    let Some(index) = tab.form_fields.iter().position(|f| f.id == field_id) else { return };
    if file.is_ok() && pasted_path.is_none() {
        tab.checkpoint(Keeps::Form);
        tab.last_edit = None;
    }
    let field = &mut tab.form_fields[index];
    let note = match (file, pasted_path) {
        (Ok(file), None) => {
            field.mime_type = guess_mime(&file.name);
            field.file_name = Some(file.name);
            field.file_data = Some(file.base64);
            tab.modified = true;
            return;
        }
        (Err(reason), None) => {
            state.status_message = Some(reason);
            return;
        }
        (Ok(file), Some(path)) => {
            let note = format!("Attached {path} ({}).", human_size(file.size()));
            field.file_data = Some(file.base64);
            tab.modified = true;
            note
        }
        (Err(reason), Some(_)) => format!("Field {}: {reason}. Pick the file again.", field.key),
    };
    // A command's files land one by one after its import status: add to it.
    state.status_message = Some(match state.status_message.take() {
        Some(status) => format!("{status} {note}"),
        None => note,
    });
}

/// Best-effort Content-Type from a file extension for multipart uploads.
pub(super) fn guess_mime(name: &str) -> Option<String> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    let m = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "xml" => "application/xml",
        "csv" => "text/csv",
        "txt" | "log" => "text/plain",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xls" => "application/vnd.ms-excel",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "doc" => "application/msword",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "ppt" => "application/vnd.ms-powerpoint",
        _ => return None,
    };
    Some(m.to_owned())
}
