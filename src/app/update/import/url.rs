//! The Import dialog's "From a URL" form: fetch a document and import its
//! collections, each remembering where it came from.

use iced::Task;

use crate::app::AppState;
use crate::domain::request::KeyValue;
use crate::jobs::JobKind;
use crate::message::{ImportMsg, Message, UrlMsg};
use crate::services::source::{Fetch, Fetched};

pub(super) fn handle(state: &mut AppState, msg: UrlMsg) -> Task<Message> {
    let form = &mut state.url_import;
    match msg {
        UrlMsg::UrlChanged(url) => form.url = url,
        UrlMsg::HeaderNameChanged(name) => form.header_name = name,
        UrlMsg::HeaderValueChanged(value) => form.header_value = value,
        UrlMsg::Submitted => return submit(state),
        UrlMsg::Fetched { generation, outcome } => fetched(state, generation, outcome),
    }
    Task::none()
}

fn submit(state: &mut AppState) -> Task<Message> {
    let form = &mut state.url_import;
    if form.url.trim().is_empty() || form.fetching {
        return Task::none();
    }
    let what = Fetch {
        url: form.url.clone(),
        headers: vec![KeyValue {
            key: form.header_name.trim().to_owned(),
            value: form.header_value.clone(),
            ..KeyValue::new_empty()
        }],
        ..Fetch::default()
    };
    form.fetching = true;
    form.error = None;
    let (generation, cancel) = form.jobs.start(JobKind::Request);
    super::fetch_source(state, what, cancel, move |outcome| {
        Message::Import(ImportMsg::Url(UrlMsg::Fetched { generation, outcome }))
    })
}

/// Imports what was fetched, or shows why not. A result that lands after
/// the dialog closed is dropped.
fn fetched(state: &mut AppState, generation: u64, outcome: Result<Fetched, String>) {
    let form = &mut state.url_import;
    if !form.jobs.is_current(JobKind::Request, generation) {
        return;
    }
    form.fetching = false;
    if !state.import_dialog_open {
        return;
    }
    match outcome {
        Ok(Fetched::Read(outcome)) => {
            form.url.clear();
            form.header_value.clear();
            state.import_dialog_open = false;
            super::add(state, outcome);
        }
        Ok(Fetched::Unchanged) => form.error = Some("The server answered 304 Not Modified and sent no document.".to_owned()),
        Err(e) => form.error = Some(e),
    }
}
