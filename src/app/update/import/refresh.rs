//! Refresh: fetch a collection's source again, show what would change, and
//! on the user's go-ahead replace the collection in place.

use std::collections::HashMap;

use iced::Task;
use rustman_core::store::Change;

use crate::app::AppState;
use crate::domain::collection::Collection;
use crate::domain::group::ImportedCollection;
use crate::jobs::{JobKind, JobManager};
use crate::message::{ImportMsg, Message, RefreshMsg};
use crate::services::import::ImportOutcome;
use crate::services::source::{Fetch, Fetched};
use crate::state::source::{RefreshPhase, SourceRefresh};

pub(super) fn handle(state: &mut AppState, msg: RefreshMsg) -> Task<Message> {
    match msg {
        RefreshMsg::Asked(id) => return asked(state, id),
        RefreshMsg::Fetched { generation, outcome } => fetched(state, generation, outcome),
        RefreshMsg::Confirmed => confirmed(state),
        RefreshMsg::Closed => state.refresh = None,
    }
    Task::none()
}

fn asked(state: &mut AppState, id: String) -> Task<Message> {
    state.sidebar.context_menu = None;
    let Some(source) = state.collections.iter().find(|c| c.id == id).and_then(|c| c.source.as_ref()) else {
        return Task::none();
    };
    let what = Fetch::again(source);
    let mut jobs = JobManager::default();
    let (generation, cancel) = jobs.start(JobKind::Request);
    state.refresh = Some(SourceRefresh {
        collection_id: id,
        phase: RefreshPhase::Fetching,
        jobs,
    });
    super::fetch_source(state, what, cancel, move |outcome| {
        Message::Import(ImportMsg::Refresh(RefreshMsg::Fetched { generation, outcome }))
    })
}

fn fetched(state: &mut AppState, generation: u64, outcome: Result<Fetched, String>) {
    let Some(refresh) = &state.refresh else { return };
    if !refresh.jobs.is_current(JobKind::Request, generation) {
        return;
    }
    let id = refresh.collection_id.clone();
    let phase = match outcome {
        Err(e) => RefreshPhase::Failed(e),
        Ok(Fetched::Unchanged) => RefreshPhase::UpToDate,
        Ok(Fetched::Read(outcome)) => prepare(state, &id, outcome).unwrap_or_else(RefreshPhase::Failed),
    };
    if let Some(refresh) = &mut state.refresh {
        refresh.phase = phase;
    }
}

/// What the refresh of collection `id` would do with a fetched document.
fn prepare(state: &mut AppState, id: &str, outcome: ImportOutcome) -> Result<RefreshPhase, String> {
    let collection = state.collections.iter().find(|c| c.id == id).ok_or("The collection was deleted meanwhile.")?;
    let local = crate::app::tree::collection_from_state(state, collection);
    let upstream = pick(&local, outcome.collections)?;
    let (merged, summary) = super::merge::merge(&local, upstream);
    if summary.is_empty() {
        remember(state, merged.collection);
        return Ok(RefreshPhase::UpToDate);
    }
    Ok(RefreshPhase::Ready {
        merged: Box::new(merged),
        summary,
    })
}

/// The collection of a document that is `local`: its only one, or the one
/// with `local`'s id, or else its name.
fn pick(local: &ImportedCollection, mut found: Vec<ImportedCollection>) -> Result<ImportedCollection, String> {
    if found.len() == 1 {
        return Ok(found.remove(0));
    }
    let at = found
        .iter()
        .position(|c| c.collection.id == local.collection.id)
        .or_else(|| found.iter().position(|c| c.collection.name == local.collection.name))
        .ok_or_else(|| format!("The source holds {} collections now, and none of them is “{}”.", found.len(), local.collection.name))?;
    Ok(found.swap_remove(at))
}

/// Saves the validators of a document that came back unchanged without a
/// `304`, so the next refresh can ask with them.
fn remember(state: &mut AppState, fetched: Collection) {
    let validators = |c: &Collection| c.source.as_ref().map(|s| (s.etag.clone(), s.last_modified.clone()));
    let Some(existing) = state.collections.iter_mut().find(|c| c.id == fetched.id) else { return };
    if validators(existing) == validators(&fetched) {
        return;
    }
    existing.source = fetched.source;
    let updated = existing.clone();
    state.write(vec![Change::PutCollection(updated)]);
}

fn confirmed(state: &mut AppState) {
    if !matches!(&state.refresh, Some(SourceRefresh { phase: RefreshPhase::Ready { .. }, .. })) {
        return;
    }
    let Some(SourceRefresh { collection_id, phase: RefreshPhase::Ready { merged, summary }, .. }) = state.refresh.take() else {
        return;
    };
    let Some(name) = state.collections.iter().find(|c| c.id == collection_id).map(|c| c.name.clone()) else {
        state.status_message = Some("Nothing refreshed: the collection was deleted meanwhile.".to_owned());
        return;
    };
    let before = linked(state, &collection_id);
    crate::app::tree::insert_collection(state, *merged);
    resync_tabs(state, &collection_id, &before);
    state.status_message = Some(format!("Refreshed “{name}”: {}", summary.counts()));
}

/// The saved request behind each tab linked into `collection_id`.
fn linked(state: &AppState, collection_id: &str) -> HashMap<String, serde_json::Value> {
    let Some(requests) = state.requests.get(collection_id) else { return HashMap::new() };
    state
        .tabs
        .tabs
        .iter()
        .filter_map(|tab| {
            let (collection, request) = tab.saved_as.as_ref()?;
            let saved = requests.iter().find(|r| &r.id == request).filter(|_| collection == collection_id)?;
            Some((tab.id.clone(), serde_json::to_value(saved).ok()?))
        })
        .collect()
}

/// Shows the new version in each clean tab whose request changed. A tab
/// with unsaved edits keeps them, still unsaved: only the user's own save
/// writes them over the refreshed request.
fn resync_tabs(state: &mut AppState, collection_id: &str, before: &HashMap<String, serde_json::Value>) {
    let Some(requests) = state.requests.get(collection_id) else { return };
    for tab in &mut state.tabs.tabs {
        let Some(old) = before.get(&tab.id).filter(|_| !tab.modified) else { continue };
        let Some((_, request)) = &tab.saved_as else { continue };
        let Some(saved) = requests.iter().find(|r| &r.id == request) else { continue };
        if serde_json::to_value(saved).ok().as_ref() != Some(old) {
            tab.reload_saved(saved);
        }
    }
}
