//! Lenient row reading: one unreadable row (written by a newer version, say)
//! is logged and skipped, and stays in the table, instead of failing the
//! whole load and hiding everything else.

use std::cell::Cell;
use std::fmt::Display;

use serde::de::DeserializeOwned;

thread_local! {
    static SKIPPED: Cell<usize> = const { Cell::new(0) };
}

/// How many saved items this thread's reads skipped as unreadable since the
/// last call, so a caller can say that some are missing.
pub fn take_skipped_rows() -> usize {
    SKIPPED.take()
}

/// Logs and counts a saved item that couldn't be read.
pub(crate) fn skipped(what: impl Display) {
    log::warn!("skipping unreadable {what}");
    SKIPPED.set(SKIPPED.get().saturating_add(1));
}

/// The row if it read cleanly and decoded, else `None` (logged).
pub(crate) fn readable<T>(row: rusqlite::Result<Option<T>>, what: &str) -> Option<T> {
    row.unwrap_or_else(|e| {
        skipped(format_args!("{what}: {e}"));
        None
    })
}

/// `json` decoded as `T`, or `None` (logged) when it isn't valid for `T`.
pub(crate) fn decode<T: DeserializeOwned>(json: &str, what: &str, id: &str) -> Option<T> {
    serde_json::from_str(json)
        .map_err(|e| skipped(format_args!("{what} {id}: {e}")))
        .ok()
}
