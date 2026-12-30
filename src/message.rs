use crate::services::http::HttpResult;
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum Message {
    Sidebar(SidebarMsg),
    Request(RequestMsg),
    Response(ResponseMsg),
    WebSocket(WsMsg),
    Sse(SseMsg),
    Palette(PaletteMsg),
    SaveDialog(SaveDialogMsg),
    Git(GitMsg),
    Import(ImportMsg),
    App(AppMsg),
    Collection(CollectionMsg),
    Example(ExampleMsg),
    Runner(RunnerMsg),
    Settings(SettingsMsg),
    Layout(LayoutMsg),
    Window(WindowMsg),
    #[cfg(feature = "self-update")]
    Update(UpdateMsg),
    /// Keyboard modifiers changed. Tracked so a Shift+click in a plain
    /// `text_editor` (URL bar, bulk editors, global scripts) can extend the
    /// selection — iced's editor reports clicks without modifiers.
    ModifiersChanged(iced::keyboard::Modifiers),
}

// ── Sidebar ───────────────────────────────────────────────────────────────────

/// The header's "New folder" dialog.
#[derive(Debug, Clone)]
pub enum FolderDialogMsg {
    Opened,
    NameChanged(String),
    TagsChanged(String),
    /// A collection or folder id.
    ParentSelected(String),
    NewCollectionToggled,
    NewCollectionNameChanged(String),
    Confirmed,
    Closed,
}

#[derive(Debug, Clone)]
pub enum SidebarMsg {
    PanelSelected(SidebarPanel),
    /// Open the saved request with this id in a tab.
    RequestOpened(String),
    NewCollection,
    NewRequestIn {
        parent_id: String,
        parent_is_collection: bool,
    },
    NewGroupIn {
        parent_id: String,
        parent_is_collection: bool,
    },
    /// Ask before deleting a collection or folder and everything in it.
    DeleteAsked(crate::state::sidebar::DeleteTarget),
    DeleteConfirmed,
    DeleteCancelled,
    /// Deleted at once; the toast offers an undo.
    DeleteRequest {
        id: String,
        collection_id: String,
    },
    UndoDelete,
    /// The undo toast of deletion number `.0` timed out.
    UndoExpired(u64),
    CloneRequest {
        id: String,
        collection_id: String,
    },
    RenameStarted(crate::state::sidebar::RenameTarget),
    /// The open rename field's text changed; applied immediately.
    RenameEdited(String),
    RenameFinished,
    /// Escape: restore the name an open rename started from, and close an
    /// open row menu.
    CancelRename,
    /// Left button went down on a row. A release with no real movement is a
    /// click; travel past the threshold makes it a drag.
    ItemPressed(String),
    ItemDragStarted(String),
    /// During an active drag, the pointer is over `id` in drop slot `position`.
    ItemDragHover {
        id: String,
        position: crate::state::sidebar::DropPosition,
    },
    ItemDragLeave(String),
    /// The pressed row saw the left button go up, wherever the pointer was.
    ItemDragEnd,
    /// Backstop from a global listener for a release (`pressed: false`) or a
    /// new press the pressed row never saw. Only touches an active drag.
    ItemDragStray { pressed: bool },
    /// Escape or window focus loss mid-gesture: abandon it, no click.
    ItemDragCancel,
    /// Toggle the action menu of the tree row with this id.
    ContextMenuOpened(String),
    ContextMenuClosed,
    /// The collections tree scrolled to this vertical offset.
    TreeScrolled(f32),
    /// Open the history entry with this id in a tab.
    HistoryEntryOpened(String),
    /// The entry `HistoryEntryOpened` asked for; `None` when it was deleted meanwhile.
    HistoryRequestLoaded(Result<Option<Box<crate::domain::history::HistoryEntry>>, String>),
    ClearHistory,
    FolderDialog(FolderDialogMsg),
    EnvironmentSelected(String),
    EnvironmentCreated,
    EnvironmentDeleted(String),
    EnvironmentToggleEdit(String),
    EnvironmentVarAdded(String),
    /// Environment id, row id, then the new text.
    EnvironmentVarKeyChanged(String, String, String),
    EnvironmentVarValueChanged(String, String, String),
    EnvironmentVarToggled(String, String),
    EnvironmentVarKindChanged(String, String, crate::domain::environment::VariableKind),
    EnvironmentVarSecretToggled(String, String),
    /// Environment id, row id, then the new description.
    EnvironmentVarDescriptionChanged(String, String, String),
    EnvironmentVarRemoved(String, String),
    /// Environment id and the new colour (`None` clears it).
    EnvironmentColorChanged(String, Option<String>),
    /// Environment id and its new parent (`None` clears it).
    EnvironmentParentChanged(String, Option<String>),
    /// Open the variables editor for a collection or folder.
    VariablesOpened(VariablesTarget),
    VariablesDialog(VariablesDialogMsg),
    /// Open the auth editor for a folder.
    FolderAuthOpened(String),
    FolderAuthDialog(FolderAuthDialogMsg),
    ToggleCollapsed,
}

/// Which collection, folder or workspace scope a variables dialog edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VariablesTarget {
    Collection(String),
    Folder(String),
    Global,
}


/// A text field of the OAuth 2.0 auth form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuth2Field {
    AuthorizationUrl,
    AccessTokenUrl,
    RefreshTokenUrl,
    ClientId,
    ClientSecret,
    Scope,
    Username,
    Password,
    RedirectUri,
    TokenId,
    TokenPrefix,
    TokenParam,
    AccessToken,
    RefreshToken,
}

/// A text field of the AWS SigV4 auth form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwsV4Field {
    AccessKeyId,
    SecretAccessKey,
    SessionToken,
    Region,
    Service,
    ProfileName,
}

/// One edit to an OAuth 2.0 extra-params row.
#[derive(Debug, Clone)]
pub enum OAuth2ExtraParamAction {
    Toggled(String),
    KeyChanged(String, String),
    ValueChanged(String, String),
    Removed(String),
    Appended(KvField, String),
}

/// Which OAuth 2.0 auth a fetched token came back for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuth2TokenTarget {
    Request(String),
    Collection(String),
    Folder(String),
}

/// Messages from the folder auth dialog.
#[derive(Debug, Clone)]
pub enum FolderAuthDialogMsg {
    AuthTypeChanged(String),
    BearerTokenChanged(String),
    BasicUserChanged(String),
    BasicPassChanged(String),
    ApiKeyNameChanged(String),
    ApiKeyValueChanged(String),
    ApiKeyLocationChanged(String),
    CookieStringChanged(String),
    JwtSecretChanged(String),
    JwtSubjectChanged(String),
    WsseUsernameChanged(String),
    WssePasswordChanged(String),
    DigestUsernameChanged(String),
    DigestPasswordChanged(String),
    NtlmUsernameChanged(String),
    NtlmPasswordChanged(String),
    NtlmDomainChanged(String),
    OAuth2GrantChanged(String),
    OAuth2FieldChanged(OAuth2Field, String),
    OAuth2PlacementChanged(String),
    OAuth2AutoFetchToggled,
    OAuth2AutoRefreshToggled,
    OAuth2ExtraParams(OAuth2ExtraParamAction),
    OAuth2FetchToken,
    OAuth2ClearCache,
    AwsV4FieldChanged(AwsV4Field, String),
    TagsChanged(String),
    PreRequestEdited(iced::widget::text_editor::Action),
    PostResponseEdited(iced::widget::text_editor::Action),
    TestsEdited(iced::widget::text_editor::Action),
    Closed,
}

/// Messages from the collection/folder variables dialog.
#[derive(Debug, Clone)]
pub enum VariablesDialogMsg {
    Added,
    Removed(String),
    Toggled(String),
    KeyChanged(String, String),
    ValueChanged(String, String),
    KindChanged(String, crate::domain::environment::VariableKind),
    SecretToggled(String),
    DescriptionChanged(String, String),
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarPanel {
    Collections,
    History,
    Environments,
    Git,
}

// ── Collection page ───────────────────────────────────────────────────────────

/// Messages from the dedicated (non-modal) collection settings page.
#[derive(Debug, Clone)]
pub enum CollectionMsg {
    TabSelected(crate::state::collection_page::CollectionTab),
    SettingsTabSelected(crate::state::collection_page::CollectionSettingsTab),
    TagsChanged(String),
    Saved,
    Closed,
    // Headers
    HeaderToggled(String),
    HeaderKeyChanged(String, String),
    HeaderValueChanged(String, String),
    HeaderRemoved(String),
    /// Typing into the headers table's placeholder row adds a row.
    HeaderAppended(KvField, String),
    HeadersBulkToggle,
    HeadersBulkEdited(iced::widget::text_editor::Action),
    // Vars (pre-request collection variables and post-response variables)
    VarAdded(crate::state::collection_page::CollectionVarsPart),
    VarRemoved(crate::state::collection_page::CollectionVarsPart, String),
    VarToggled(crate::state::collection_page::CollectionVarsPart, String),
    VarKeyChanged(crate::state::collection_page::CollectionVarsPart, String, String),
    VarValueChanged(crate::state::collection_page::CollectionVarsPart, String, String),
    VarKindChanged(
        crate::state::collection_page::CollectionVarsPart,
        String,
        crate::domain::environment::VariableKind,
    ),
    VarSecretToggled(crate::state::collection_page::CollectionVarsPart, String),
    VarDescriptionChanged(crate::state::collection_page::CollectionVarsPart, String, String),
    // Auth
    AuthTypeChanged(String),
    BearerTokenChanged(String),
    BasicUserChanged(String),
    BasicPassChanged(String),
    ApiKeyNameChanged(String),
    ApiKeyValueChanged(String),
    ApiKeyLocationChanged(String),
    CookieStringChanged(String),
    JwtSecretChanged(String),
    JwtSubjectChanged(String),
    WsseUsernameChanged(String),
    WssePasswordChanged(String),
    DigestUsernameChanged(String),
    DigestPasswordChanged(String),
    NtlmUsernameChanged(String),
    NtlmPasswordChanged(String),
    NtlmDomainChanged(String),
    OAuth2GrantChanged(String),
    OAuth2FieldChanged(OAuth2Field, String),
    OAuth2PlacementChanged(String),
    OAuth2AutoFetchToggled,
    OAuth2AutoRefreshToggled,
    OAuth2ExtraParams(OAuth2ExtraParamAction),
    OAuth2FetchToken,
    OAuth2ClearCache,
    AwsV4FieldChanged(AwsV4Field, String),
    // Script and Tests editors
    PreRequestEdited(iced::widget::text_editor::Action),
    PostResponseEdited(iced::widget::text_editor::Action),
    TestsEdited(iced::widget::text_editor::Action),
    ScriptFlowChanged(crate::domain::collection::ScriptFlow),
    // Protobuf
    ProtoFileAdded,
    ProtoFileChanged(usize, String),
    ProtoFileRemoved(usize),
    ImportPathAdded,
    ImportPathChanged(usize, String),
    ImportPathToggled(usize),
    ImportPathRemoved(usize),
    // Settings → Presets
    PresetRequestTypeChanged(crate::domain::collection::PresetRequestType),
    PresetRequestUrlChanged(String),
    PresetEnvironmentChanged(Option<String>),
    EnvFileChanged(String),
    // Settings → Proxy
    ProxyModeChanged(crate::domain::collection::ProxyMode),
    ProxyProtocolChanged(String),
    ProxyHostnameChanged(String),
    ProxyPortChanged(String),
    ProxyAuthToggled,
    ProxyUsernameChanged(String),
    ProxyPasswordChanged(String),
    ProxyBypassChanged(String),
    // Settings → Client certificates
    CertAdded,
    CertRemoved(usize),
    CertDomainChanged(usize, String),
    CertTypeChanged(usize, crate::domain::collection::ClientCertificateType),
    CertFilePathChanged(usize, String),
    CertKeyFilePathChanged(usize, String),
    CertPfxFilePathChanged(usize, String),
    CertPassphraseChanged(usize, String),
    CertDisabledToggled(usize),
    // Settings → Protocols
    HttpVersionChanged(crate::domain::collection::HttpVersionMode),
    GraphqlVersionChanged(crate::domain::collection::HttpVersionMode),
    // Settings → TLS
    AcceptInvalidCertsToggled,
    AcceptInvalidCertsReset,
}

// ── Request ───────────────────────────────────────────────────────────────────

/// A file read for a form upload.
#[derive(Debug, Clone)]
pub struct PickedFile {
    pub name: String,
    pub base64: String,
}

impl Message {
    /// This request field edit as a paste: an undo step of its own.
    pub fn pasted(self) -> Self {
        match self {
            Self::Request(edit) => Self::Request(RequestMsg::Pasted(Box::new(edit))),
            other => other,
        }
    }
}

impl PickedFile {
    /// Size of the file itself, not of its base64 text.
    pub fn size(&self) -> usize {
        let padding = self.base64.bytes().rev().take_while(|&b| b == b'=').count();
        self.base64.len() / 4 * 3 - padding
    }
}

#[derive(Debug, Clone)]
pub enum RequestMsg {
    UrlChanged(String),
    /// Actions from the URL bar editor. The bar performs nothing itself —
    /// the handler decides per action (see `handle`), which is what lets
    /// huge pastes route to import without ever entering the widget.
    UrlEdited(iced::widget::text_editor::Action),
    MethodChanged(crate::domain::request::HttpMethod),
    TabSelected(RequestTab),
    // Headers
    // Header and param rows go by id: an index from the last frame points
    // at another row once one before it is removed.
    HeaderToggled(String),
    HeaderKeyChanged(String, String),
    HeaderValueChanged(String, String),
    HeaderAdded,
    HeaderRemoved(String),
    /// Typing into the headers table's placeholder row adds a row.
    HeaderAppended(KvField, String),
    HeadersBulkToggle,
    HeadersBulkEdited(iced::widget::text_editor::Action),
    // Params
    ParamToggled(String),
    ParamKeyChanged(String, String),
    ParamValueChanged(String, String),
    ParamAdded,
    ParamRemoved(String),
    /// Typing into the params table's placeholder row adds a row.
    ParamAppended(KvField, String),
    ParamsBulkToggle,
    ParamsBulkEdited(iced::widget::text_editor::Action),
    // Body
    BodyTypeChanged(crate::domain::request::BodyType),
    BodyEdited(iced_code_editor::Message),
    GraphQLVariablesEdited(iced_code_editor::Message),
    /// The operation name sent as `operationName` when the query has several.
    GraphQlOperationChanged(String),
    /// POST the fixed introspection query to the request URL.
    GraphQlIntrospect,
    /// Check/uncheck a field in the schema explorer's query builder.
    GraphQlBuilderFieldToggled(
        rustman_core::graphql::GraphQlOperation,
        Vec<String>,
    ),
    /// Expand/collapse a field's nested type in the schema explorer.
    GraphQlBuilderNodeToggled(
        rustman_core::graphql::GraphQlOperation,
        Vec<String>,
    ),
    /// Choose which operation section the builder preview targets.
    GraphQlBuilderOperationSelected(rustman_core::graphql::GraphQlOperation),
    /// Insert the built query at the end of the editor.
    GraphQlBuilderInsert,
    /// Replace the editor with the built query.
    GraphQlBuilderReplace,
    /// Move the highlighted GraphQL completion entry by this many rows.
    GraphQlCompletionMoved(i32),
    /// Insert GraphQL completion candidate at this index.
    GraphQlCompletionAccepted(usize),
    /// Insert the highlighted GraphQL completion entry.
    GraphQlCompletionAcceptedSelected,
    /// Dismiss the GraphQL completion popup.
    GraphQlCompletionDismissed,
    FormFieldAdded,
    /// Typing into the form table's placeholder row adds a row.
    FormFieldAppended(KvField, String),
    FormFieldToggled(String),
    FormFieldRemoved(String),
    FormFieldKeyChanged(String, String),
    FormFieldValueChanged(String, String),
    /// Toggle the expanded (paged) editor for a big form value.
    FormValueExpandToggled(String),
    FormValuePagePrev(String),
    FormValuePageNext(String),
    /// Editor events from an expanded form editor. Content edits write back
    /// into the field value at once (see `FormValueEditor::update_editor`).
    FormValueEdited(String, iced_code_editor::Message),
    /// Copy a form field's full value to the clipboard.
    FormValueCopy(String),
    /// URL-bar input too large to be a URL and not a recognized command.
    /// Dropped (the old URL is kept) so megabytes can never sit in the
    /// single-line input and freeze its per-grapheme layout every frame.
    /// Carries the rejected byte length for the status message.
    OversizedUrlRejected(usize),
    // Auth
    AuthTypeChanged(String),
    BearerTokenChanged(String),
    BasicUserChanged(String),
    BasicPassChanged(String),
    ApiKeyNameChanged(String),
    ApiKeyValueChanged(String),
    ApiKeyLocationChanged(String),
    CookieStringChanged(String),
    ToggleBasicPassVisibility,
    // JWT auth
    JwtSecretChanged(String),
    JwtSubjectChanged(String),
    JwtAlgoChanged(String),
    WsseUsernameChanged(String),
    WssePasswordChanged(String),
    DigestUsernameChanged(String),
    DigestPasswordChanged(String),
    NtlmUsernameChanged(String),
    NtlmPasswordChanged(String),
    NtlmDomainChanged(String),
    OAuth2GrantChanged(String),
    OAuth2FieldChanged(OAuth2Field, String),
    OAuth2PlacementChanged(String),
    OAuth2AutoFetchToggled,
    OAuth2AutoRefreshToggled,
    OAuth2ExtraParams(OAuth2ExtraParamAction),
    OAuth2FetchToken,
    OAuth2ClearCache,
    AwsV4FieldChanged(AwsV4Field, String),
    // Form file upload
    FormFieldTypeToggled(String),
    FormFieldPickFile(String),
    /// A file read for form field `field_id` of tab `tab_id`, or why it
    /// couldn't be.
    FormFieldFilePicked {
        tab_id: String,
        field_id: String,
        /// The path a pasted command named the file by; `None` when it was
        /// picked in the file dialog.
        pasted_path: Option<String>,
        file: Result<PickedFile, String>,
    },
    // Scripts
    PreRequestScriptEdited(iced_code_editor::Message),
    PostResponseScriptEdited(iced_code_editor::Message),
    TestScriptEdited(iced_code_editor::Message),
    // Request-scope variables
    VarAdded,
    VarRemoved(String),
    VarToggled(String),
    VarKeyChanged(String, String),
    VarValueChanged(String, String),
    VarKindChanged(String, crate::domain::environment::VariableKind),
    VarSecretToggled(String),
    /// Row id, then the new description.
    VarDescriptionChanged(String, String),
    // Variable completion popup
    /// Alt+Space: open the completion popup for the field last typed in.
    CompletionRequested,
    /// Move the highlighted completion entry by this many rows.
    CompletionMoved(i32),
    /// Insert the highlighted completion entry.
    CompletionAcceptedSelected,
    /// Dismiss the completion popup without inserting anything.
    CompletionDismissed,
    /// Insert `{{name}}` at the open placeholder (or at the end).
    CompletionAccepted(String),
    /// Pointer moved over the URL bar, at this x offset inside the bar.
    /// `None` means the pointer is below the bar (over the preview row):
    /// keep the hovered variable so its control stays reachable.
    UrlHovered(Option<f32>),
    /// Pointer left the URL bar and its hover preview.
    UrlHoverExited,
    /// Open the "create variable" menu for this unresolved `{{name}}`.
    VariableMenuOpened(String),
    // Undefined-variable chip
    /// Create the variable in one of the scopes from the undefined-chip menu.
    VariableCreated {
        name: String,
        scope: VariableScopeChoice,
    },
    // Settings (per-request)
    TimeoutChanged(String),
    FollowRedirectsToggled,
    TagsChanged(String),
    MaxRedirectsChanged(String),
    EncodeUrlToggled,
    AcceptInvalidCertsToggled,
    AcceptInvalidCertsReset,
    // WebSocket
    WsConnect,
    WsDisconnect,
    WsMessageChanged(String),
    WsSend,
    // Tabs
    NewTab,
    /// By tab id: an index would point at another tab once an earlier
    /// close lands.
    CloseTab(String),
    /// Close a tab from the open-tabs menu, keeping the menu open so several
    /// tabs can be closed in a row.
    CloseTabFromMenu(String),
    CloseCurrentTab,
    ConfirmCloseTab,
    CancelCloseTab,
    SwitchTab(usize),
    // Actions
    Send,
    Abort,
    Undo,
    Redo,
    /// A field edit made by pasting: an undo step of its own.
    Pasted(Box<RequestMsg>),
    SaveRequest,
    ImportCurl(String),
    ImportHttpie(String),
    /// A command parsed off the UI thread (clipboard/file import, or a large
    /// URL-bar paste). Applied exactly like a synchronous import; carries the
    /// original byte length for the paste-guard check.
    ImportCommandParsed {
        /// The tab the command was pasted into; the user may have switched
        /// tabs while it parsed.
        tab_id: String,
        parsed: crate::services::curl::ParsedCurl,
        cmd_len: usize,
    },
    /// A background command parse died before producing a result.
    ImportCommandFailed(String),
    /// Import dialog (clipboard/file path that never puts megabytes through
    /// a text widget — see `URL_GUARD_LEN`).
    OpenImportDialog,
    CloseImportDialog,
    ImportFromClipboard,
    /// The clipboard's text, for the tab that was active when the import
    /// was asked for.
    ImportClipboardText {
        tab_id: String,
        text: Option<String>,
    },
    ImportFromFile,
    /// The picked file's name and its bytes, or why they couldn't be read,
    /// for the tab that was active when the import was asked for.
    ImportFileReady {
        tab_id: String,
        file: Option<(String, Result<Vec<u8>, String>)>,
    },
    ExportCurl,
    /// Open the code generator with the last chosen language.
    OpenCodeGenerator,
    CodegenTargetChanged(crate::services::codegen::Target),
    /// The code dialog's "keep {{variables}}" toggle.
    CodegenKeepVariablesToggled,
    CloseCodegenModal,
    CopyCodegenToClipboard,
    FormatBody,
    ToggleBodyIndentStyle,
    CommentToggle,
    /// `.1` for tab `.0` rather than the active one: what a code editor's
    /// task sends back (a Ctrl+V clipboard read) can arrive after a tab
    /// switch. Dropped once that tab is closed.
    ForTab(String, Box<RequestMsg>),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum RequestTab {
    #[default]
    Params,
    Headers,
    Body,
    Auth,
    Vars,
    Scripts,
    Settings,
    WebSocket,
}

/// Where an undefined variable can be created from the URL bar's chip menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariableScopeChoice {
    Request,
    Collection,
    Environment,
    Global,
}

// ── Response examples ─────────────────────────────────────────────────────────

/// Messages for response examples: saving the current response, creating one
/// by hand, opening the read-only view, trying it and deleting it.
#[derive(Debug, Clone)]
pub enum ExampleMsg {
    SaveNameChanged(String),
    SaveConfirmed,
    SaveClosed,
    CreateOpened {
        collection_id: String,
        request_id: String,
    },
    CreateNameChanged(String),
    CreateStatusChanged(String),
    CreateStatusTextChanged(String),
    CreateHeadersEdited(iced::widget::text_editor::Action),
    CreateBodyEdited(iced::widget::text_editor::Action),
    CreateConfirmed,
    CreateClosed,
    Opened {
        collection_id: String,
        request_id: String,
        example_id: String,
    },
    Closed,
    Try,
    /// Open an example and immediately send it in a new unlinked tab.
    TryRequested {
        collection_id: String,
        request_id: String,
        example_id: String,
    },
    Delete {
        collection_id: String,
        request_id: String,
        example_id: String,
    },
}

// ── Response ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum ResponseMsg {
    TabSelected(ResponseTab),
    /// Show an HTML response body as its rendered preview or its raw source.
    HtmlViewModeSelected(HtmlViewMode),
    /// Open the "Save response" name dialog for the active tab.
    SaveExample,
    CopyBody,
    /// Save the raw bytes of the current binary response to a file.
    SaveBody,
    /// Result of `SaveBody`; `Ok` carries the written path.
    BodySaved(Result<String, String>),
    /// Render the current HTML response in the system browser.
    OpenBodyInBrowser,
    /// Result of `OpenBodyInBrowser`.
    BodyOpened(Result<(), String>),
    ViewerEdited(iced_code_editor::Message),
    ConsoleEdited(iced::widget::text_editor::Action),
    /// Copy the whole script log, past what the console shows.
    CopyConsole,
    ClearConsole,
    /// Step the response viewer one page (see `page_starts` in state/tabs).
    ViewerPagePrev,
    ViewerPageNext,
    /// Open (or re-focus) the body find bar — the toolbar button, or Ctrl+F.
    /// Searches the whole body, not just the shown page.
    SearchOpen,
    SearchClose,
    SearchQueryChanged(String),
    /// Typing in the find bar paused: scan for query edit `edit` of tab
    /// `tab_id` unless something newer came first.
    SearchSettled { tab_id: String, edit: u64 },
    SearchToggleCase,
    /// Enter / F3 and Shift+Enter / Shift+F3: step matches, wrapping.
    SearchNext,
    SearchPrev,
    /// Show or hide the raw error on the failure card.
    FailureDetailsToggled,
}

/// A cell of a key-value table's placeholder row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvField {
    Key,
    Value,
}

/// The dropdown menus of the main panes. At most one is open at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuId {
    BodyType,
    Method,
    UrlActions,
    Environment,
    OpenTabs,
    /// The collections sidebar's "New" menu.
    SidebarNew,
    /// Value suggestions for the header in this row.
    HeaderSuggestions(usize),
    /// Settings → Appearance → Interface zoom.
    SettingsZoom,
    /// The creation menu of an undefined variable.
    UndefinedVariable,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum ResponseTab {
    #[default]
    Body,
    Headers,
    Cookies,
    Tests,
}

/// How an HTML response body is shown in the response Body tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HtmlViewMode {
    /// Readable text rendered from the HTML.
    #[default]
    Preview,
    /// The raw HTML source in the response viewer.
    Raw,
}

// ── WebSocket ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
/// Events from a tab's WebSocket stream. Each carries the tab it belongs to:
/// a background tab's socket must never write into whichever tab is in front.
pub enum WsMsg {
    TextFrame {
        tab_id: String,
        text: String,
        truncated: bool,
    },
    BinaryFrame {
        tab_id: String,
        len: usize,
        head: Vec<u8>,
    },
    Disconnected {
        tab_id: String,
    },
    Error {
        tab_id: String,
        error: String,
    },
    Handshake {
        tab_id: String,
        sender: mpsc::Sender<String>,
    },
}

// ── Server-Sent Events ────────────────────────────────────────────────────────

/// Events from a tab's live SSE response stream. Each carries the tab it
/// belongs to and the request generation that opened it, so a stream from a
/// background tab or an earlier send never touches another response.
#[derive(Debug, Clone)]
pub enum SseMsg {
    Event {
        tab_id: String,
        generation: u64,
        event: crate::services::http::SseEvent,
    },
    Error {
        tab_id: String,
        generation: u64,
        error: String,
    },
    Closed {
        tab_id: String,
        generation: u64,
    },
}

// ── Git panel ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum GitMsg {
    Refresh,
    /// A background job ended with this message; the next one may start.
    JobFinished(Box<GitMsg>),
    Loaded(Box<GitView>),
    /// The checked-out branch of `repo`, read from HEAD alone.
    BranchLoaded {
        repo: String,
        branch: Option<String>,
    },
    /// The global git identity, read once at start.
    DefaultIdentityLoaded(Option<crate::services::vcs::GitIdentity>),
    SelectRepo(String),
    CloneUrlChanged(String),
    CloneRepo,
    OpenFolder,
    FolderPicked(Option<std::path::PathBuf>),
    /// What the picked folder holds, before anything is added or created.
    FolderProbed {
        path: std::path::PathBuf,
        folder: crate::services::vcs::Folder,
    },
    /// Initialise the folder the panel asked about, then add it.
    ConfirmInit,
    /// Close the panel's question without doing anything.
    DismissPrompt,
    RepoAdded(Box<RepoAddPayload>),
    /// Ask how to remove the repository with this id.
    RemoveRepo(String),
    /// Remove the repository, deleting its collections from the workspace or
    /// keeping them out of every repository.
    ConfirmRemoveRepo { id: String, keep_collections: bool },
    CommitMessageChanged(String),
    Commit,
    RemoteUrlChanged(String),
    SetRemote,
    Fetch,
    Pull,
    Push,
    NewBranchNameChanged(String),
    CreateBranch,
    SwitchBranch(String),
    /// The switch was refused: these uncommitted files would be lost.
    SwitchBlocked {
        repo: String,
        generation: u64,
        branch: String,
        changes: Vec<String>,
    },
    /// Switch to the branch anyway, discarding uncommitted edits.
    DiscardAndSwitch(String),
    /// Show this tab's request as git changed it, dropping the tab's edits.
    ReloadTab(String),
    /// Keep this tab's edits over the version git brought in.
    KeepMine(String),
    AskRestore(String),
    CancelRestore,
    RestoreCommit(String),
    ToggleDiff,
    DiffLoaded {
        repo: String,
        generation: u64,
        diff: String,
    },
    Synced(Box<SyncPayload>),
    HistorySearchChanged(String),
    Done(String),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct RepoSummary {
    pub id: String,
    pub health: RepoHealth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoHealth {
    Ready { branch: String, changes: usize },
    /// The folder is gone: moved, deleted or on an unmounted drive.
    Missing,
    /// The folder exists but is no longer a repository.
    NotARepository,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct GitView {
    /// The repository and repo-switch generation the view was read for.
    pub repo: String,
    pub generation: u64,
    pub summaries: Vec<RepoSummary>,
    pub status: Option<crate::services::vcs::RepoStatus>,
    pub branches: Vec<crate::services::vcs::BranchInfo>,
    pub log: Vec<crate::services::vcs::CommitInfo>,
    /// Names, from the last commit, of collections whose files were deleted.
    pub removed_names: std::collections::HashMap<String, String>,
    /// What the working tree write had to leave out, for the panel.
    pub warnings: Vec<String>,
    /// Who plain `git commit` would commit as in the repository.
    pub identity: Option<crate::services::vcs::GitIdentity>,
}

#[derive(Debug, Clone)]
pub struct RepoAddPayload {
    pub name: String,
    pub path: std::path::PathBuf,
    pub remote_url: Option<String>,
    pub loaded: crate::services::vcs::LoadedCollections,
    pub global_script: Option<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct SyncPayload {
    pub repo_id: String,
    /// The repository's collections as saved when the job started: what
    /// `loaded` replaces.
    pub base: Vec<crate::domain::group::ImportedCollection>,
    pub loaded: crate::services::vcs::LoadedCollections,
    pub label: String,
    pub global_script: Option<(String, String)>,
}

// ── Save dialog ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum SaveDialogMsg {
    Close,
    NameChanged(String),
    SearchChanged(String),
    ParentSelected(String),
    ToggleNewCollection,
    NewCollectionNameChanged(String),
    Confirm,
}

// ── Command palette ───────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum PaletteMsg {
    Open,
    Close,
    QueryChanged(String),
    MoveDown,
    MoveUp,
    Confirm,
    ConfirmAt(usize),
    /// The result list scrolled to this vertical offset.
    Scrolled(f32),
}

// ── Import / Export ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClashChoice {
    Replace,
    Copy,
    Skip,
}

#[derive(Debug, Clone)]
pub enum ImportMsg {
    /// Pick a collection file (Postman, Bruno, OpenAPI, OpenCollection, HAR,
    /// Insomnia, WSDL, HTTPie or Rustman) to import.
    ImportCollectionFile,
    /// Pick a Bruno project folder to import.
    ImportCollectionFolder,
    OpenExportDialog(String),
    CloseExportDialog,
    /// The Export dialog's "Include secrets" switch.
    ExportIncludeSecretsToggled,
    ExportCollection(String),
    ExportCollectionJson(String),
    ExportCollectionOpenApi(String),
    ExportCollectionOpenCollection(String),
    ExportCollectionHar(String),
    /// Export one collection as standalone HTML documentation.
    ExportDocs(String),
    ExportAllCollections,
    CollectionsImported(crate::services::import::ImportOutcome),
    /// Start card: fill in the sample request and send it.
    SampleRequested,
    /// The answer to an imported collection whose ids are taken.
    ClashResolved(ClashChoice),
    ExportDone(String),
    ExportFailed(String),
    Error(String),
    /// The Import dialog's "From a URL" form.
    Url(UrlMsg),
    /// Fetching a collection's source again.
    Refresh(RefreshMsg),
}

#[derive(Debug, Clone)]
pub enum UrlMsg {
    UrlChanged(String),
    HeaderNameChanged(String),
    HeaderValueChanged(String),
    Submitted,
    Fetched {
        generation: u64,
        outcome: Result<crate::services::source::Fetched, String>,
    },
}

#[derive(Debug, Clone)]
pub enum RefreshMsg {
    /// Refresh the collection with this id.
    Asked(String),
    Fetched {
        generation: u64,
        outcome: Result<crate::services::source::Fetched, String>,
    },
    /// Replace the collection with what was fetched.
    Confirmed,
    Closed,
}

// ── Collection runner ─────────────────────────────────────────────────────────

/// The collection runner dialog and its background run.
#[derive(Debug, Clone)]
pub enum RunnerMsg {
    /// Open the runner on the active tab's collection, or the first one.
    Open,
    /// Open the runner on a specific collection (the tree row's menu).
    OpenCollection(String),
    /// Close the dialog, or stop the running collection first.
    Closed,
    CollectionChanged(String),
    RequestToggled(String),
    /// `None` selects "No environment".
    EnvironmentChanged(Option<String>),
    IterationsChanged(String),
    PickDataFile,
    /// `None` when the file picker was cancelled.
    DataFilePicked(Option<Result<(std::path::PathBuf, Vec<rustman_core::runner::DataRow>), String>>),
    DataFileCleared,
    TagsChanged(String),
    ExcludeTagsChanged(String),
    ParallelToggled,
    ConcurrencyChanged(String),
    Run,
    Pause,
    Resume,
    Stop,
    Progress {
        generation: u64,
        outcome: Box<rustman_core::runner::RequestOutcome>,
    },
    Finished {
        generation: u64,
        outcome: Result<crate::state::runner::RunnerFinished, String>,
    },
    OutcomeSelected(usize),
    SaveReport(crate::state::runner::ReportFormat),
    ReportSaved(Result<String, String>),
}

// ── App-level ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum LayoutMsg {
    ZoomIn,
    ZoomOut,
    ZoomReset,
    /// Drag on the sidebar/main-area splitter (issue #53): new sidebar width.
    SidebarWidthChanged(f32),
    /// Drag on the request/response splitter: the request pane's new width
    /// (side by side) or height (stacked), in px.
    RequestPaneResized(f32),
}

/// The custom title row and window frame.
#[derive(Debug, Clone, Copy)]
pub enum WindowMsg {
    /// A press on empty title-row space: move the window.
    Drag,
    /// A press on the resize border.
    DragResize(iced::window::Direction),
    ToggleMaximize,
    Minimize,
    /// The close button: goes through the same path as a close request.
    Close,
    Resized(iced::Size),
    MaximizedChanged { maximized: bool, size: iced::Size },
    /// Settings → General → "Use system title bar".
    SystemTitleBarToggled,
}

#[derive(Debug, Clone)]
pub enum AppMsg {
    HttpResponse {
        generation: u64,
        result: Box<HttpResult>,
    },
    /// Headers of a `text/event-stream` response arrived; events follow over
    /// `Message::Sse`.
    SseOpened {
        generation: u64,
        tab_id: String,
        response: Box<crate::domain::response::HttpResponse>,
    },
    /// Open a URL or a folder in the system's default app.
    OpenUrl(String),
    /// Opening failed: the status line says why.
    OpenFailed(String),

    ViewerReady {
        generation: u64,
        tab_id: String,
        content_text: String,
        is_json: bool,
    },

    Formatted {
        generation: u64,
        tab_id: String,
        target: FormatTarget,
        text: String,
    },

    /// A GraphQL introspection request finished: the parsed schema or an
    /// error worded for the user. Transient state; never persisted.
    GraphQlIntrospected {
        generation: u64,
        tab_id: String,
        result: Result<rustman_core::graphql::GraphQlSchema, String>,
    },

    SpreadsheetPreviewReady {
        generation: u64,
        tab_id: String,
        result: Result<crate::services::spreadsheet::ParsedSheet, String>,
    },

    /// An image response body finished decoding on a blocking worker.
    ImagePreviewReady {
        generation: u64,
        tab_id: String,
        result: Result<crate::services::image::DecodedImage, String>,
    },

    FocusNextField,
    FocusPreviousField,
    /// Open `MenuId`, or close it if it is the open one.
    MenuToggled(MenuId),
    /// Close whichever menu is open.
    MenuDismissed,
    /// The tab strip scrolled: offset, visible width and content width.
    TabStripScrolled { offset: f32, viewport: f32, content: f32 },
    /// Window is closing — persist session before the process exits.
    WindowCloseRequested(iced::window::Id),
    AutoSaveSession,
    SpinnerTick,
    /// A status-bar toast timed out. Carries the text it was shown for, so a
    /// newer message that replaced it in the meantime is left alone.
    DismissStatus(String),
    /// Ctrl+L: move keyboard focus to the URL bar.
    FocusUrlBar,
    /// Ctrl+Tab / Ctrl+Shift+Tab (and Ctrl+PageDown/PageUp): step to the
    /// next (+1) or previous (-1) open tab, wrapping around.
    CycleTab(i8),
    /// A queued storage write failed once it reached the database.
    StoreFailed(String),
    /// Saving tab `tab_id` as a request failed once it reached the database.
    RequestSaveFailed { tab_id: String, error: String },
    /// Reveal (or mask again) the secret variable with this id.
    VariableRevealToggled(String),
    /// A manual "Get Access Token" request finished.
    OAuth2TokenFetched {
        target: OAuth2TokenTarget,
        result: Result<rustman_core::domain::model::OAuth2Token, String>,
    },
    Noop,
}

/// Which buffer a background [`AppMsg::Formatted`] result should be written to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatTarget {
    RequestBody,
}

// ── Settings ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum SettingsMsg {
    /// Open Settings on this page, or switch to it.
    PageSelected(crate::ui::settings::Page),
    Closed,
    ThemeChanged(usize),
    FontPresetChanged(crate::ui::theme::FontPreset),
    LayoutDirectionToggled,
    ZoomSelected(f64),
    DefaultTimeoutChanged(String),
    GitNameChanged(String),
    GitEmailChanged(String),
    GlobalPreRequestScriptEdited(iced::widget::text_editor::Action),
    GlobalTestScriptEdited(iced::widget::text_editor::Action),
    /// Toggle one of the TLS/connection workarounds (issue #40).
    TlsOptionToggled(TlsOption),
    /// Global proxy (Settings → Network & TLS).
    ProxyModeChanged(crate::domain::proxy::GlobalProxyMode),
    ProxyProtocolChanged(String),
    ProxyHostnameChanged(String),
    ProxyPortChanged(String),
    ProxyAuthToggled,
    ProxyUsernameChanged(String),
    ProxyPasswordChanged(String),
    ProxyBypassChanged(String),
    /// Three taps on the About footer reveal the creator card.
    CreatorTapped,
    #[cfg(feature = "self-update")]
    AutoCheckUpdatesToggled,
}

/// The individual TLS/connection settings, for `SettingsMsg::TlsOptionToggled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsOption {
    AcceptInvalidCerts,
    Http1Only,
    ForceTls12,
    ForceTls13,
}

// ── Auto-update ───────────────────────────────────────────────────────────────

/// Messages for the in-app updater. The enum (and its `Message::Update`
/// carrier) only exists in builds with the `self-update` feature; in a
/// package-manager build the whole update flow is compiled out.
#[cfg(feature = "self-update")]
#[derive(Debug, Clone)]
pub enum UpdateMsg {
    /// Start a background check against GitHub releases.
    Check,
    /// Result of a check: `Some` when a newer version exists.
    Checked(Result<Option<crate::services::update::UpdateInfo>, String>),
    /// Download + replace the binary.
    Install,
    /// Result of an install: the new version on success.
    Installed(Result<String, String>),
    /// Hide the update banner.
    Dismiss,
    /// Relaunch into the updated binary.
    Restart,
}
