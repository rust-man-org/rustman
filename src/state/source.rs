//! Collections that come from a URL: the Import dialog's URL form, and a
//! refresh of a collection from its source.

use crate::domain::group::ImportedCollection;
use crate::jobs::{JobKind, JobManager};

/// Requests a refresh summary names per kind of change; the rest are
/// counted.
const NAMES_LISTED: usize = 3;

/// The Import dialog's "From a URL" form.
#[derive(Debug)]
pub struct UrlImport {
    pub url: String,
    pub header_name: String,
    pub header_value: String,
    pub fetching: bool,
    pub error: Option<String>,
    pub jobs: JobManager,
}

impl Default for UrlImport {
    fn default() -> Self {
        Self {
            url: String::new(),
            header_name: "Authorization".to_owned(),
            header_value: String::new(),
            fetching: false,
            error: None,
            jobs: JobManager::default(),
        }
    }
}

impl UrlImport {
    /// Drops the fetch that is out and its error; what was typed stays.
    pub fn stop(&mut self) {
        self.jobs.cancel(JobKind::Request);
        self.fetching = false;
        self.error = None;
    }
}

/// A refresh of one collection from its source, from the fetch to the
/// user's go-ahead. Dropping it cancels the fetch.
#[derive(Debug)]
pub struct SourceRefresh {
    pub collection_id: String,
    pub phase: RefreshPhase,
    pub jobs: JobManager,
}

#[derive(Debug)]
pub enum RefreshPhase {
    Fetching,
    UpToDate,
    Failed(String),
    /// The collection as it would be after the refresh; nothing is replaced
    /// until the user confirms.
    Ready {
        merged: Box<ImportedCollection>,
        summary: RefreshSummary,
    },
}

/// What a refresh changes, by request name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefreshSummary {
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
}

impl RefreshSummary {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty()
    }

    /// "3 added, 1 changed, 2 removed".
    pub fn counts(&self) -> String {
        format!("{} added, {} changed, {} removed", self.added.len(), self.changed.len(), self.removed.len())
    }

    /// "Added: a; b; c; and 2 more", for each kind of change there is.
    pub fn details(&self) -> Vec<String> {
        [("Added", &self.added), ("Changed", &self.changed), ("Removed", &self.removed)]
            .into_iter()
            .filter(|(_, names)| !names.is_empty())
            .map(|(kind, names)| format!("{kind}: {}", rustman_core::text::listed(names, NAMES_LISTED)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_counts_every_kind_and_names_the_first_few() {
        let names = |n: usize| (1..=n).map(|i| format!("r{i}")).collect::<Vec<_>>();
        let summary = RefreshSummary { added: names(5), changed: names(1), removed: Vec::new() };
        assert_eq!(summary.counts(), "5 added, 1 changed, 0 removed");
        assert_eq!(summary.details(), ["Added: r1; r2; r3; and 2 more", "Changed: r1"]);
        assert!(!summary.is_empty());
        assert!(RefreshSummary::default().is_empty());
    }
}
