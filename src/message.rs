use crate::services::http::HttpResult;
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum Message {
    Workbench(crate::state::workbench::Action),
    SystemThemeChanged(iced::theme::Mode),
    Sidebar(SidebarMsg),
    Request(RequestMsg),
    Response(ResponseMsg),
    WebSocket(WsMsg),
    Palette(PaletteMsg),
    SaveDialog(SaveDialogMsg),
    Git(GitMsg),
    Import(ImportMsg),
    App(AppMsg),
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
    #[cfg(test)]
    RenameEdited(String),
    RenameEditorAction(iced::widget::text_editor::Action),
    RenameUndo,
    RenameRedo,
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
    ItemDragStray {
        pressed: bool,
    },
    /// Escape or window focus loss mid-gesture: abandon it, no click.
    ItemDragCancel,
    /// Toggle the action menu of the tree row with this id.
    ContextMenuOpened(String),
    ContextMenuClosed,
    /// The collections tree scrolled to this vertical offset.
    TreeScrolled(f32),
    TreeSearchChanged(String),
    TreeExpandAll(bool),
    LocateRequest,
    HistoryFilter(String),
    HistoryFailures(bool),
    EnvironmentFilter(String),
    DuplicateEnvironment(String),
    /// Open the history entry with this id in a tab.
    HistoryEntryOpened(String),
    HistoryCopyUrl(String),
    /// The entry `HistoryEntryOpened` asked for; `None` when it was deleted meanwhile.
    HistoryRequestLoaded(Result<Option<Box<crate::domain::history::HistoryEntry>>, String>),
    ClearHistory,
    FolderDialog(FolderDialogMsg),
    Postman(crate::state::postman::PostmanMsg),
    EnvironmentSelected(String),
    EnvironmentCreated,
    EnvironmentDeleted(String),
    EnvironmentToggleEdit(String),
    EnvironmentVarAdded(String),
    /// Environment id, row id, then the new text.
    EnvironmentVarKeyChanged(String, String, String),
    /// Environment id, row id, then an edit action from the multiline value editor.
    EnvironmentVarValueAction(String, String, iced::widget::text_editor::Action),
    /// Environment id, row id, then `true` for redo and `false` for undo.
    EnvironmentVarValueHistory(String, String, bool),
    EnvironmentVarRemoved(String, String),
    Runner(RunnerMsg),
    ToggleCollapsed,
}

type RunnerData = (String, Vec<std::collections::HashMap<String, String>>);

#[derive(Debug, Clone)]
pub enum RunnerMsg {
    ResultPage { history: bool, page: usize },
    CollectionSelected(String),
    FolderSelected(String),
    ClearRequest,
    EnvironmentSelected(String),
    IterationsChanged(String),
    DelayChanged(String),
    ConcurrencyChanged(String),
    StopOnErrorToggled(bool),
    ChooseDataFile,
    DataFileLoaded(Result<Option<RunnerData>, String>),
    ClearDataFile,
    Start,
    Started(Result<String, String>),
    Pause,
    Resume,
    Cancel,
    Ticked(Result<rustman_service::RunState, String>),
    LoadHistory,
    HistoryLoaded(Result<Vec<rustman_service::RunHistorySummary>, String>),
    HistoryOpened(String),
    HistoryDetailLoaded(String, Result<rustman_service::RunState, String>),
    ClearHistory,
    HistoryCleared(Result<(), String>),
    ResponseOpened(String),
    ResponseLoaded(Box<Result<rustman_core::domain::history::HistoryEntry, String>>),
    RerunFailed(String),
    RerunFinished(Result<String, String>),
    ExportReport(rustman_service::report::ReportFormat),
    ReportExported(Result<Option<std::path::PathBuf>, String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarPanel {
    Collections,
    History,
    Environments,
    Git,
    Runner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabCommand {
    Others,
    All,
    Left,
    Right,
    ForceOthers,
    ForceAll,
    SaveAll,
}

// ── Request ───────────────────────────────────────────────────────────────────

impl Message {
    /// This request field edit as a paste: an undo step of its own.
    pub fn pasted(self) -> Self {
        match self {
            Self::Request(edit) => Self::Request(RequestMsg::Pasted(Box::new(edit))),
            other => other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwsSigV4Field {
    AccessKey,
    SecretKey,
    SessionToken,
    Region,
    Service,
}

#[derive(Debug, Clone)]
pub enum RequestMsg {
    UrlChanged(String),
    /// The URL field took or gave up the focus: it grows into a wrapped
    /// textarea while it is being edited.
    UrlFocusChanged(bool),
    /// Actions from the URL bar editor. The bar performs nothing itself —
    /// the handler decides per action (see `handle`), which is what lets
    /// huge pastes route to import without ever entering the widget.
    UrlEdited(iced::widget::text_editor::Action),
    TimeoutEdited(String),
    FollowRedirectsToggled(bool),
    MethodChanged(crate::domain::request::HttpMethod),
    CustomMethodOpened,
    CustomMethodEdited(String),
    CustomMethodDismissed,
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
    /// Expand a header value from its overflow marker.
    HeaderValueEditStarted(String),
    /// Actions from that textarea. The handler performs nothing itself — it
    /// decides per action (Enter never lands, pastes lose their line breaks)
    /// and writes the result back into the row.
    HeaderValueEdited(String, iced::widget::text_editor::Action),
    /// The textarea gave up the focus: collapse the cell again.
    HeaderValueEditEnded(String),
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
    /// Expand a parameter value from its overflow marker.
    ParamValueEditStarted(String),
    /// Actions from that textarea, written back into the row and the URL.
    ParamValueEdited(String, iced::widget::text_editor::Action),
    /// The textarea gave up the focus: collapse the cell again.
    ParamValueEditEnded(String),
    // Body
    BodyTypeChanged(crate::domain::request::BodyType),
    BodyEdited(iced_code_editor::Message),
    GraphQLVariablesEdited(iced_code_editor::Message),
    GraphQLSchemaRefresh,
    GraphQLCandidateSelected(String),
    GraphQLDiagnosticSelected(usize, usize),
    FormFieldAdded,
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
    OAuthProfileChanged(String),
    AwsSigV4Changed(AwsSigV4Field, crate::domain::request::AwsSigV4),
    BearerTokenChanged(String),
    BasicUserChanged(String),
    BasicPassChanged(String),
    DigestUserChanged(String),
    DigestPassChanged(String),
    NtlmUserChanged(String),
    NtlmPassChanged(String),
    NtlmDomainChanged(String),
    OAuth1ConsumerKeyChanged(String),
    OAuth1ConsumerSecretChanged(String),
    OAuth1TokenChanged(String),
    OAuth1TokenSecretChanged(String),
    ApiKeyNameChanged(String),
    ApiKeyValueChanged(String),
    ApiKeyLocationChanged(String),
    CookieStringChanged(String),
    ToggleBasicPassVisibility,
    ToggleDigestPassVisibility,
    ToggleNtlmPassVisibility,
    // JWT auth
    JwtSecretChanged(String),
    JwtSubjectChanged(String),
    JwtAlgoChanged(String),
    // Form file upload
    FormFieldTypeToggled(String),
    FormFieldPickFile(String),
    BinaryPickFile,
    BinaryClear,
    UploadPicked {
        tab_id: String,
        selection: uuid::Uuid,
        field_id: Option<String>,
        paths: Vec<std::path::PathBuf>,
    },
    // Scripts
    PreRequestScriptEdited(iced_code_editor::Message),
    TestScriptEdited(iced_code_editor::Message),
    // WebSocket
    WsConnect,
    WsDisconnect,
    WsMessageChanged(String),
    WsDraftKindChanged(String),
    WsFilterChanged(String),
    WsSend,
    WsPing,
    WsExport,
    WsAutoReconnectToggled(bool),
    WsExportFinished(Result<Option<std::path::PathBuf>, String>),
    // Request title, edited in the meta row under the tab strip
    /// The title became a text field.
    TitleEditStarted,
    /// Actions from that field; the handler decides per action, like the
    /// URL field's.
    TitleEdited(iced::widget::text_editor::Action),
    TitleUndo,
    TitleRedo,
    /// Commit the title: Enter, or a click outside the field.
    TitleEditFinished,
    /// Abandon the edit and restore the original title.
    TitleEditCancelled,
    // Tabs
    NewTab,
    /// By tab id: an index would point at another tab once an earlier
    /// close lands.
    CloseTab(String),
    TabBatch(String, TabCommand),
    CloseCurrentTab,
    ConfirmCloseTab,
    /// Answer the close dialog by saving first, then closing.
    SaveAndCloseTab,
    CancelCloseTab,
    SwitchTab(usize),
    TabPressed(usize),
    /// Commit a completed drag once, after checking the source still exists.
    TabDropped {
        id: String,
        to: usize,
    },
    // Actions
    Send,
    SendAndSave,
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
        parsed: Box<crate::services::curl::ParsedCurl>,
        cmd_len: usize,
    },
    /// A background command parse died before producing a result.
    ImportCommandFailed(String),
    /// Import dialog (clipboard/file path that never puts megabytes through
    /// a text widget — see `URL_GUARD_LEN`).
    OpenImportDialog,
    CloseImportDialog,
    ImportFromClipboard,
    /// A new tab opened by the "+" button's right click: the clipboard is
    /// read into it, a curl or HTTPie command is parsed there, and a bare
    /// URL just becomes its address.
    NewTabFromClipboard,
    /// The clipboard's text, for the tab that was active when the import
    /// was asked for.
    ImportClipboardText {
        tab_id: String,
        text: Option<String>,
    },
    /// The clipboard's text for the new tab the "+" button made.
    NewTabClipboardText {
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
    /// The tab strip's context menu, for the tab it names: reopening it on
    /// the same tab closes it.
    TabMenuOpened(String),
    TabMenuClosed,
    /// Opens an unsaved copy of that tab beside it.
    DuplicateTab(String),
    /// That tab's request as a cURL command, straight to the clipboard.
    CopyTabCurl(String),
    CopySavedCurl(String, String),
    /// The cURL dialog's "keep {{variables}}" toggle.
    CurlKeepVariablesToggled,
    CloseCurlModal,
    CopyCurlToClipboard,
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
    Path,
    Headers,
    Body,
    Auth,
    Scripts,
    Network,
    Settings,
    WebSocket,
}

// ── Response ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum ResponseMsg {
    SseView(crate::state::sse::View),
    /// Copy the current SSE view's content (headers, parsed events or raw).
    CopySse,
    Inspect(crate::state::response_view::inspect::Action),
    TabSelected(ResponseTab),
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
    /// Selection, navigation or copy on a read-only response page (edits are
    /// dropped by the state).
    PageEdited(ResponsePage, iced::widget::text_editor::Action),
    /// Copy the active response tab's text rather than only the body.
    CopyPage,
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
    SearchSettled {
        tab_id: String,
        edit: u64,
    },
    SearchToggleCase,
    /// Enter / F3 and Shift+Enter / Shift+F3: step matches, wrapping.
    SearchNext,
    SearchPrev,
    /// Show or hide the raw error on the failure card.
    FailureDetailsToggled,
    Cookies(crate::state::cookies::CookieMsg),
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
    ResponseDisplay,
    Environment,
    OpenTabs,
    /// The collections sidebar's "New" menu.
    SidebarNew,
    /// Value suggestions for the header in this row.
    HeaderSuggestions(usize),
    /// Settings → Appearance → Interface zoom.
    SettingsZoom,
    /// Settings → Appearance → Interface font.
    SettingsFontFamily,
    /// Settings → Appearance → Font size.
    SettingsFontSize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum ResponseTab {
    #[default]
    Body,
    Headers,
    Performance,
    Cookies,
    Tests,
    Request,
    Console,
}

/// The read-only, selectable response pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsePage {
    Request,
    Headers,
    Tests,
    Performance,
    Failure,
    Html,
    Spreadsheet,
}

// ── WebSocket ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
/// Events from a tab's WebSocket stream. Each carries the tab it belongs to:
/// a background tab's socket must never write into whichever tab is in front.
pub enum WsMsg {
    Handshake {
        tab_id: String,
        generation: u64,
        sender: mpsc::Sender<crate::services::websocket::WsCommand>,
    },
    TextFrame {
        tab_id: String,
        generation: u64,
        text: String,
        truncated: bool,
    },
    BinaryFrame {
        tab_id: String,
        generation: u64,
        len: usize,
        head: Vec<u8>,
    },
    PingFrame {
        tab_id: String,
        generation: u64,
        payload: Vec<u8>,
    },
    PongFrame {
        tab_id: String,
        generation: u64,
        payload: Vec<u8>,
    },
    Closed {
        tab_id: String,
        generation: u64,
        code: Option<u16>,
        reason: String,
    },
    Error {
        tab_id: String,
        generation: u64,
        error: String,
    },
    ReconnectDue {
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
    ConfirmRemoveRepo {
        id: String,
        keep_collections: bool,
    },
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
    Ready {
        branch: String,
        changes: usize,
    },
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
pub enum MigrationDialog {
    Preview(
        Box<(
            crate::services::import::ImportOutcome,
            rustman_service::ImportPreview,
        )>,
    ),
    History(Vec<rustman_store::ImportBatch>),
    Confirm(rustman_store::ImportBatch),
}

#[derive(Debug, Clone)]
pub enum ImportMsg {
    Review(u64, Result<Option<MigrationDialog>, String>),
    CloseReview,
    CommitImport(bool),
    BatchHistory,
    ConfirmUndo(String),
    UndoBatch,
    BatchFinished(Result<Option<rustman_service::ImportSummary>, String>),
    /// Pick a collection file (ApiPost, Postman, Bruno, OpenAPI, HTTPie or Rustman) to import.
    ImportCollectionFile,
    /// Pick a Bruno project folder to import.
    ImportCollectionFolder,
    OpenExportDialog(String),
    CloseExportDialog,
    /// The Export dialog's "Include secrets" switch.
    ExportIncludeSecretsToggled,
    ExportCollection(String),
    ExportCollectionJson(String),
    ExportAllCollections,
    CollectionsImported(crate::services::import::ImportOutcome),
    ClosePostmanReport,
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
    RequestWidthChanged(f32),
    RequestHeightChanged(f32),
    KeyPercentChanged(u16),
}

/// The custom title row and window frame.
#[derive(Debug, Clone, Copy)]
pub enum WindowMsg {
    /// A press on empty title-row space: move the window.
    Drag,
    /// A press on the resize border.
    DragResize(iced::window::Direction),
    ToggleMaximize,
    #[allow(dead_code)]
    Minimize,
    /// The close button: goes through the same path as a close request.
    #[allow(dead_code)]
    Close,
    Resized(iced::Size),
    MaximizedChanged {
        maximized: bool,
        size: iced::Size,
    },
    /// Settings → General → "Use system title bar".
    SystemTitleBarToggled,
}

#[derive(Debug, Clone)]
pub enum AppMsg {
    SseUpdate {
        tab_id: String,
        generation: u64,
        update: rustman_http::SseUpdate,
    },
    UploadProgress {
        tab_id: String,
        generation: u64,
        progress: rustman_http::UploadProgress,
    },
    DownloadProgress {
        tab_id: String,
        generation: u64,
        received: u64,
        total: Option<u64>,
    },
    DownloadSaved {
        tab_id: String,
        generation: u64,
        path: std::path::PathBuf,
    },
    DownloadDestination {
        tab_id: String,
        generation: u64,
        path: Option<std::path::PathBuf>,
    },
    HttpResponse {
        generation: u64,
        result: Box<HttpResult>,
    },
    GraphQLSchemaLoaded {
        tab_id: String,
        generation: u64,
        identity: Box<crate::state::tabs::GraphqlSchemaIdentity>,
        result: Result<rustman_core::graphql::Schema, String>,
    },
    CookiePersistenceFinished(Result<(), String>),
    /// Open a URL or a folder in the system's default app.
    OpenUrl(String),
    /// Opening failed: the status line says why.
    OpenFailed(String),

    ViewerReady {
        generation: u64,
        tab_id: String,
        content_text: String,
        preview: crate::state::response_view::inspect::JsonPreview,
        syntax: &'static str,
    },

    Formatted {
        generation: u64,
        tab_id: String,
        target: FormatTarget,
        text: String,
    },

    SpreadsheetPreviewReady {
        generation: u64,
        tab_id: String,
        result: Result<crate::services::spreadsheet::ParsedSheet, String>,
    },

    FocusNextField,
    FocusPreviousField,
    /// Open `MenuId`, or close it if it is the open one.
    MenuToggled(MenuId),
    /// Close whichever menu is open.
    MenuDismissed,
    /// The tab strip scrolled: offset, visible width and content width.
    TabStripScrolled {
        offset: f32,
        viewport: f32,
        content: f32,
    },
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
    /// MCP changed the workspace behind the GUI.
    ExternalWorkspaceChanged,
    /// Scripts or another entry point changed workspace Globals.
    GlobalsChanged(rustman_core::variables::Variables),
    McpHttpPoll,
    /// The workspace re-read after an MCP change.
    WorkspaceReloaded(Result<rustman_core::store::Workspace, String>),
    /// Saving tab `tab_id` as a request failed once it reached the database.
    RequestSaveFailed {
        tab_id: String,
        error: String,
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
    ThemeModeChanged(iced::theme::Mode),
    DensityChanged(crate::ui::theme::Density),
    LanguageChanged(crate::ui::i18n::Language),
    LayoutDirectionToggled,
    ZoomSelected(f64),
    FontFamilyChanged(crate::ui::theme::UiFont),
    FontSizeChanged(f32),
    DefaultTimeoutChanged(String),
    PreviewLimitChanged(u8),
    GitNameChanged(String),
    GitEmailChanged(String),
    GlobalPreRequestScriptEdited(iced::widget::text_editor::Action),
    GlobalTestScriptEdited(iced::widget::text_editor::Action),
    GlobalVariablesEdited(iced::widget::text_editor::Action),
    /// Toggle one of the TLS/connection workarounds (issue #40).
    TlsOptionToggled(TlsOption),
    ClientCertificateInput(ClientCertificateField, LocalSettingInput),
    ClientCertificateEdit(usize),
    ClientCertificateSave,
    ClientCertificateRemove(usize),
    ClientCertificateCancel,
    OAuth(crate::state::oauth::OAuthMsg),
    /// Offer the local MCP endpoint to AI clients.
    McpEnabledToggled(bool),
    /// One of "read_only", "read_write", "full_access".
    McpPermissionChanged(String),
    McpHttpToggled(bool),
    McpHttpPortChanged(String),
    McpHttpPortApplied,
    McpAllowPrivateToggled(bool),
    McpAllowPublicToggled(bool),
    McpDeniedHostsChanged(String),
    McpCopyConfig,
    /// Three taps on the About footer reveal the creator card.
    CreatorTapped,
    #[cfg(feature = "self-update")]
    AutoCheckUpdatesToggled,
}

#[derive(Debug, Clone, Copy)]
pub enum ClientCertificateField {
    Origin,
    Certificate,
    PrivateKey,
    RootCa,
}

/// File paths in settings messages stay out of debug output.
#[derive(Clone)]
pub struct LocalSettingInput(pub String);

impl std::fmt::Debug for LocalSettingInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[local setting]")
    }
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
    /// How far the download has got; `Installing` draws it.
    Progress(crate::services::update::Progress),
    /// Result of an install: the new version on success.
    Installed(Result<String, String>),
    /// Relaunch into the updated binary.
    Restart,
}
