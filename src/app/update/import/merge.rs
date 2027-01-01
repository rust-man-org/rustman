//! A collection fetched again, laid over the one here. Folders and requests
//! that match keep their ids, so open tabs stay bound to them, and what was
//! set here that the document doesn't say (secrets, auth, scripts) stays.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::domain::collection::{Collection, SavedRequest};
use crate::domain::group::{ImportedCollection, ImportedGroup};
use crate::domain::request::{AuthType, FormField, KeyValue};
use crate::services::vcs::keep_local_secrets;
use crate::state::source::RefreshSummary;

/// `upstream` as the new contents of `local`, which keeps its id, name and
/// creation time and takes `upstream`'s source. Requests match by id, then
/// OpenAPI `operationId`, then method and path (in the same folder first),
/// then name within the same folder; folders match by name level by level.
pub(super) fn merge(local: &ImportedCollection, mut upstream: ImportedCollection) -> (ImportedCollection, RefreshSummary) {
    let collection_id = local.collection.id.as_str();
    let reserved: HashSet<String> = upstream.all_groups().iter().map(|g| g.id.clone()).collect();
    place_groups(&mut upstream.groups, &local.groups, collection_id, true, &reserved);

    let mine = local.all_requests();
    let mut source = upstream.collection.source.take();
    let no_operations = BTreeMap::new();
    let their_ops = source.as_ref().map_or(&no_operations, |s| &s.operations);
    let my_ops = local.collection.source.as_ref().map_or(&no_operations, |s| &s.operations);
    let matched = matches(&upstream.all_requests(), &mine, their_ops, my_ops);

    let mut summary = RefreshSummary::default();
    let mut renamed = HashMap::new();
    for (theirs, found) in upstream.all_requests_mut().into_iter().zip(&matched) {
        let old_id = theirs.id.clone();
        collection_id.clone_into(&mut theirs.collection_id);
        match found {
            Some(i) => adopt(theirs, mine[*i]),
            None => summary.added.push(theirs.name.clone()),
        }
        renamed.insert(old_id, theirs.id.clone());
    }
    let kept: HashSet<usize> = matched.iter().flatten().copied().collect();
    summary.removed = (0..mine.len()).filter(|i| !kept.contains(i)).map(|i| mine[i].name.clone()).collect();

    let local_requests: Vec<SavedRequest> = mine.iter().map(|r| (*r).clone()).collect();
    keep_local_secrets(&mut upstream, &local_requests);
    let before: HashMap<&str, &SavedRequest> = mine.iter().map(|r| (r.id.as_str(), *r)).collect();
    summary.changed = upstream
        .all_requests()
        .into_iter()
        .zip(&matched)
        .filter(|(r, found)| found.is_some() && before.get(r.id.as_str()).is_some_and(|m| differ(m, r)))
        .map(|(r, _)| r.name.clone())
        .collect();

    if let Some(source) = &mut source {
        source.rekey_operations(&renamed);
    }
    upstream.collection = Collection {
        source,
        ..local.collection.clone()
    };
    (upstream, summary)
}

/// Gives each folder of `theirs` the id of the folder of `mine` it matches
/// (by id, then by name), and its parent's id. A folder of `mine` whose id
/// is also in the document (`reserved`) is only ever matched by that id.
fn place_groups(theirs: &mut [ImportedGroup], mine: &[ImportedGroup], parent_id: &str, parent_is_collection: bool, reserved: &HashSet<String>) {
    let mut taken = vec![false; mine.len()];
    for group in theirs {
        let found = mine.iter().position(|g| g.id == group.id).or_else(|| {
            (0..mine.len()).find(|&i| !taken[i] && !reserved.contains(&mine[i].id) && mine[i].name == group.name)
        });
        let children: &[ImportedGroup] = match found {
            Some(i) => {
                taken[i] = true;
                group.id.clone_from(&mine[i].id);
                &mine[i].groups
            }
            None => &[],
        };
        parent_id.clone_into(&mut group.parent_id);
        group.parent_is_collection = parent_is_collection;
        for request in &mut group.requests {
            request.group_id = Some(group.id.clone());
        }
        let id = group.id.clone();
        place_groups(&mut group.groups, children, &id, false, reserved);
    }
}

type Operations = BTreeMap<String, String>;

/// For each of `theirs`, the index of the request of `mine` it replaces.
/// Each rule is tried for every request before the next, looser one, and a
/// request of `mine` is replaced at most once.
fn matches(theirs: &[&SavedRequest], mine: &[&SavedRequest], their_ops: &Operations, my_ops: &Operations) -> Vec<Option<usize>> {
    fn folder(r: &SavedRequest) -> &str {
        r.group_id.as_deref().unwrap_or_default()
    }
    let rules: [fn(&SavedRequest, &Operations) -> Option<String>; 5] = [
        |r, _| Some(r.id.clone()),
        |r, ops| ops.get(&r.id).cloned(),
        |r, _| Some(format!("{}\n{}", folder(r), route(r))),
        |r, _| Some(route(r)),
        |r, _| Some(format!("{}\n{}", folder(r), r.name)),
    ];
    let mut found = vec![None; theirs.len()];
    let mut taken = vec![false; mine.len()];
    for rule in rules {
        let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
        for i in (0..mine.len()).rev().filter(|&i| !taken[i]) {
            if let Some(key) = rule(mine[i], my_ops) {
                by_key.entry(key).or_default().push(i);
            }
        }
        for (slot, request) in found.iter_mut().zip(theirs) {
            if slot.is_none()
                && let Some(i) = rule(request, their_ops).and_then(|key| by_key.get_mut(&key)?.pop())
            {
                taken[i] = true;
                *slot = Some(i);
            }
        }
    }
    found
}

/// The method and the URL's path, with what tends to differ between two
/// fetches of one document left out: the host or `{{base}}` variable, the
/// query, and the names of path parameters.
fn route(request: &SavedRequest) -> String {
    let url = request.url.trim();
    let path = if let Some((_, rest)) = url.strip_prefix("{{").and_then(|u| u.split_once("}}")) {
        rest
    } else {
        let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
        after_scheme.find('/').map_or("", |i| &after_scheme[i..])
    };
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let segments: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| if s.starts_with(['{', ':']) { "{}" } else { s })
        .collect();
    format!("{} /{}", request.method.as_str(), segments.join("/"))
}

/// `theirs` with `mine`'s id, and with what `mine` holds that `theirs`
/// doesn't say: its auth when `theirs` has none, its scripts and cookies
/// when `theirs` has none, its credential headers. Rows keep the ids of the
/// rows they match, so [`keep_local_secrets`] can find them.
fn adopt(theirs: &mut SavedRequest, mine: &SavedRequest) {
    theirs.id.clone_from(&mine.id);
    if theirs.auth_type == AuthType::None {
        adopt_auth(theirs, mine);
    }
    for (their_script, my_script) in [
        (&mut theirs.pre_request_script, &mine.pre_request_script),
        (&mut theirs.test_script, &mine.test_script),
    ] {
        if their_script.trim().is_empty() {
            my_script.clone_into(their_script);
        }
    }
    theirs.timeout_ms = theirs.timeout_ms.or(mine.timeout_ms);
    if theirs.cookies.is_empty() {
        theirs.cookies.clone_from(&mine.cookies);
    }
    carry_ids(&mut theirs.headers, &mine.headers);
    carry_ids(&mut theirs.params, &mine.params);
    carry_ids(&mut theirs.cookies, &mine.cookies);
    carry_ids(&mut theirs.form_data_fields, &mine.form_data_fields);
    let mut stripped = mine.clone();
    rustman_core::secrets::strip_secrets(&mut stripped);
    for (row, blanked) in mine.headers.iter().zip(&stripped.headers) {
        let credential = row.value != blanked.value;
        if credential && !theirs.headers.iter().any(|h| h.key().eq_ignore_ascii_case(row.key())) {
            theirs.headers.push(row.clone());
        }
    }
}

fn adopt_auth(theirs: &mut SavedRequest, mine: &SavedRequest) {
    theirs.auth_type = mine.auth_type.clone();
    theirs.bearer_token.clone_from(&mine.bearer_token);
    theirs.basic_user.clone_from(&mine.basic_user);
    theirs.basic_pass.clone_from(&mine.basic_pass);
    theirs.api_key_name.clone_from(&mine.api_key_name);
    theirs.api_key_value.clone_from(&mine.api_key_value);
    theirs.api_key_location = mine.api_key_location;
    theirs.cookie_string.clone_from(&mine.cookie_string);
    theirs.jwt_secret.clone_from(&mine.jwt_secret);
    theirs.jwt_subject.clone_from(&mine.jwt_subject);
    theirs.jwt_algo.clone_from(&mine.jwt_algo);
}

/// A table row, matched across versions by its name.
trait Row {
    fn key(&self) -> &str;
    fn id(&self) -> &str;
    fn id_mut(&mut self) -> &mut String;
}

impl Row for KeyValue {
    fn key(&self) -> &str {
        self.key.trim()
    }
    fn id(&self) -> &str {
        &self.id
    }
    fn id_mut(&mut self) -> &mut String {
        &mut self.id
    }
}

impl Row for FormField {
    fn key(&self) -> &str {
        self.key.trim()
    }
    fn id(&self) -> &str {
        &self.id
    }
    fn id_mut(&mut self) -> &mut String {
        &mut self.id
    }
}

/// Gives each row of `theirs` the id of the first unmatched row of `mine`
/// with its name, case aside.
fn carry_ids<T: Row>(theirs: &mut [T], mine: &[T]) {
    let mut taken = vec![false; mine.len()];
    for row in theirs {
        if let Some(i) = (0..mine.len()).find(|&i| !taken[i] && mine[i].key().eq_ignore_ascii_case(row.key())) {
            taken[i] = true;
            mine[i].id().clone_into(row.id_mut());
        }
    }
}

fn differ(a: &SavedRequest, b: &SavedRequest) -> bool {
    serde_json::to_value(a).ok() != serde_json::to_value(b).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::collection::CollectionSource;
    use crate::domain::request::HttpMethod;

    fn request(id: &str, name: &str, method: HttpMethod, url: &str, group: Option<&str>) -> SavedRequest {
        let mut r = SavedRequest::new_in_group("c".into(), group.map(Into::into), name.into(), 0);
        r.id = id.into();
        r.method = method;
        r.url = url.into();
        r
    }

    fn folder(id: &str, name: &str, requests: Vec<SavedRequest>) -> ImportedGroup {
        ImportedGroup {
            id: id.into(),
            parent_id: "c".into(),
            parent_is_collection: true,
            name: name.into(),
            sort_order: 0,
            requests,
            groups: Vec::new(),
        }
    }

    fn source(operations: &[(&str, &str)]) -> CollectionSource {
        CollectionSource {
            url: "https://x.io/openapi.json".into(),
            format: "OpenAPI spec".into(),
            fetched_at: 0,
            etag: None,
            last_modified: None,
            headers: Vec::new(),
            operations: operations.iter().map(|(id, op)| ((*id).to_owned(), (*op).to_owned())).collect(),
        }
    }

    fn collection(id: &str, requests: Vec<SavedRequest>, groups: Vec<ImportedGroup>, operations: &[(&str, &str)]) -> ImportedCollection {
        let mut collection = Collection::new(id.into());
        collection.id = id.into();
        collection.source = Some(source(operations));
        ImportedCollection { collection, requests, groups }
    }

    fn by_name<'a>(collection: &'a ImportedCollection, name: &str) -> &'a SavedRequest {
        collection.all_requests().into_iter().find(|r| r.name == name).expect(name)
    }

    #[test]
    fn matched_requests_keep_their_ids_and_the_summary_counts_the_rest() {
        let local = collection(
            "c",
            vec![
                request("a", "List pets", HttpMethod::Get, "https://x.io/pets", None),
                request("b", "Add pet", HttpMethod::Post, "https://x.io/pets", None),
                request("d", "Old", HttpMethod::Get, "https://x.io/old", None),
            ],
            vec![folder("admin", "Admin", vec![request("r", "Reset", HttpMethod::Post, "https://x.io/reset", Some("admin"))])],
            &[("a", "listPets")],
        );
        let upstream = collection(
            "fresh",
            vec![
                request("a2", "All pets", HttpMethod::Get, "https://x.io/v2/pets?limit=10", None),
                request("b2", "Add pet", HttpMethod::Post, "{{base}}/pets", None),
                request("e2", "New", HttpMethod::Get, "https://x.io/new", None),
            ],
            vec![folder("admin2", "Admin", vec![request("r2", "Reset", HttpMethod::Post, "https://x.io/reset-all", Some("admin2"))])],
            &[("a2", "listPets")],
        );

        let (merged, summary) = merge(&local, upstream);

        assert_eq!(by_name(&merged, "All pets").id, "a", "matched by operationId though its path changed");
        assert_eq!(by_name(&merged, "Add pet").id, "b", "matched by method and path");
        let reset = by_name(&merged, "Reset");
        assert_eq!((reset.id.as_str(), reset.group_id.as_deref()), ("r", Some("admin")), "matched by name in its folder");
        assert_eq!(merged.groups[0].id, "admin");
        assert_ne!(by_name(&merged, "New").id, "d");
        assert_eq!(merged.collection.id, "c");
        assert!(merged.all_requests().iter().all(|r| r.collection_id == "c"));
        assert_eq!(merged.collection.source.unwrap().operations, [("a".to_owned(), "listPets".to_owned())].into());
        assert_eq!(summary.added, ["New"]);
        assert_eq!(summary.changed, ["All pets", "Add pet", "Reset"]);
        assert_eq!(summary.removed, ["Old"]);
        assert_eq!(summary.counts(), "1 added, 3 changed, 1 removed");
    }

    /// Fresh ids for `groups` and their requests, as a new import gets.
    fn remint(groups: &mut [ImportedGroup], parent: Option<&str>) {
        for group in groups {
            group.id = uuid::Uuid::new_v4().to_string();
            if let Some(parent) = parent {
                parent.clone_into(&mut group.parent_id);
            }
            for request in &mut group.requests {
                request.id = uuid::Uuid::new_v4().to_string();
                request.group_id = Some(group.id.clone());
            }
            let id = group.id.clone();
            remint(&mut group.groups, Some(&id));
        }
    }

    #[test]
    fn the_same_document_again_changes_nothing() {
        let mut local = rustman_testkit::sample_collection();
        local.collection.source = Some(source(&[]));
        let mut upstream = local.clone();
        remint(&mut upstream.groups, None);
        for request in &mut upstream.requests {
            request.id = uuid::Uuid::new_v4().to_string();
        }

        let (merged, summary) = merge(&local, upstream);

        assert!(summary.is_empty(), "{summary:?}");
        assert_eq!(
            serde_json::to_value(&merged).unwrap(),
            serde_json::to_value(&local).unwrap(),
            "every id is the one here"
        );
    }

    #[test]
    fn secrets_set_here_are_never_overwritten() {
        let mut mine = request("a", "Me", HttpMethod::Get, "https://x.io/me", None);
        mine.auth_type = AuthType::Bearer;
        mine.bearer_token = "s3cret".into();
        mine.headers = vec![rustman_testkit::kv("h1", "Authorization", "Bearer abc", true), rustman_testkit::kv("h2", "X-Api-Key", "k3y", true)];
        mine.pre_request_script = "set_env(\"a\", \"b\")".into();
        let mut also_mine = request("b", "Keys", HttpMethod::Get, "https://x.io/keys", None);
        also_mine.auth_type = AuthType::Bearer;
        also_mine.bearer_token = "real-token".into();
        let local = collection("c", vec![mine, also_mine], Vec::new(), &[]);

        let mut theirs = request("a2", "Me", HttpMethod::Get, "https://x.io/me", None);
        theirs.headers = vec![rustman_testkit::kv("t1", "x-api-key", "", true), rustman_testkit::kv("t2", "X-Trace", "1", true)];
        let mut also_theirs = request("b2", "Keys", HttpMethod::Get, "https://x.io/keys", None);
        also_theirs.auth_type = AuthType::Bearer;
        also_theirs.bearer_token = "from-the-document".into();
        let upstream = collection("fresh", vec![theirs, also_theirs], Vec::new(), &[]);

        let (merged, _) = merge(&local, upstream);

        let me = by_name(&merged, "Me");
        assert_eq!((&me.auth_type, me.bearer_token.as_str()), (&AuthType::Bearer, "s3cret"), "auth the document lacks stays");
        assert_eq!(me.pre_request_script, "set_env(\"a\", \"b\")");
        let headers: Vec<(&str, &str, &str)> = me.headers.iter().map(|h| (h.id.as_str(), h.key.as_str(), h.value.as_str())).collect();
        assert_eq!(headers, [("h2", "x-api-key", "k3y"), ("t2", "X-Trace", "1"), ("h1", "Authorization", "Bearer abc")]);
        assert_eq!(by_name(&merged, "Keys").bearer_token, "real-token");
    }

    #[test]
    fn routes_ignore_the_host_the_query_and_parameter_names() {
        let at = |url: &str| route(&request("x", "x", HttpMethod::Get, url, None));
        assert_eq!(at("{{baseUrl}}/pets/{petId}?x=1"), "GET /pets/{}");
        assert_eq!(at("https://api.x.io/pets/:id#top"), "GET /pets/{}");
        assert_eq!(at("api.x.io/pets/{{id}}/"), "GET /pets/{}");
        assert_eq!(at("https://api.x.io"), "GET /");
    }
}
