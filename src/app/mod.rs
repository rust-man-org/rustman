use std::collections::HashMap;
use std::path::PathBuf;

use iced::{Element, Size};

use crate::{
    domain::{
        collection::{Collection, SavedRequest},
        environment::AppEnvironment,
        history::HistorySummary,
    },
    message::Message,
    state::{sidebar::SidebarState, tabs::TabManager},
};

mod boot;
mod oauth2;
mod request_ops;
mod scripting;
mod session;
mod store;
mod subscription;
pub(crate) mod tree;
mod update;

pub(crate) use boot::data_dir;

/// Transient state of the main window's chrome. Never persisted.
#[derive(Debug, Default)]
pub struct Chrome {
    pub open_menu: Option<crate::message::MenuId>,
    /// A close action inside the open-tabs menu asked for the menu to stay
    /// open when its click also publishes `MenuDismissed`.
    pub keep_tabs_menu_open: bool,
    pub maximized: bool,
    /// The window's logical size, once known.
    pub window: Option<iced::Size>,
    /// The tab strip's horizontal scroll, for its edge fades.
    pub strip: StripScroll,
    /// The code generator dialog's selected language.
    pub codegen_target: crate::services::codegen::Target,
    /// Copying code keeps `{{variables}}` instead of filling them in.
    pub codegen_keep_variables: bool,
    /// The unresolved variable whose "create in…" menu is open.
    pub variable_menu_name: Option<String>,
    /// Pointer x over the URL bar while hovering a `{{variable}}` there.
    pub url_hover_x: Option<f32>,
    /// Secret variable rows whose value the user chose to reveal.
    pub revealed_variables: std::collections::HashSet<String>,
    /// Why the last update check failed, for a quiet note in Settings.
    #[cfg(feature = "self-update")]
    pub update_check_error: Option<String>,
}

/// Where the tab strip is scrolled to, as last reported by the strip.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StripScroll {
    pub offset: f32,
    pub viewport: f32,
    pub content: f32,
}

/// Window and layout preferences kept in the session.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WindowPrefs {
    /// Native decorations instead of the custom title row.
    pub system_title_bar: bool,
    /// Request pane width side by side, in px.
    pub request_width: Option<f32>,
    /// Request pane height when stacked, in px.
    pub request_height: Option<f32>,
    /// Last normal (non-maximized) window size, in logical px.
    pub window_size: Option<Size>,
}

impl WindowPrefs {
    /// A fresh install: the default geometry, set explicitly so every saved
    /// session carries the sizes and a missing one means a legacy session.
    pub fn fresh() -> Self {
        WindowPrefs {
            system_title_bar: false,
            request_width: Some(crate::ui::theme::REQUEST_PANE.width),
            request_height: Some(crate::ui::theme::REQUEST_PANE.height),
            window_size: None,
        }
    }
}

/// Request timeouts below this are taken as a mistake.
const MIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

pub struct AppState {
    pub tabs: TabManager,
    pub chrome: Chrome,
    pub window_prefs: WindowPrefs,
    pub sidebar: SidebarState,
    pub collections: Vec<Collection>,
    /// Folder nodes under collections — `Collection → Backend → Resource`
    /// (issue #53). Flat list; tree shape comes from each group's parent.
    pub groups: Vec<crate::domain::group::Group>,
    pub requests: HashMap<String, Vec<SavedRequest>>,
    pub history: Vec<HistorySummary>,
    pub environments: Vec<AppEnvironment>,
    /// Workspace-wide variables, the lowest file scope (below collection).
    pub global_variables: std::collections::BTreeMap<String, String>,
    /// One HTTP client per resolved proxy, built lazily and reused.
    pub http_pool: crate::services::http::ClientPool,
    /// OAuth 2.0 tokens fetched in this run, shared by the request, collection
    /// and folder auth forms and by every send's transport.
    pub token_cache: crate::services::http::TokenCache,
    /// The storage thread; `None` when the database couldn't be opened.
    pub store: Option<store::Store>,
    /// Keeps other Rustman processes from writing `data_dir` while this one
    /// runs.
    pub _data_lock: Option<crate::services::storage::DataDirLock>,
    pub data_dir: PathBuf,
    pub status_message: Option<String>,
    /// Why the database couldn't be opened. The app then runs on memory
    /// alone, and the status bar says so for as long as it runs.
    pub storage_error: Option<String>,
    /// The modified tab waiting on the discard confirmation, by id.
    pub close_confirm_tab: Option<String>,
    pub git_restore_confirm: Option<String>,
    pub spinner_frame: u32,
    pub palette_open: bool,
    pub palette_query: String,
    pub palette_selected: usize,
    pub palette_results: crate::ui::command_palette::Results,
    /// The open Settings page; `None` when Settings is closed.
    pub settings_page: Option<crate::ui::settings::Page>,
    /// The dedicated collection page shown in the main area, if any.
    pub collection_page: Option<crate::state::collection_page::CollectionPageState>,
    /// The read-only response example shown in the main area, if any.
    pub example_view: Option<crate::state::examples::ExampleView>,
    pub save_example_dialog: Option<crate::state::examples::SaveExampleDialog>,
    pub create_example_dialog: Option<crate::state::examples::CreateExampleDialog>,
    /// Footer taps toward the creator easter egg (resets on unlock).
    pub creator_taps: u8,
    /// Triple-tapped footer: show the hidden creator card.
    pub creator_unlocked: bool,
    pub export_dialog_collection: Option<String>,
    pub save_dialog: Option<crate::state::sidebar::SaveDialog>,
    pub git_log: Vec<crate::services::vcs::CommitInfo>,
    pub git_status: Option<crate::services::vcs::RepoStatus>,
    /// The active repo's branch for the status bar. Read from HEAD at boot
    /// and on every repo switch, so it shows before the full status loads.
    pub git_branch: Option<String>,
    pub git_branches: Vec<crate::services::vcs::BranchInfo>,
    pub git_commit_message: String,
    pub git_remote_input: String,
    pub git_new_branch: String,
    pub git_diff: Option<String>,
    pub git: crate::state::git::GitPanel,
    pub git_repos: Vec<crate::services::repos::GitRepo>,
    pub git_active_repo: String,
    pub git_repo_summaries: Vec<crate::message::RepoSummary>,
    pub git_clone_url: String,
    pub codegen_open: bool,
    pub codegen_snippet: String,
    /// Import-command dialog: clipboard/file import that bypasses text
    /// widgets entirely (pasting megabytes into an input freezes iced's
    /// per-grapheme shaping for minutes — see `URL_GUARD_LEN`).
    pub import_dialog_open: bool,
    /// A background command parse is running (see `ImportCommandParsed`).
    pub importing: bool,
    pub url_import: crate::state::source::UrlImport,
    /// The Refresh dialog of a collection imported from a URL.
    pub refresh: Option<crate::state::source::SourceRefresh>,
    /// The collection runner dialog and the state of its last or running run.
    pub runner: crate::state::runner::RunnerState,
    pub git_user_name: String,
    pub git_user_email: String,
    pub git_history_search: String,
    pub theme_idx: usize,
    /// Interface and editor font preset (Settings → Appearance).
    pub font_preset: crate::ui::theme::FontPreset,
    /// Split ratio: request panel FillPortion (1-99). Response = 100 - panel_split.
    pub panel_split: u16,
    /// Sidebar content width in px (issue #53: the sidebar used to be a fixed
    /// 264px and could not be adjusted). Excludes the 48px icon rail.
    pub sidebar_width: f32,
    /// Layout direction: false = top/bottom, true = left/right.
    pub horizontal_layout: bool,
    /// UI zoom level (0.7 – 2.0). Applied via iced scale_factor.
    pub ui_scale: f64,
    /// Auto-update progress for the banner + settings panel. Absent when the
    /// `self-update` feature is compiled out (package-manager builds).
    #[cfg(feature = "self-update")]
    pub update: UpdateState,
    /// Check GitHub releases automatically on launch (issue #57). Off means
    /// zero boot-time network: the manual Check button still works. Absent
    /// without the `self-update` feature.
    #[cfg(feature = "self-update")]
    pub auto_check_updates: bool,
    /// Default request timeout in ms, applied to every request (used to be
    /// configurable per-tab; moved to a single global setting).
    pub default_timeout_ms: u64,
    /// Raw text of the timeout input in the Settings panel.
    pub default_timeout_text: String,

    pub global_pre_request_editor: iced::widget::text_editor::Content,
    /// Runs before every request's own test script. See
    /// `global_pre_request_editor` for why this is a plain text_editor.
    pub global_test_editor: iced::widget::text_editor::Content,
    /// TLS/connection overrides for endpoints a default client can't reach
    /// (self-signed certs, HTTP/2-hostile servers, TLS-version pinning).
    /// See `services::http::TlsOptions` and issue #40.
    pub tls_options: crate::services::http::TlsOptions,
    /// App-wide proxy configuration (Settings → Network & TLS). Collections
    /// can inherit it or override it.
    pub proxy_settings: crate::domain::proxy::ProxySettings,

    /// The session has changes not yet handed to the store.
    pub session_dirty: bool,
    /// When the session last changed; autosave waits for a pause.
    pub session_changed_at: std::time::Instant,
    /// Current keyboard modifiers (see `Message::ModifiersChanged`).
    pub keyboard_modifiers: iced::keyboard::Modifiers,
}

/// State machine for the self-update flow. Only compiled with the
/// `self-update` feature.
#[cfg(feature = "self-update")]
#[derive(Debug, Clone, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    Available(crate::services::update::UpdateInfo),
    Installing,
    /// Installed `version`; awaiting a restart to take effect.
    Ready(String),
    UpToDate,
    Failed(String),
}

/// A state booted from an empty data dir, for tests that render views.
#[cfg(test)]
pub(crate) fn scratch_state(data_dir: PathBuf) -> AppState {
    boot::load(data_dir)
}

impl AppState {
    /// Design tokens of the selected theme.
    pub(crate) fn tokens(&self) -> &'static crate::ui::theme::Tokens {
        crate::ui::theme::Tokens::for_theme(self.theme_idx)
    }

    /// A dialog, the palette or Settings covers the window and owns the
    /// keyboard.
    pub(crate) fn modal_open(&self) -> bool {
        self.palette_open
            || self.close_confirm_tab.is_some()
            || self.git_restore_confirm.is_some()
            || self.export_dialog_collection.is_some()
            || self.save_dialog.is_some()
            || self.save_example_dialog.is_some()
            || self.create_example_dialog.is_some()
            || self.sidebar.folder_dialog.is_some()
            || self.sidebar.variables_dialog.is_some()
            || self.sidebar.confirm_delete.is_some()
            || self.sidebar.import_clash.is_some()
            || self.refresh.is_some()
            || self.runner.open
            || self.codegen_open
            || self.import_dialog_open
            || self.settings_page.is_some()
    }

    /// The timeout requests are sent with: the typed one, or the stock one
    /// when it is under [`MIN_TIMEOUT`] (a stale or mistyped setting, `0`
    /// and text included).
    pub(crate) fn request_timeout(&self) -> std::time::Duration {
        let typed = std::time::Duration::from_millis(self.default_timeout_ms);
        if typed >= MIN_TIMEOUT { typed } else { rustman_core::run::SendOptions::default().timeout }
    }

    /// Whether the typed timeout is being replaced by the stock one.
    pub(crate) fn timeout_overridden(&self) -> bool {
        self.request_timeout() != std::time::Duration::from_millis(self.default_timeout_ms)
    }

    pub(crate) fn active_env(&self) -> Option<&AppEnvironment> {
        self.environments.iter().find(|e| e.is_active)
    }

    /// Every variable layer a request resolves against, lowest first:
    /// process env, the collection's `.env`, global, the request's
    /// collection, the environment chain from root ancestor to `env` itself,
    /// the request's folders from outermost to innermost, and the request's
    /// own variables on top.
    pub(crate) fn scope_for(
        &self,
        request: &rustman_core::domain::model::Request,
        env: Option<&AppEnvironment>,
    ) -> rustman_core::vars::VariableScope {
        self.scope_for_parts(
            request.collection_id.as_str(),
            request.group_id.as_ref().map(|g| g.as_str()),
            &request.request_vars,
            env,
        )
    }

    /// The scope for the request in `tab`, without cloning its body text.
    pub(crate) fn scope_for_tab(
        &self,
        tab: &crate::state::tabs::RequestTabState,
        env: Option<&AppEnvironment>,
    ) -> rustman_core::vars::VariableScope {
        let collection_id = tab
            .saved_as
            .as_ref()
            .map(|(c, _)| c.as_str())
            .or(tab.scope_collection_id.as_deref())
            .unwrap_or("");
        self.scope_for_parts(collection_id, tab.saved_group_id.as_deref(), &tab.request_vars, env)
    }

    /// Reads the collection's configured `.env` file, resolved against the
    /// app data directory. Missing or blank settings yield an empty map.
    pub(crate) fn dotenv_for_collection(
        &self,
        collection: &crate::domain::collection::Collection,
    ) -> std::collections::BTreeMap<String, String> {
        let setting = collection.settings_or_default().env_file;
        let Some(path) = rustman_core::dotenv::resolve_path(&self.data_dir, &setting) else {
            return Default::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => rustman_core::dotenv::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(error) => {
                log::warn!("couldn't read {}: {error}", path.display());
                Default::default()
            }
        }
    }

    fn scope_for_parts(
        &self,
        collection_id: &str,
        group_id: Option<&str>,
        request_vars: &[crate::domain::environment::EnvVariable],
        env: Option<&AppEnvironment>,
    ) -> rustman_core::vars::VariableScope {
        use rustman_core::vars::{VariableLayer, VariableScope};
        let mut scope = VariableScope::empty();
        scope.push(VariableLayer::ProcessEnv);
        let collection = self.collections.iter().find(|c| c.id == collection_id);
        if let Some(collection) = collection {
            let dotenv = self.dotenv_for_collection(collection);
            if !dotenv.is_empty() {
                scope.push(VariableLayer::DotEnv(dotenv));
            }
        }
        if !self.global_variables.is_empty() {
            scope.push(VariableLayer::Global(self.global_variables.clone()));
        }
        if let Some(collection) = collection
            && !collection.variables.is_empty()
        {
            scope.push(VariableLayer::Collection(collection.variables.clone()));
        }
        if let Some(env) = env {
            // Parent chain, root ancestor first, the environment itself last.
            for e in env.chain(&self.environments) {
                scope.push(VariableLayer::Environment(e.variables.clone()));
            }
        }
        // Folders from outermost to innermost, each its own layer so the
        // nearest one wins.
        if let Some(group_id) = group_id {
            let mut chain: Vec<&crate::domain::group::Group> = Vec::new();
            let mut current = Some(group_id.to_owned());
            let mut seen = std::collections::HashSet::new();
            while let Some(id) = current {
                if !seen.insert(id.clone()) {
                    break;
                }
                let Some(group) = self.groups.iter().find(|g| g.id == id) else {
                    break;
                };
                chain.push(group);
                current = (!group.parent_is_collection).then(|| group.parent_id.clone());
            }
            for group in chain.into_iter().rev() {
                if !group.variables.is_empty() {
                    scope.push(VariableLayer::Folder(group.variables.clone()));
                }
            }
        }
        if !request_vars.is_empty() {
            scope.push(VariableLayer::Request(request_vars.to_vec()));
        }
        let mut oauth2 = std::collections::BTreeMap::new();
        let mut add_oauth2 = |id: &str, token: &str| {
            let (id, token) = (id.trim(), token.trim());
            if !id.is_empty() && !token.is_empty() {
                oauth2.insert(id.to_owned(), token.to_owned());
            }
        };
        for collection in &self.collections {
            if let Some(settings) = &collection.settings
                && settings.auth.auth_type == rustman_core::domain::request::AuthType::OAuth2
            {
                add_oauth2(
                    &settings.auth.oauth2_token_id,
                    &settings.auth.oauth2_access_token,
                );
            }
        }
        for group in &self.groups {
            if let Some(auth) = &group.auth
                && auth.auth_type == rustman_core::domain::request::AuthType::OAuth2
            {
                add_oauth2(&auth.oauth2_token_id, &auth.oauth2_access_token);
            }
        }
        if let Some(requests) = self.requests.get(collection_id) {
            for request in requests {
                if request.auth_type == rustman_core::domain::request::AuthType::OAuth2 {
                    add_oauth2(&request.oauth2_token_id, &request.oauth2_access_token);
                }
            }
        }
        drop(add_oauth2);
        scope.set_oauth2_tokens(oauth2);
        scope.set_oauth2_tokens(
            self.token_cache
                .named_access_tokens(rustman_core::time::now_millis()),
        );
        scope
    }

    /// Queues `changes` on the storage thread, as one transaction.
    pub(crate) fn write(&self, changes: Vec<rustman_core::store::Change>) {
        if let Some(store) = &self.store {
            store.write(changes);
        }
    }

    /// A connection of its own to the database, once every write queued so
    /// far has landed.
    #[cfg(test)]
    pub(crate) fn db(&self) -> rusqlite::Connection {
        if let Some(store) = &self.store {
            store.flush().expect("queued writes land");
        }
        crate::services::storage::open(&self.data_dir).expect("the database opens")
    }

    /// The proxy every request uses unless its collection overrides it.
    pub(crate) fn global_proxy(&self) -> crate::domain::proxy::ResolvedProxy {
        self.proxy_settings.resolve()
    }

    /// The effective proxy for a request in `collection_id`: the app-wide
    /// setting, with the collection's Inherit/Custom/Off on top.
    pub(crate) fn proxy_for_collection(
        &self,
        collection_id: Option<&str>,
    ) -> crate::domain::proxy::ResolvedProxy {
        let global = self.global_proxy();
        match collection_id.and_then(|id| self.collections.iter().find(|c| c.id == id)) {
            Some(collection) => collection.settings_or_default().proxy.resolve(&global),
            None => global,
        }
    }

    /// The certificate override saved on collection `collection_id`, if any.
    pub(crate) fn collection_accept_invalid_certs(
        &self,
        collection_id: Option<&str>,
    ) -> Option<bool> {
        collection_id
            .and_then(|id| self.collections.iter().find(|c| c.id == id))
            .and_then(|collection| collection.settings_or_default().accept_invalid_certs)
    }

    /// The effective certificate override for a request: the request's own
    /// choice, then its collection's; `None` falls back to the global setting.
    pub(crate) fn accept_invalid_certs_for(
        &self,
        collection_id: Option<&str>,
        request: Option<bool>,
    ) -> Option<bool> {
        request.or_else(|| self.collection_accept_invalid_certs(collection_id))
    }

    /// The effective "ignore certificate errors" value for a request.
    pub(crate) fn effective_accept_invalid_certs(
        &self,
        collection_id: Option<&str>,
        request: Option<bool>,
    ) -> bool {
        self.accept_invalid_certs_for(collection_id, request)
            .unwrap_or(self.tls_options.accept_invalid_certs)
    }

    /// The TLS options a request is sent with: the global settings with the
    /// request/collection certificate override applied.
    pub(crate) fn tls_for(
        &self,
        collection_id: Option<&str>,
        request: Option<bool>,
    ) -> crate::services::http::TlsOptions {
        let mut tls = self.tls_options;
        if let Some(value) = self.accept_invalid_certs_for(collection_id, request) {
            tls.accept_invalid_certs = value;
        }
        tls
    }

    /// The certificate value a request inherits when it has no override of
    /// its own: its collection's choice, or the global setting.
    pub(crate) fn inherited_accept_invalid_certs(
        &self,
        tab: &crate::state::tabs::RequestTabState,
    ) -> bool {
        self.effective_accept_invalid_certs(tab.collection_id(), None)
    }

    /// Lazily build the HTTP client for `proxy` on first use so TLS cert
    /// loading does not block the initial render. `accept_invalid_certs`
    /// overrides the global certificate policy for this request when set; the
    /// pool caches the resulting client separately from the global policy.
    ///
    /// Clients are cached in the pool because each owns its connection pool.
    /// They are built from `tls_options`, the certificate override and the
    /// proxy mode, so any change to the global settings must call
    /// `invalidate_http_client` — otherwise a new setting would silently have
    /// no effect until restart. Fails when TLS can't be set up at all (as with
    /// a broken system certificate store) or the proxy configuration is
    /// invalid.
    pub(crate) fn http_for_with(
        &self,
        proxy: &crate::domain::proxy::ResolvedProxy,
        accept_invalid_certs: Option<bool>,
    ) -> Result<reqwest::Client, String> {
        self.http_pool.client_for_with(proxy, accept_invalid_certs)
    }

    /// Drops every cached HTTP client so the next request picks up new
    /// `tls_options` or proxy settings. Also clears the connection pools,
    /// which is intended: connections negotiated under the old settings must
    /// not be reused.
    pub(crate) fn invalidate_http_client(&mut self) {
        self.http_pool = crate::services::http::ClientPool::new(self.tls_options);
    }

    /// Whether a code editor that's *currently on screen* has keyboard
    /// focus — used to decide whether Ctrl+Z/Tab should stay scoped to that
    /// editor instead of the app-level undo stack / field-navigation.
    ///
    /// Deliberately does NOT just OR together every editor's
    /// `has_keyboard_focus()` regardless of which UI tab is showing: the
    /// `CodeEditor` widget tracks focus via a single process-wide "last
    /// focused editor" id plus a per-instance flag that's only ever updated
    /// while that instance is actually being rendered. An editor that isn't
    /// currently visible (its widgets aren't in the tree, so nothing can
    /// ever tell it "you lost focus") keeps reporting whatever it last had —
    /// which, in practice, is "focused" forever once you've typed in it even
    /// once. Gating on which tab is actually showing is what makes this
    /// resilient to that staleness.
    pub(crate) fn any_visible_code_editor_focused(&self) -> bool {
        use crate::message::{RequestTab, ResponseTab};

        // Settings covers the window; with its script editors on screen,
        // Ctrl+Z and Tab must not reach the request tab underneath.
        if self.settings_page == Some(crate::ui::settings::Page::General) {
            return true;
        }

        let tab = self.tabs.active_tab();
        let request_panel_focused = match tab.active_request_tab {
            RequestTab::Body => {
                tab.body_editor.has_keyboard_focus()
                    || tab.graphql_variables_editor.has_keyboard_focus()
                    || (matches!(
                        tab.body_type,
                        crate::domain::request::BodyType::FormData
                            | crate::domain::request::BodyType::FormUrlEncoded
                    ) && tab.form_viewers.values().any(|v| v.editor().has_keyboard_focus()))
            }
            RequestTab::Scripts => {
                tab.pre_request_editor.has_keyboard_focus()
                    || tab.post_response_editor.has_keyboard_focus()
                    || tab.test_editor.has_keyboard_focus()
            }
            _ => false,
        };
        let response_panel_focused = matches!(tab.active_response_tab, ResponseTab::Body)
            && tab.response_editor.has_keyboard_focus();

        request_panel_focused || response_panel_focused
    }

    /// Whether undo (or, with `redo`, redo) stays with the focused code
    /// editor instead of going to the request. A body or GraphQL variables
    /// editor with no history left that way gives the key up when the
    /// request's next step that way restores body text, so an import that
    /// rebuilt the editor is undone right where it landed.
    pub(crate) fn code_editor_keeps_history_key(&self, redo: bool) -> bool {
        if !self.any_visible_code_editor_focused() {
            return false;
        }
        let tab = self.tabs.active_tab();
        let (steps, own): (&[_], fn(&iced_code_editor::CodeEditor) -> bool) = if redo {
            (&tab.redo, iced_code_editor::CodeEditor::can_redo)
        } else {
            (&tab.undo, iced_code_editor::CodeEditor::can_undo)
        };
        let spent = |editor: &iced_code_editor::CodeEditor| editor.has_keyboard_focus() && !own(editor);
        let body_editor_spent = tab.active_request_tab == crate::message::RequestTab::Body
            && (spent(&tab.body_editor) || spent(&tab.graphql_variables_editor));
        !(body_editor_spent && steps.last().is_some_and(crate::state::tabs::EditSnapshot::keeps_body))
    }
}

/// Reverse-DNS application id, and the basename of the installed
/// `.desktop` file (`packaging/linux/io.github.animeshchaudhri.rustman.desktop`).
///
/// On Wayland this is the *only* way a window gets an icon: the compositor
/// ignores the pixel buffer set via `window::Settings::icon` (that is an X11 /
/// Windows mechanism) and instead looks up an installed icon by matching the
/// app id against a `.desktop` file. With this unset — it defaults to an empty
/// string — Rustman showed the generic placeholder icon in the dock, task
/// switcher and window list on every Wayland desktop (GNOME, KDE, Sway).
pub const APP_ID: &str = "io.github.animeshchaudhri.rustman";

/// The window's size on first open.
pub const WINDOW_SIZE: Size = Size::new(1280.0, 800.0);

/// Saved or reported sizes smaller than this are ignored.
pub(crate) const MIN_WINDOW_SIZE: Size = Size::new(400.0, 300.0);

pub(crate) fn valid_window_size(width: f32, height: f32) -> Option<Size> {
    (width.is_finite()
        && height.is_finite()
        && width >= MIN_WINDOW_SIZE.width
        && height >= MIN_WINDOW_SIZE.height)
        .then_some(Size::new(width, height))
}

pub(crate) fn window_settings(state: &AppState) -> iced::window::Settings {
    // The app draws its own title row. macOS keeps native decorations so
    // the traffic lights stay, with the title bar hidden behind the content.
    iced::window::Settings {
        size: state.window_prefs.window_size.unwrap_or(WINDOW_SIZE),
        icon: app_icon(),
        decorations: cfg!(target_os = "macos"),
        #[cfg(target_os = "linux")]
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: APP_ID.to_owned(),
            ..Default::default()
        },
        #[cfg(target_os = "macos")]
        platform_specific: iced::window::settings::PlatformSpecific {
            title_hidden: true,
            titlebar_transparent: true,
            fullsize_content_view: true,
        },
        ..iced::window::Settings::default()
    }
}

pub fn run() -> iced::Result {
    let state = boot::load(boot::data_dir());
    let window = window_settings(&state);
    let initial = std::cell::RefCell::new(Some(state));
    iced::application(
        move || {
            let state = initial
                .borrow_mut()
                .take()
                .unwrap_or_else(|| boot::load(boot::data_dir()));
            boot::start(state)
        },
        update::update,
        view,
    )
        .title("Rustman")
        .font(include_bytes!("../../assets/fonts/lucide.ttf").as_slice())
        .font(include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf").as_slice())
        .font(include_bytes!("../../assets/fonts/NotoSans-Regular.ttf").as_slice())
        .font(include_bytes!("../../assets/fonts/NotoSans-Medium.ttf").as_slice())
        .font(include_bytes!("../../assets/fonts/Inter-Regular.ttf").as_slice())
        .font(include_bytes!("../../assets/fonts/Inter-Medium.ttf").as_slice())
        .font(include_bytes!("../../assets/fonts/FiraCode-Regular.ttf").as_slice())
        .default_font(crate::ui::theme::ui_font())
        .window(window)
        .subscription(subscription::subscription)
        .theme(app_theme)
        .scale_factor(|state: &AppState| state.ui_scale as f32)
        .exit_on_close_request(false)
        .run()
}

fn app_theme(_state: &AppState) -> iced::Theme {
    crate::ui::theme::Palette::iced_theme()
}

fn view(state: &AppState) -> Element<'_, Message> {
    crate::ui::layout::view(state)
}

fn app_icon() -> Option<iced::window::Icon> {
    const ICON_BYTES: &[u8] = include_bytes!("../../public/icon.png");

    match iced::window::icon::from_file_data(ICON_BYTES, Some(image::ImageFormat::Png)) {
        Ok(icon) => Some(icon),
        Err(err) => {
            log::warn!("could not build the app icon from public/icon.png: {err}");
            None
        }
    }
}

/// Runs `task` to the end, feeding each message it produces, and those of
/// storage writes that failed meanwhile, back through `update` as the
/// runtime would, until nothing is left to run.
#[cfg(test)]
pub(crate) fn settle(state: &mut AppState, task: iced::Task<crate::message::Message>) {
    use futures_util::StreamExt;

    let mut messages: Vec<crate::message::Message> = match iced_runtime::task::into_stream(task) {
        Some(stream) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a test runtime")
            .block_on(
                stream
                    .filter_map(|action| async move {
                        match action {
                            iced_runtime::Action::Output(message) => Some(message),
                            _ => None,
                        }
                    })
                    .collect(),
            ),
        None => Vec::new(),
    };
    messages.extend(state.store.as_ref().map(store::Store::failed_so_far).unwrap_or_default());
    for message in messages {
        let next = crate::app::update::update(state, message);
        settle(state, next);
    }
}
