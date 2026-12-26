use crate::config::Profile;
use crate::events::AppEvent;
use crate::history::{self, SessionSummary};
use crate::keys::encode_key_with_mode;
use crate::mouse::{WheelRoute, encode_mouse, route_wheel};
use crate::persistence;
use crate::search::SearchState;
use crate::selection::{self, Pos, Selection};
use crate::session::Session;
use crate::status::Status;
use crate::ui;
/// A session runs in agent-mux's own pane, where an approval prompt stops
/// the work and waits for a keypress nobody is watching for. Launches
/// bypass the prompts unless the profile or `profiles.toml` says not to.
pub const DEFAULT_BYPASS_APPROVALS: bool = true;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::time::Instant;
use tokio::sync::mpsc::Sender;

pub mod about;
pub mod agent_editor;
pub mod agents_list;
pub mod commands;
mod config_view;
pub mod dir_picker;
pub mod factory;
pub mod flow_builder;
pub mod harness_recap;
pub mod inbox;
pub mod loop_builder;
pub mod new_agent;
pub mod project;
pub mod run_report;
pub mod run_screen;
pub mod runs_view;
pub mod session_screen;
pub mod shortcut_probe;
pub use config_view::*;
pub mod langfuse_view;
pub mod library;
pub mod loops;
pub mod loops_view;
pub mod markdown_view;
pub mod memory_view;
mod skills_view;
pub mod swarm_board;
pub mod swarm_engine;
pub mod text_area;
pub mod workflows;
pub mod workflows_view;
pub mod workspaces_view;
pub use skills_view::*;

#[derive(Debug)]
pub enum Mode {
    /// The main screen: the list and the pane. `App::focus` says which
    /// one the keys go to; there is no attached mode.
    Main,
    NewSession(DialogState),
    SessionHistory(HistoryState),
    TraceBrowser(Box<TraceBrowserState>),
    ConfirmKill,
    /// "Close all sessions" (F1): kill every session and clear the list.
    ConfirmCloseAll,
    /// "Restart agent-mux" (F1) with live sessions: they stop now and
    /// are restored by the new process.
    ConfirmRestart,
    ConfirmQuit,
    Help,
    SkillsView(Box<SkillsViewState>),
    SkillLauncher(SkillLauncherState),
    /// `x` on a loop: remove the registry entry (files stay).
    ConfirmRemoveLoop,
    /// The About overlay (`v`): version, build stamp, paths, this session.
    About(Box<about::AboutState>),
    /// The Configuration view (`C`): every prompt, skill, loop and agent.
    ConfigView(Box<ConfigViewState>),
    /// The run / compose dialog of the Workflows section.
    WorkflowDialog(Box<workflows_view::WorkflowDialogState>),
    /// The inbox (`I`): what waits on a human, across loops and workflows.
    Inbox(Box<inbox::InboxState>),
    /// The agent editor: a scheduled agent, a flow or a persona, in the
    /// tabs Who · What · When · Limits · Review.
    AgentEditor(Box<agent_editor::AgentEditorState>),
    /// The runs view (`E` / `W`): every run of every agent.
    RunsView(Box<runs_view::RunsViewState>),
    /// The Run screen: one flow run as a tree of its steps and sessions,
    /// in the Swarm screen's layout.
    Run(Box<run_screen::RunScreen>),
    /// The session run screen: one interactive session (a skill's, a
    /// persona's) as a card, its terminal, its trace and its changes.
    SessionRun(Box<session_screen::SessionScreen>),
    /// `n` in the Agents list: how to start a new agent.
    NewAgent(Box<new_agent::NewAgentState>),
    /// The Markdown viewer and editor: a `.md` link clicked in the pane.
    Markdown(Box<markdown_view::MarkdownView>),
    /// The Memory screen: ai-memory's setup and its install flow.
    Memory(Box<memory_view::MemoryView>),
    /// The Workspaces Explorer screen: folders, sub-folders, stacks and agents.
    Workspaces(Box<workspaces_view::WorkspacesView>),
    /// The Factory screen: one repository's work items and its brain.
    Factory(Box<factory::FactoryView>),
    /// The Project screens: a spec-wave repository's work items, read from GitHub.
    Project(Box<project::ProjectView>),
    /// The Library screen: every flow, skill and persona in a left
    /// tree, launched through one harness picker.
    Library(Box<library::LibraryState>),
    /// The Swarm screen: one workspace's swarm as its plan's task board.
    Swarm(Box<swarm_board::SwarmBoard>),
    /// The Langfuse screen: remote traces, observation trees, and web links.
    Langfuse(Box<langfuse_view::LangfuseView>),
}

/// An external editor the main loop must run for the App: it leaves the
/// alternate screen, runs `command` with `path` appended, comes back and
/// calls `App::editor_finished`. Recorded rather than run here so the App
/// stays testable without a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorRequest {
    pub path: std::path::PathBuf,
    /// The catalog id being edited, for the reload afterwards.
    pub asset_id: String,
    pub command: Vec<String>,
}

/// Where the native Markdown viewer should read from: a file on disk,
/// or staged text written to a temporary `.md` file first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewerTarget {
    File(std::path::PathBuf),
    Text { stem: String, text: String },
}

#[derive(Debug, Clone)]
struct SkillWorkbenchBookmark {
    id: String,
    harness: crate::harness::Harness,
    tab: SkillsTab,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SidebarSection {
    #[default]
    Active,
    Agents,
    Loops,
    Workflows,
    History,
}

/// The link under a grid position of a session's pane: a URL, or the path
/// of a Markdown file that exists, written as plain text.
fn pane_link(s: &mut Session, len: usize, pos: Pos) -> Option<String> {
    crate::links::link_at(&mut s.parser, len, pos).or_else(|| {
        let path = crate::links::markdown_path_at(&mut s.parser, len, pos)?;
        markdown_view::markdown_target(&path, Some(&s.dir)).map(|_| path)
    })
}

/// The first eight characters of a run id: enough to tell two runs apart
/// in a thirty-column sidebar.
fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// The parent a launch belongs under in the Active sidebar's tree: the
/// loop that scheduled the run, or the workflow run that spawned the step.
/// A loop groups by its registry id, so its successive runs stack under
/// one header; a workflow groups by run, so two runs of one document stay
/// apart.
fn session_group(
    loop_launch: Option<&crate::loops::LoopLaunch>,
    workflow_launch: Option<&crate::workflows::WorkflowLaunch>,
) -> Option<crate::tree::GroupRef> {
    use crate::tree::{GroupKind, GroupRef};
    if let Some(l) = loop_launch {
        return Some(GroupRef {
            kind: GroupKind::Loop,
            id: l.loop_id.clone(),
            title: l.loop_id.clone(),
            detail: l.pattern.clone(),
            label: format!("{} {}", short_id(&l.run_id), l.level.as_str()),
        });
    }
    let w = workflow_launch?;
    Some(GroupRef {
        kind: GroupKind::Workflow,
        id: w.run_id.clone(),
        title: w.workflow.clone(),
        detail: format!("#{}", short_id(&w.run_id)),
        label: w.step.clone(),
    })
}

#[derive(Debug)]
pub enum Action {
    None,
    Quit,
    EnterConfirmQuit,
    MoveUp,
    MoveDown,
    /// Jump straight to session N (the `1`-`9` keys).
    SelectSession(usize),
    /// Focus the pane: keys go to the selected session from here on.
    FocusPane,
    OpenNewSession,
    OpenSessionHistory,
    OpenTraceBrowser,
    /// `T`: the trace strip off → line → rows → the browser.
    CycleTraceStrip,
    OpenHelp,
    OpenSkillsView,
    /// `o` in the Agents list, or F1 → Open library.
    OpenLibrary,
    /// Library mode: App routes the key to the Library state it owns.
    LibraryKey,
    OpenSkillLauncher,
    KillSelected,
    EnterConfirmKill,
    EnterConfirmCloseAll,
    CloseAllSessions,
    Restart,
    RemoveSelected,
    RemoveExited,
    RespawnSelected,
    ToggleTracing,
    ToggleSidebar,
    /// `<` / `>` in the Agents list: the sidebar narrower or wider.
    ResizeSidebar(i16),
    /// History taller or shorter by this many rows.
    ResizeHistory(i16),
    ToggleSidebarSection,
    /// Space in the Active section: fold or unfold the loop or workflow
    /// the selected session belongs to.
    ToggleSessionGroup,
    ToggleAgentFold,
    FoldAgent,
    UnfoldAgent,
    RestartHistorySession,
    ToggleHistoryAllProjects,
    BackToMain,
    ForwardBytes(Vec<u8>),
    /// NewSession mode: App routes the key to the DialogState it owns.
    DialogKey,
    /// SessionHistory mode: App routes the key to the HistoryState it owns.
    HistoryKey,
    /// TraceBrowser mode: App routes the key to the TraceBrowserState it owns.
    BrowserKey,
    /// SkillsView mode: App routes the key to the SkillsViewState it owns.
    SkillsKey,
    /// SkillLauncher mode: App routes the key to the SkillLauncherState it owns.
    SkillLauncherKey,
    /// Loops section and view.
    LoopRunNow,
    LoopTogglePause,
    OpenNewLoop,
    EditLoop,
    EnterConfirmRemoveLoop,
    ToggleKillSwitch,
    OpenAbout,
    /// About mode: App routes the key to the AboutState it owns.
    AboutKey,
    MarkdownKey,
    MemoryKey,
    WorkspacesKey,
    /// Factory mode: App routes the key to the view it owns.
    FactoryKey,
    /// Project mode: App routes the key to the view it owns.
    ProjectKey,
    SwarmKey,
    LangfuseKey,
    /// LoopsView mode: App routes the key to the LoopsViewState it owns.
    /// `C`: the Configuration view.
    OpenConfigView,
    /// ConfigView mode: App routes the key to the ConfigViewState it owns.
    ConfigKey,
    /// Workflows section: Enter (run dialog or the view), c (compose), e, x.
    OpenWorkflowRun,
    OpenWorkflowPlan,
    OpenFlowBuilder,
    OpenFlowBuilderSelected,
    OpenNewAgent,
    NewAgentKey,
    NewSessionFromHarness,
    EditPersona,
    RunAgent,
    ForkSession,
    DeleteWorkflowRow,
    AgentEditorKey,
    OpenLoopBuilder,
    OpenLoopBuilderNew,
    EditWorkflow,
    CancelWorkflow,
    /// `W`: the Workflows view.
    OpenRunsView,
    /// Enter on a swarm's group in the Agents sidebar: the Swarm screen on it.
    OpenSwarmGroup,
    /// `d` on a swarm group in the Agents sidebar: confirm deleting it.
    ConfirmDeleteSwarm,
    RunsKey,
    RunScreenKey,
    SessionScreenKey,
    OpenSessionScreen,
    OpenInbox,
    InboxKey,
    WorkflowDialogKey,
}

/// Severity of a status-bar notice. The old single `error: Option<String>`
/// channel painted "tracing started" the same red as a PTY write failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}

/// One transient status-bar message; cleared on the next keypress.
#[derive(Debug, Clone)]
pub struct Notice {
    pub level: NoticeLevel,
    pub text: String,
}

impl Notice {
    pub fn info(text: impl Into<String>) -> Self {
        Notice {
            level: NoticeLevel::Info,
            text: text.into(),
        }
    }
    pub fn warn(text: impl Into<String>) -> Self {
        Notice {
            level: NoticeLevel::Warn,
            text: text.into(),
        }
    }
    pub fn error(text: impl Into<String>) -> Self {
        Notice {
            level: NoticeLevel::Error,
            text: text.into(),
        }
    }
}

/// Codex normally owns an alternate screen, which leaves a containing
/// terminal multiplexer with no transcript history to scroll. Inside
/// agent-mux the containing terminal is our vt100 buffer, so interactive
/// Codex sessions must use inline mode. `codex exec` is non-interactive and
/// does not accept or need this TUI flag.
/// `claude agents --json`, asked at most once per Claude command for a
/// whole restore: which saved conversations are running in Claude Code's
/// background and must be attached to rather than resumed.
#[derive(Default)]
struct ClaudeBackgroundCache {
    by_command: std::collections::HashMap<String, Vec<crate::harness::ClaudeBackground>>,
}

impl ClaudeBackgroundCache {
    fn find(
        &mut self,
        profile: &Profile,
        conversation: &str,
    ) -> Option<crate::harness::ClaudeBackground> {
        if crate::harness::Harness::detect(&profile.command)
            != Some(crate::harness::Harness::Claude)
        {
            return None;
        }
        self.by_command
            .entry(profile.command.clone())
            .or_insert_with(|| crate::harness::claude_background_sessions(&profile.command))
            .iter()
            .find(|b| b.session_id == conversation)
            .cloned()
    }
}

fn prepare_nested_tui(profile: &mut Profile) {
    let configured_provider = profile.tracing.as_ref().and_then(|t| t.provider.as_deref());
    let is_codex = configured_provider == Some("codex")
        || crate::harness::Harness::detect(&profile.command)
            == Some(crate::harness::Harness::Codex);
    let is_exec = profile.args.first().is_some_and(|arg| arg == "exec");
    if is_codex && !is_exec && !profile.args.iter().any(|arg| arg == "--no-alt-screen") {
        profile.args.push("--no-alt-screen".into());
    }
}

/// State for the skill harness picker dialog.
#[derive(Debug, Clone)]
pub struct SkillLauncherState {
    pub selected: usize,
    pub error: Option<String>,
    pub skill_id: String,
    pub skill_name: String,
    pub harnesses: Vec<crate::harness::Harness>,
    pub workspace: String,
    pub dir_picker: dir_picker::DirPicker,
    pub field: SkillLauncherField,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillLauncherField {
    Workspace,
    Harness,
}

impl Default for SkillLauncherState {
    fn default() -> Self {
        let workspace = std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .to_string_lossy()
            .into_owned();
        Self {
            selected: 0,
            error: None,
            skill_id: String::new(),
            skill_name: String::new(),
            harnesses: crate::skill::install::supported_harnesses(),
            dir_picker: dir_picker::DirPicker::for_path(&workspace),
            workspace,
            field: SkillLauncherField::Workspace,
        }
    }
}
impl SkillLauncherState {
    pub fn for_skill(skill: &crate::skill::SkillDefinition) -> Self {
        let workspace = std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .to_string_lossy()
            .into_owned();
        Self::for_skill_in_workspace(skill, workspace)
    }

    pub fn for_skill_in_workspace(
        skill: &crate::skill::SkillDefinition,
        workspace: String,
    ) -> Self {
        let harnesses = if skill.harnesses.is_empty() {
            crate::skill::install::supported_harnesses()
        } else {
            skill.harnesses.clone()
        };
        let default_idx = crate::skill::default_harness_index(skill);
        Self {
            selected: if default_idx < harnesses.len() {
                default_idx
            } else {
                0
            },
            error: None,
            skill_id: skill.id.clone(),
            skill_name: skill.name.clone(),
            harnesses,
            dir_picker: dir_picker::DirPicker::for_path(&workspace),
            workspace,
            field: SkillLauncherField::Workspace,
        }
    }

    pub fn with_harnesses(
        id: impl Into<String>,
        name: impl Into<String>,
        harnesses: Vec<crate::harness::Harness>,
    ) -> Self {
        let h = if harnesses.is_empty() {
            crate::skill::install::supported_harnesses()
        } else {
            harnesses
        };
        Self {
            selected: 0,
            error: None,
            skill_id: id.into(),
            skill_name: name.into(),
            harnesses: h,
            ..Self::default()
        }
    }

    pub fn selected_harness(&self) -> crate::harness::Harness {
        self.harnesses
            .get(self.selected)
            .copied()
            .unwrap_or(crate::harness::Harness::Claude)
    }

    pub fn move_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < self.harnesses.len() {
            self.selected += 1;
        }
    }
}

/// What `prepare_agent_launch` adds to a spawn.
#[derive(Debug, Default)]
struct AgentLaunchPrep {
    args: Vec<String>,
    env: Vec<(String, String)>,
    briefing_path: Option<std::path::PathBuf>,
}

/// What kind of Agents-list row the cursor is on, for the keys that act
/// on a row with no older section of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowTag {
    #[default]
    Other,
    Header,
    Harness,
    Persona,
    /// An agent with a task it runs when you start it.
    Task,
    Session,
    /// A run no other row stands for: it has only its sessions.
    Run,
    /// A swarm's group (its coordinator and workers): Enter opens the Swarm
    /// screen on it.
    SwarmGroup,
}

pub struct DispatchCtx {
    pub agent_row: RowTag,
    pub selected_status: Option<Status>,
    pub any_working: bool,
    pub focus: Focus,
    pub app_cursor: bool,
    pub sidebar_section: SidebarSection,
    pub sidebar_hidden: bool,
}

/// The trace strip under the selected session: `T` cycles it, and from
/// `Rows` a fourth `T` opens the browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TraceStrip {
    #[default]
    Off,
    /// The header line alone: turn, elapsed, calls, tokens, cost, match.
    Line,
    /// The header and the turn's last calls.
    Rows,
}

impl TraceStrip {
    /// Rows the strip takes from the pane.
    pub fn rows(self) -> u16 {
        match self {
            TraceStrip::Off => 0,
            TraceStrip::Line => 1,
            TraceStrip::Rows => 8,
        }
    }

    pub fn next(self) -> TraceStrip {
        match self {
            TraceStrip::Off => TraceStrip::Line,
            TraceStrip::Line => TraceStrip::Rows,
            TraceStrip::Rows => TraceStrip::Off,
        }
    }
}

/// Where the keys go on the main screen: the list (the sidebar, where
/// plain keys are verbs) or the pane (the selected session, where every
/// key not in the chord layer is the harness's).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Focus {
    #[default]
    List,
    Pane,
}

/// Bytes to write for a paste: wrapped in bracketed-paste markers when the
/// child enabled bracketed paste, otherwise newlines normalized to CR so a
/// multi-line paste presses Enter instead of inserting raw LFs.
///
/// In the bracketed branch, any literal `ESC[201~` (the paste-end marker)
/// already present in the clipboard text is stripped first. Otherwise
/// clipboard content containing that sequence would terminate the bracket
/// early and the remainder would land in the child as raw keystrokes
/// instead of pasted text -- a classic paste-injection: e.g. a copied
/// snippet ending the bracket then typing `rm -rf ~` as if the user had.
fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        let sanitized = text.replace("\x1b[201~", "");
        let mut b = b"\x1b[200~".to_vec();
        b.extend_from_slice(sanitized.as_bytes());
        b.extend_from_slice(b"\x1b[201~");
        b
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod paste_tests {
    use super::paste_bytes;

    #[test]
    fn bracketed_paste_wraps_verbatim() {
        assert_eq!(
            paste_bytes("a\r\nb\nc", true),
            b"\x1b[200~a\r\nb\nc\x1b[201~".to_vec()
        );
    }

    #[test]
    fn bracketed_paste_strips_embedded_terminator() {
        // an embedded terminator must not end the bracket early; it's
        // stripped, and the wrapper still appears exactly once, at the end
        let text = "before\x1b[201~after";
        assert_eq!(
            paste_bytes(text, true),
            b"\x1b[200~beforeafter\x1b[201~".to_vec()
        );
    }

    #[test]
    fn unbracketed_paste_normalizes_newlines_to_cr() {
        assert_eq!(paste_bytes("a\r\nb\nc", false), b"a\rb\rc".to_vec());
        assert_eq!(paste_bytes("plain", false), b"plain".to_vec());
    }

    #[test]
    fn unbracketed_paste_leaves_terminator_look_alike_untouched() {
        // the unbracketed path never wraps in bracket markers at all, so an
        // embedded ESC[201~ isn't a terminator here and is passed through
        let text = "before\x1b[201~after";
        assert_eq!(paste_bytes(text, false), text.as_bytes().to_vec());
    }
}

pub fn dispatch(mode: &Mode, key: &KeyEvent, ctx: &DispatchCtx) -> Action {
    match mode {
        Mode::Main => {
            // the pane has the keyboard: everything not a chord (handled
            // before dispatch) is the harness's, Ctrl+Q included
            if ctx.focus == Focus::Pane {
                return match encode_key_with_mode(key, ctx.app_cursor) {
                    Some(bytes) => Action::ForwardBytes(bytes),
                    None => Action::None,
                };
            }
            let in_list = !ctx.sidebar_hidden && ctx.sidebar_section != SidebarSection::History;
            match key.code {
                // n makes a new agent; the chooser starts on the kind of
                // row the cursor is on (its blank path is a plain session)
                KeyCode::Char('n') if in_list => Action::OpenNewAgent,
                // n makes a new agent; the chooser starts on the kind of
                // row the cursor is on (a session, a scheduled agent, a flow)
                KeyCode::Enter
                    if in_list
                        && ctx.sidebar_section == SidebarSection::Active
                        && ctx.agent_row == RowTag::Harness =>
                {
                    Action::NewSessionFromHarness
                }
                KeyCode::Enter | KeyCode::Char('e')
                    if in_list && ctx.agent_row == RowTag::Persona =>
                {
                    Action::EditPersona
                }
                // a task agent runs on Enter; a persona runs as a session on r
                KeyCode::Enter | KeyCode::Char('r')
                    if in_list && matches!(ctx.agent_row, RowTag::Task | RowTag::Persona) =>
                {
                    Action::RunAgent
                }
                // i: the session's run screen (who runs, how far it got)
                KeyCode::Char('i') if in_list && ctx.agent_row == RowTag::Session => {
                    Action::OpenSessionScreen
                }
                // f: continue this session in a new one
                KeyCode::Char('f') if in_list && ctx.agent_row == RowTag::Session => {
                    Action::ForkSession
                }
                KeyCode::Char(' ') if in_list => Action::ToggleAgentFold,
                // ← folds (or climbs to the parent), → unfolds (or descends)
                KeyCode::Left if in_list => Action::FoldAgent,
                KeyCode::Right if in_list => Action::UnfoldAgent,
                KeyCode::Enter | KeyCode::Char('x' | 'd' | 'r' | 't' | 'h')
                    if in_list && ctx.agent_row == RowTag::Header =>
                {
                    Action::None
                }
                KeyCode::Char('e') if in_list && ctx.agent_row == RowTag::Task => {
                    Action::EditPersona
                }
                // a harness or persona row has none of a session's or a
                // skill's own keys
                KeyCode::Enter | KeyCode::Char('x' | 'd' | 'r' | 't' | 'h' | ' ')
                    if in_list && ctx.agent_row == RowTag::Run =>
                {
                    Action::None
                }
                KeyCode::Enter if in_list && ctx.agent_row == RowTag::SwarmGroup => {
                    Action::OpenSwarmGroup
                }
                KeyCode::Char('d') if in_list && ctx.agent_row == RowTag::SwarmGroup => {
                    Action::ConfirmDeleteSwarm
                }
                KeyCode::Char('x' | 'r' | 't' | 'h' | ' ')
                    if in_list && ctx.agent_row == RowTag::SwarmGroup =>
                {
                    Action::None
                }
                KeyCode::Char('x' | 'd' | 'r' | 't' | 'h' | ' ')
                    if in_list
                        && ctx.sidebar_section == SidebarSection::Active
                        && matches!(
                            ctx.agent_row,
                            RowTag::Harness | RowTag::Persona | RowTag::Task
                        ) =>
                {
                    Action::None
                }
                _ if !ctx.sidebar_hidden
                    && ctx.sidebar_section == SidebarSection::Workflows
                    && App::workflows_section_action(key).is_some() =>
                {
                    App::workflows_section_action(key).unwrap_or(Action::None)
                }
                KeyCode::Char('b') | KeyCode::Char('B') => Action::ToggleSidebar,
                KeyCode::Char('<') if !ctx.sidebar_hidden => Action::ResizeSidebar(-SIDEBAR_STEP),
                KeyCode::Char('>') if !ctx.sidebar_hidden => Action::ResizeSidebar(SIDEBAR_STEP),
                KeyCode::Char('+') | KeyCode::Char('=') if !ctx.sidebar_hidden => {
                    Action::ResizeHistory(HISTORY_STEP)
                }
                KeyCode::Char('-') if !ctx.sidebar_hidden => Action::ResizeHistory(-HISTORY_STEP),
                KeyCode::Tab | KeyCode::BackTab => Action::FocusPane,
                KeyCode::Char('j') | KeyCode::Down => Action::MoveDown,
                KeyCode::Char('k') | KeyCode::Up => Action::MoveUp,
                // Esc in the list is back one level, and below the list
                // is the pane
                KeyCode::Esc if ctx.selected_status.is_some() => Action::FocusPane,
                KeyCode::Enter => {
                    if ctx.sidebar_hidden {
                        if ctx.selected_status.is_some() {
                            Action::FocusPane
                        } else {
                            Action::None
                        }
                    } else {
                        match ctx.sidebar_section {
                            SidebarSection::Active if ctx.selected_status.is_some() => {
                                Action::FocusPane
                            }
                            SidebarSection::Agents => Action::OpenSkillLauncher,
                            SidebarSection::Loops => Action::OpenRunsView,
                            SidebarSection::History => Action::RestartHistorySession,
                            _ => Action::None,
                        }
                    }
                }
                KeyCode::Char('r') => {
                    if ctx.sidebar_hidden {
                        match ctx.selected_status {
                            Some(Status::Exited(_)) => Action::RespawnSelected,
                            _ => Action::None,
                        }
                    } else {
                        match ctx.sidebar_section {
                            SidebarSection::Active => match ctx.selected_status {
                                Some(Status::Exited(_)) => Action::RespawnSelected,
                                _ => Action::None,
                            },
                            SidebarSection::Agents => Action::OpenSkillLauncher,
                            SidebarSection::Loops => Action::LoopRunNow,
                            SidebarSection::Workflows => Action::OpenWorkflowRun,
                            SidebarSection::History => Action::RestartHistorySession,
                        }
                    }
                }
                KeyCode::Char('p')
                    if !ctx.sidebar_hidden && ctx.sidebar_section == SidebarSection::Loops =>
                {
                    Action::LoopTogglePause
                }
                KeyCode::Char('e')
                    if !ctx.sidebar_hidden && ctx.sidebar_section == SidebarSection::Loops =>
                {
                    Action::EditLoop
                }
                KeyCode::Char('d')
                    if !ctx.sidebar_hidden && ctx.sidebar_section == SidebarSection::Loops =>
                {
                    Action::EnterConfirmRemoveLoop
                }
                KeyCode::Char('o')
                    if !ctx.sidebar_hidden && ctx.sidebar_section == SidebarSection::Loops =>
                {
                    Action::OpenLoopBuilder
                }

                KeyCode::Char('W') => Action::OpenRunsView,
                KeyCode::Char('I') => Action::OpenInbox,
                KeyCode::Char('v') | KeyCode::Char('V') => Action::OpenAbout,
                KeyCode::Char('K') => Action::ToggleKillSwitch,
                // Close all sessions (also F1 → Commands); asks first.
                KeyCode::Char('Q') => Action::EnterConfirmCloseAll,
                KeyCode::Char('E') => Action::OpenRunsView,
                KeyCode::Char('h') | KeyCode::Char('H')
                    if !ctx.sidebar_hidden && ctx.sidebar_section == SidebarSection::Agents =>
                {
                    Action::OpenSkillLauncher
                }
                KeyCode::Char('a') | KeyCode::Char('A')
                    if !ctx.sidebar_hidden && ctx.sidebar_section == SidebarSection::History =>
                {
                    Action::ToggleHistoryAllProjects
                }
                KeyCode::Char('n')
                    if !ctx.sidebar_hidden && ctx.sidebar_section == SidebarSection::Loops =>
                {
                    Action::OpenNewLoop
                }
                KeyCode::Char('n') => Action::OpenNewSession,
                KeyCode::Char('l') | KeyCode::Char('L') => Action::OpenSessionHistory,
                KeyCode::Char('t')
                    if ctx.sidebar_hidden || ctx.sidebar_section == SidebarSection::Active =>
                {
                    Action::ToggleTracing
                }
                KeyCode::Char('T') => Action::CycleTraceStrip,
                KeyCode::Char('S') => Action::OpenSkillsView,
                KeyCode::Char('o') if in_list => Action::OpenLibrary,
                KeyCode::Char('C') => Action::OpenConfigView,
                KeyCode::Char('?') | KeyCode::F(1) => Action::OpenHelp,
                KeyCode::Char('x')
                    if ctx.sidebar_hidden || ctx.sidebar_section == SidebarSection::Active =>
                {
                    match ctx.selected_status {
                        Some(Status::Exited(_)) | None => Action::None,
                        Some(_) => Action::EnterConfirmKill,
                    }
                }
                KeyCode::Char('d')
                    if ctx.sidebar_hidden || ctx.sidebar_section == SidebarSection::Active =>
                {
                    match ctx.selected_status {
                        Some(Status::Exited(_)) => Action::RemoveSelected,
                        Some(_) => Action::EnterConfirmKill,
                        None => Action::None,
                    }
                }
                KeyCode::Char('X')
                    if ctx.sidebar_hidden || ctx.sidebar_section == SidebarSection::Active =>
                {
                    Action::RemoveExited
                }
                // Ctrl+Q and every other Ctrl chord are nothing in the
                // list; with the pane focused they are the harness's
                KeyCode::Char(_) if key.modifiers.contains(KeyModifiers::CONTROL) => Action::None,
                KeyCode::Char('q') => {
                    if ctx.any_working {
                        Action::EnterConfirmQuit
                    } else {
                        Action::Quit
                    }
                }
                _ => Action::None,
            }
        }
        Mode::NewSession(_) => Action::DialogKey,
        Mode::SessionHistory(_) => Action::HistoryKey,
        Mode::TraceBrowser(_) => Action::BrowserKey,
        Mode::SkillsView(_) => Action::SkillsKey,
        // a session's terminal has the keyboard: the session's, as on Agents
        Mode::Library(v) if v.pane_focused => match encode_key_with_mode(key, ctx.app_cursor) {
            Some(bytes) => Action::ForwardBytes(bytes),
            None => Action::None,
        },
        Mode::Library(_) => Action::LibraryKey,
        Mode::SkillLauncher(_) => Action::SkillLauncherKey,
        Mode::About(_) => match key.code {
            KeyCode::Char('?') | KeyCode::F(1) => Action::OpenHelp,
            KeyCode::Esc
            | KeyCode::Char('q')
            | KeyCode::Char('v')
            | KeyCode::Char('V')
            | KeyCode::Enter => Action::BackToMain,
            _ => Action::AboutKey,
        },
        Mode::ConfigView(_) => Action::ConfigKey,
        Mode::WorkflowDialog(_) => Action::WorkflowDialogKey,
        Mode::Inbox(_) => Action::InboxKey,
        Mode::AgentEditor(_) => Action::AgentEditorKey,
        Mode::RunsView(_) => Action::RunsKey,
        Mode::Run(_) => Action::RunScreenKey,
        // its terminal has the keyboard: the session's, as on Agents
        Mode::SessionRun(v) if v.pane_focused => match encode_key_with_mode(key, ctx.app_cursor) {
            Some(bytes) => Action::ForwardBytes(bytes),
            None => Action::None,
        },
        Mode::SessionRun(_) => Action::SessionScreenKey,
        Mode::NewAgent(_) => Action::NewAgentKey,
        Mode::Markdown(_) => Action::MarkdownKey,
        Mode::Memory(_) => Action::MemoryKey,
        Mode::Workspaces(_) => Action::WorkspacesKey,
        Mode::Factory(_) => Action::FactoryKey,
        Mode::Project(_) => Action::ProjectKey,
        // the swarm's pane has the keyboard: the session's, as on Agents
        Mode::Swarm(v) if v.pane_focused => match encode_key_with_mode(key, ctx.app_cursor) {
            Some(bytes) => Action::ForwardBytes(bytes),
            None => Action::None,
        },
        Mode::Swarm(_) => Action::SwarmKey,
        Mode::Langfuse(_) => Action::LangfuseKey,
        Mode::ConfirmRemoveLoop => match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => Action::EnterConfirmRemoveLoop,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Action::BackToMain,
            _ => Action::None,
        },
        Mode::ConfirmKill => match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => Action::KillSelected,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Action::BackToMain,
            _ => Action::None,
        },
        Mode::ConfirmCloseAll => match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => Action::CloseAllSessions,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Action::BackToMain,
            _ => Action::None,
        },
        Mode::ConfirmRestart => match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => Action::Restart,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Action::BackToMain,
            _ => Action::None,
        },
        Mode::ConfirmQuit => match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => Action::Quit,
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Action::BackToMain,
            _ => Action::None,
        },
        Mode::Help => match key.code {
            KeyCode::Esc
            | KeyCode::Char('q')
            | KeyCode::Char('?')
            | KeyCode::Enter
            | KeyCode::F(1) => Action::BackToMain,
            _ => Action::None,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogContentMode {
    Full,
    Metadata,
}

impl std::fmt::Display for DialogContentMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DialogContentMode::Full => write!(f, "full"),
            DialogContentMode::Metadata => write!(f, "metadata"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogField {
    Profile,
    Dir,
    Tracing,
    Backend,
    ContentMode,
    /// `--model <id>`; blank leaves the CLI its own default.
    Model,
    /// Skip the CLI's approval prompts.
    Approvals,
    /// Pick up the most recent conversation.
    Resume,
    /// A prompt to run non-interactively; blank launches interactively.
    OneShot,
    /// Name of an experiment to record this launch under; blank = none.
    Experiment,
    /// The variant label within that experiment; blank = "interactive".
    Variant,
    /// Budget guard: refuse tool calls past this spend (USD); blank = none.
    MaxCost,
    /// Budget guard: refuse tool calls past this many turns; blank = none.
    MaxTurns,
    /// `NAME=VALUE` assignments for this session's environment.
    Env,
    /// Whether those variables are saved for later sessions too.
    RememberEnv,
}

/// Where the dialog's variables are saved, besides this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RememberEnv {
    /// This session only.
    #[default]
    No,
    /// Every session from now on (`[env]`).
    All,
    /// The sessions of the chosen profile (`[profile_env."<name>"]`).
    Profile,
}

impl RememberEnv {
    pub fn next(self) -> Self {
        match self {
            RememberEnv::No => RememberEnv::All,
            RememberEnv::All => RememberEnv::Profile,
            RememberEnv::Profile => RememberEnv::No,
        }
    }

    pub fn prev(self) -> Self {
        self.next().next()
    }
}

#[derive(Debug)]
pub enum DialogResult {
    Submit,
    Cancel,
    Consumed,
}

/// Resolves a user-provided or profile working directory path:
/// - empty / whitespace / `.` -> current working directory
/// - `~/...` or `~` -> user's home directory joined with the subpath
/// - other paths -> parsed as PathBuf directly
pub fn resolve_working_dir(dir_str: &str) -> std::path::PathBuf {
    let trimmed = dir_str.trim();
    if trimmed.is_empty() || trimmed == "." {
        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
    } else if let Some(stripped) = trimmed.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            std::path::PathBuf::from(home).join(stripped)
        } else {
            std::path::PathBuf::from(trimmed)
        }
    } else if trimmed == "~" {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            std::path::PathBuf::from(home)
        } else {
            std::path::PathBuf::from(trimmed)
        }
    } else {
        std::path::PathBuf::from(trimmed)
    }
}

/// Lists subdirectories of a given directory, including ".." if a parent exists.
pub fn list_subdirectories(dir: &std::path::Path) -> Vec<String> {
    let mut entries = Vec::new();
    if dir.parent().is_some() {
        entries.push("..".to_string());
    }
    if let Ok(read_dir) = std::fs::read_dir(dir) {
        let mut subdirs: Vec<String> = read_dir
            .filter_map(|e| e.ok())
            .filter(|e| {
                let file_name = e.file_name();
                let name = file_name.to_string_lossy();
                !name.starts_with('.') && e.path().is_dir()
            })
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        subdirs.sort_by_key(|a| a.to_lowercase());
        entries.extend(subdirs);
    }
    entries
}

fn default_dir_for_profile(profile: Option<&Profile>) -> String {
    profile
        .and_then(|p| p.default_dir.clone())
        .unwrap_or_else(|| {
            std::env::current_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| ".".into())
        })
}

#[derive(Debug, Clone)]
pub struct DialogState {
    pub profile_idx: usize,
    pub dir: String,
    pub dir_edited: bool,
    pub field: DialogField,
    pub error: Option<String>,
    /// The subfolder list and search under the Directory field.
    pub dir_picker: dir_picker::DirPicker,
    pub tracing_enabled: bool,
    pub content_mode: DialogContentMode,
    /// Where this launch's traces go.
    pub backend: crate::config::Backend,
    /// The CLI this profile runs, when it is one we know how to pass
    /// options to. `None` hides the four option fields.
    pub harness: Option<crate::harness::Harness>,
    /// `--model <id>`; blank means the flag is not passed at all.
    pub model: String,
    pub bypass_approvals: bool,
    /// What `bypass_approvals` falls back to when the profile does not say
    /// (the top-level `bypass_approvals` in profiles.toml, default true).
    pub bypass_default: bool,
    pub resume_last: bool,
    /// A one-shot prompt; blank launches interactively.
    pub one_shot: String,
    /// False when no Langfuse credentials resolved: the field cannot leave
    /// local and says why.
    pub langfuse_available: bool,
    /// Experiment link for this launch; blank experiment = not linked.
    pub experiment: String,
    pub variant: String,
    /// True when a trace store is open to record the link into.
    pub experiments_available: bool,
    /// Budget guard for this launch, as typed; blank = no limit.
    pub max_cost: String,
    pub max_turns: String,
    /// The Environment field as typed (`session_env::parse_assignments`).
    pub env: String,
    pub remember_env: RememberEnv,
    /// What is saved already, shown under the field by name.
    pub saved_env: crate::session_env::SavedEnv,
    /// An agent the session runs as (`Enter` on a task agent): its
    /// persona flags join the command line and its task is the opening
    /// message.
    pub agent: Option<String>,
    /// The session this one continues (`f` on a session): the same
    /// harness forks its conversation, another reads its transcript.
    pub handoff: Option<usize>,
}

/// What the New session dialog launches.
#[derive(Debug)]
pub struct DialogLaunch {
    profile: Profile,
    dir: std::path::PathBuf,
    opening_args: Vec<String>,
    continued_from: Option<String>,
    agent: Option<String>,
    link: Option<crate::tracing::experiments::ExperimentLink>,
    /// A `--continue` whose conversation runs in Claude Code's
    /// background: opened with `claude attach` instead.
    attach: Option<crate::harness::ClaudeBackground>,
    /// Variables the launch sets in the session's environment (an
    /// agent's OpenCode fragment).
    env: Vec<(String, String)>,
    /// The variables typed in the dialog's Environment field.
    launch_env: crate::session_env::Vars,
}

impl DialogState {
    pub fn new(profiles: &[Profile]) -> Self {
        let first = profiles.first();
        let dir = default_dir_for_profile(first);
        let dir_picker = dir_picker::DirPicker::for_path(&dir);
        let tracing_enabled = first
            .and_then(|p| p.tracing.as_ref())
            .and_then(|l| l.enabled)
            .unwrap_or(true);
        let content_mode = if first
            .and_then(|p| p.tracing.as_ref())
            .and_then(|l| l.content_mode.as_deref())
            == Some("metadata")
        {
            DialogContentMode::Metadata
        } else {
            DialogContentMode::Full
        };
        let backend = first
            .and_then(|p| p.tracing.as_ref())
            .and_then(|l| l.backend.as_deref())
            .and_then(crate::config::Backend::parse)
            .unwrap_or_default();
        DialogState {
            profile_idx: 0,
            dir,
            dir_edited: false,
            field: DialogField::Profile,
            error: None,
            dir_picker,
            tracing_enabled,
            content_mode,
            backend,
            harness: first.and_then(|p| crate::harness::Harness::detect(&p.command)),
            model: first.and_then(|p| p.model.clone()).unwrap_or_default(),
            bypass_approvals: first
                .and_then(|p| p.bypass_approvals)
                .unwrap_or(DEFAULT_BYPASS_APPROVALS),
            bypass_default: DEFAULT_BYPASS_APPROVALS,
            resume_last: false,
            one_shot: String::new(),
            agent: None,
            handoff: None,
            langfuse_available: false,
            experiment: String::new(),
            variant: String::new(),
            experiments_available: false,
            max_cost: first
                .and_then(|p| p.tracing.as_ref())
                .and_then(|t| t.max_cost_usd)
                .map(|c| format!("{c}"))
                .unwrap_or_default(),
            max_turns: first
                .and_then(|p| p.tracing.as_ref())
                .and_then(|t| t.max_turns)
                .map(|n| n.to_string())
                .unwrap_or_default(),
            env: String::new(),
            remember_env: RememberEnv::No,
            saved_env: Default::default(),
        }
    }

    /// The variables already saved, to list under the Environment field.
    pub fn with_saved_env(mut self, saved: crate::session_env::SavedEnv) -> Self {
        self.saved_env = saved;
        self
    }

    /// The Environment field read, or why it cannot be.
    pub fn launch_env(&self) -> Result<crate::session_env::Vars, String> {
        crate::session_env::parse_assignments(&self.env).map_err(|e| format!("environment: {e}"))
    }

    /// The guard fields show where the CLI's PreToolUse hook can refuse a
    /// call: Claude and Codex, on a traced launch.
    fn guard_available(&self) -> bool {
        self.tracing_enabled
            && matches!(
                self.harness,
                Some(crate::harness::Harness::Claude) | Some(crate::harness::Harness::Codex)
            )
    }

    /// The typed limits, or the reason one cannot be read.
    pub fn budget(&self) -> Result<(Option<f64>, Option<u32>), String> {
        let cost = match self.max_cost.trim() {
            "" => None,
            s => Some(
                s.parse::<f64>()
                    .ok()
                    .filter(|c| c.is_finite() && *c > 0.0)
                    .ok_or_else(|| format!("max cost must be a positive number, not {s:?}"))?,
            ),
        };
        let turns = match self.max_turns.trim() {
            "" => None,
            s => Some(
                s.parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| format!("max turns must be a positive count, not {s:?}"))?,
            ),
        };
        Ok((cost, turns))
    }

    /// The fields `Tab` walks, in order. A profile whose command is not a
    /// known CLI has nothing to render options into, so those four are
    /// left out entirely rather than shown dead.
    pub fn fields(&self) -> Vec<DialogField> {
        let mut fields = vec![
            DialogField::Profile,
            DialogField::Dir,
            DialogField::Tracing,
            DialogField::Backend,
            DialogField::ContentMode,
        ];
        if self.harness.is_some() {
            fields.extend([
                DialogField::Model,
                DialogField::Approvals,
                DialogField::Resume,
                DialogField::OneShot,
            ]);
        }
        fields.extend([DialogField::Env, DialogField::RememberEnv]);
        if self.guard_available() {
            fields.extend([DialogField::MaxCost, DialogField::MaxTurns]);
        }
        if self.experiments_available && self.tracing_enabled {
            fields.extend([DialogField::Experiment, DialogField::Variant]);
        }
        fields
    }

    /// Whether the launch can be recorded as an experiment run: only with
    /// a trace store open, since the run row hangs off the launch row.
    pub fn with_experiments(mut self, available: bool) -> Self {
        self.experiments_available = available;
        self
    }

    /// The experiment this launch records itself under, if one is named.
    pub fn experiment_link(&self) -> Option<crate::tracing::experiments::ExperimentLink> {
        let experiment = self.experiment.trim();
        if experiment.is_empty() || !self.experiments_available || !self.tracing_enabled {
            return None;
        }
        let variant = self.variant.trim();
        Some(crate::tracing::experiments::ExperimentLink {
            experiment: experiment.to_string(),
            variant: if variant.is_empty() {
                "interactive".to_string()
            } else {
                variant.to_string()
            },
            prompt: self.one_shot.trim().to_string(),
        })
    }

    fn step_field(&mut self, delta: isize) {
        let fields = self.fields();
        let at = fields.iter().position(|f| *f == self.field).unwrap_or(0) as isize;
        let len = fields.len() as isize;
        self.field = fields[((at + delta).rem_euclid(len)) as usize];
    }

    /// The options this dialog asks for, ready to render for a harness.
    /// Applies the configured approval default to a freshly built dialog:
    /// a profile that states its own `bypass_approvals` still wins.
    pub fn with_bypass_default(mut self, default: bool, profiles: &[Profile]) -> Self {
        self.bypass_default = default;
        self.bypass_approvals = profiles
            .get(self.profile_idx)
            .and_then(|p| p.bypass_approvals)
            .unwrap_or(default);
        self
    }

    /// Blank text fields become `None`, so nothing empty is ever passed.
    pub fn launch_options(&self) -> crate::harness::LaunchOptions {
        crate::harness::LaunchOptions {
            model: Some(self.model.trim().to_string()).filter(|m| !m.is_empty()),
            bypass_approvals: self.bypass_approvals,
            resume: if self.resume_last {
                crate::harness::Resume::Last
            } else {
                crate::harness::Resume::Off
            },
            one_shot: Some(self.one_shot.trim().to_string()).filter(|p| !p.is_empty()),
        }
    }

    /// Applies the runtime's defaults: the configured backend (unless the
    /// first profile overrides it) and whether Langfuse can be chosen at
    /// all. A Langfuse choice without credentials falls back to local.
    pub fn with_backend_options(
        mut self,
        default: crate::config::Backend,
        langfuse_available: bool,
        profiles: &[Profile],
    ) -> Self {
        let overridden = profiles
            .get(self.profile_idx)
            .and_then(|p| p.tracing.as_ref())
            .and_then(|l| l.backend.as_deref())
            .and_then(crate::config::Backend::parse);
        self.backend = overridden.unwrap_or(default);
        self.langfuse_available = langfuse_available;
        if !langfuse_available && self.backend.langfuse() {
            self.backend = crate::config::Backend::Local;
        }
        self
    }

    pub fn refresh_dir_entries(&mut self) {
        self.dir_picker.refresh(&self.dir);
    }

    pub(crate) fn set_profile(&mut self, idx: usize, profiles: &[Profile]) {
        self.profile_idx = idx;
        if let Some(p) = profiles.get(idx) {
            self.harness = crate::harness::Harness::detect(&p.command);
            self.model = p.model.clone().unwrap_or_default();
            self.bypass_approvals = p.bypass_approvals.unwrap_or(self.bypass_default);
            if self.harness.is_none() {
                // the option fields are gone: do not leave focus on one
                self.resume_last = false;
                self.one_shot.clear();
                if !self.fields().contains(&self.field) {
                    self.field = DialogField::Profile;
                }
            }
        }
        if let Some(p) = profiles.get(idx)
            && let Some(over) = &p.tracing
        {
            if let Some(en) = over.enabled {
                self.tracing_enabled = en;
            }
            if let Some(cm) = over.content_mode.as_deref() {
                self.content_mode = if cm == "metadata" {
                    DialogContentMode::Metadata
                } else {
                    DialogContentMode::Full
                };
            }
            if let Some(b) = over
                .backend
                .as_deref()
                .and_then(crate::config::Backend::parse)
                && (self.langfuse_available || !b.langfuse())
            {
                self.backend = b;
            }
        }
        if !self.dir_edited {
            self.dir = default_dir_for_profile(profiles.get(idx));
            self.refresh_dir_entries();
        }
    }

    pub fn navigate_to_parent(&mut self) {
        if self.dir_picker.navigate_to_parent(&mut self.dir) {
            self.dir_edited = true;
        }
    }

    pub fn navigate_into(&mut self, sub: &str) {
        self.dir_picker.navigate_into(&mut self.dir, sub);
        self.dir_edited = true;
    }

    pub fn handle_key(&mut self, key: &KeyEvent, profiles: &[Profile]) -> DialogResult {
        match key.code {
            KeyCode::Esc => return DialogResult::Cancel,
            KeyCode::Tab => {
                self.step_field(1);
                self.dir_picker.leave();
                return DialogResult::Consumed;
            }
            KeyCode::BackTab => {
                self.step_field(-1);
                self.dir_picker.leave();
                return DialogResult::Consumed;
            }
            _ => {}
        }

        match self.field {
            DialogField::Profile => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Down | KeyCode::Char('j') => {
                    let next = (self.profile_idx + 1) % profiles.len().max(1);
                    self.set_profile(next, profiles);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    let len = profiles.len().max(1);
                    self.set_profile((self.profile_idx + len - 1) % len, profiles);
                }
                _ => {}
            },
            DialogField::Dir => match self.dir_picker.handle_key(key, &mut self.dir) {
                dir_picker::PickerEvent::Submit => {
                    self.dir_edited = true;
                    return DialogResult::Submit;
                }
                dir_picker::PickerEvent::Consumed { path_changed } => {
                    if path_changed {
                        self.dir_edited = true;
                    }
                }
                dir_picker::PickerEvent::Ignored => {}
            },
            DialogField::Tracing => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(' ')
                | KeyCode::Char('t')
                | KeyCode::Char('T')
                | KeyCode::Left
                | KeyCode::Right => {
                    self.tracing_enabled = !self.tracing_enabled;
                }
                _ => {}
            },
            DialogField::Backend => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Left if self.langfuse_available => {
                    self.backend = self.backend.next().next();
                }
                KeyCode::Char(' ') | KeyCode::Char('b') | KeyCode::Char('B') | KeyCode::Right
                    if self.langfuse_available =>
                {
                    self.backend = self.backend.next();
                }
                _ => {}
            },
            DialogField::Model => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(c) => self.model.push(c),
                KeyCode::Backspace => {
                    self.model.pop();
                }
                _ => {}
            },
            DialogField::Approvals => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right => {
                    self.bypass_approvals = !self.bypass_approvals;
                }
                _ => {}
            },
            DialogField::Resume => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right => {
                    self.resume_last = !self.resume_last;
                }
                _ => {}
            },
            DialogField::OneShot => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(c) => self.one_shot.push(c),
                KeyCode::Backspace => {
                    self.one_shot.pop();
                }
                _ => {}
            },
            DialogField::Experiment => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(c) => self.experiment.push(c),
                KeyCode::Backspace => {
                    self.experiment.pop();
                }
                _ => {}
            },
            DialogField::Variant => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(c) => self.variant.push(c),
                KeyCode::Backspace => {
                    self.variant.pop();
                }
                _ => {}
            },
            DialogField::MaxCost => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(c) => self.max_cost.push(c),
                KeyCode::Backspace => {
                    self.max_cost.pop();
                }
                _ => {}
            },
            DialogField::MaxTurns => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(c) => self.max_turns.push(c),
                KeyCode::Backspace => {
                    self.max_turns.pop();
                }
                _ => {}
            },
            DialogField::Env => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(c) => self.env.push(c),
                KeyCode::Backspace => {
                    self.env.pop();
                }
                _ => {}
            },
            DialogField::RememberEnv => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(' ') | KeyCode::Right => self.remember_env = self.remember_env.next(),
                KeyCode::Left => self.remember_env = self.remember_env.prev(),
                _ => {}
            },
            DialogField::ContentMode => match key.code {
                KeyCode::Enter => return DialogResult::Submit,
                KeyCode::Char(' ')
                | KeyCode::Char('m')
                | KeyCode::Char('M')
                | KeyCode::Left
                | KeyCode::Right => {
                    self.content_mode = match self.content_mode {
                        DialogContentMode::Full => DialogContentMode::Metadata,
                        DialogContentMode::Metadata => DialogContentMode::Full,
                    };
                }
                _ => {}
            },
        }
        DialogResult::Consumed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryPane {
    SessionsList,
    LogDetail,
}

#[derive(Debug)]
pub struct HistoryState {
    pub sessions: Vec<SessionSummary>,
    pub selected_session_idx: usize,
    pub log_lines: Vec<ratatui::text::Line<'static>>,
    pub scroll_offset: usize,
    pub focused_pane: HistoryPane,
    pub all_projects: bool,
    /// Only the sessions a Project step started (`p`).
    pub project_only: bool,
    /// The Project step of a session, by its id: the badge `#412 build`.
    pub steps: std::collections::HashMap<String, String>,
    pub error: Option<String>,
    pub base_dir: Option<std::path::PathBuf>,
    /// Log-pane interior height, written back by the renderer each frame so
    /// scrolling can clamp to "last full page" instead of running past the
    /// end of the content (Cell: draw only has &HistoryState).
    pub viewport_rows: std::cell::Cell<usize>,
}

impl HistoryState {
    pub fn new(current_dir: Option<&std::path::Path>) -> Self {
        let base_dir = current_dir.map(|p| p.to_path_buf());
        let sessions = history::discover_all(&history::HistoryDirs::from_env(), current_dir, false);
        let mut state = HistoryState {
            sessions,
            selected_session_idx: 0,
            log_lines: Vec::new(),
            scroll_offset: 0,
            focused_pane: HistoryPane::SessionsList,
            all_projects: false,
            project_only: false,
            steps: std::collections::HashMap::new(),
            error: None,
            base_dir,
            viewport_rows: std::cell::Cell::new(30),
        };
        state.load_selected_log();
        state
    }

    /// Greatest scroll offset that still shows a full page (0 when the log
    /// fits in the viewport).
    pub fn max_scroll(&self) -> usize {
        self.log_lines
            .len()
            .saturating_sub(self.viewport_rows.get().max(1))
    }

    pub fn load_selected_log(&mut self) {
        if let Some(summary) = self.sessions.get(self.selected_session_idx) {
            match history::load_log(summary) {
                Ok(entries) => {
                    self.log_lines = history::render_log_lines(&entries);
                    self.error = None;
                }
                Err(e) => {
                    self.log_lines = Vec::new();
                    self.error = Some(format!("Failed to load session log: {e}"));
                }
            }
        } else {
            self.log_lines = Vec::new();
        }
        // open at the most recent turn, not the oldest
        self.scroll_offset = self.max_scroll();
    }

    pub fn reload_sessions(&mut self) {
        let cur_ref = self.base_dir.as_deref();
        self.sessions = history::discover_all(
            &history::HistoryDirs::from_env(),
            cur_ref,
            self.all_projects,
        );
        if self.project_only {
            self.sessions
                .retain(|s| self.steps.contains_key(&s.session_id));
        }
        self.selected_session_idx = 0;
        self.load_selected_log();
    }
}

/// The Trace Browser's level: what its left column lists. The right
/// column reads what is selected there: a session's turns, a turn, a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserPane {
    Sessions,
    Turns,
    /// The turn's steps (its observations), in one of the `DetailView`s.
    Detail,
}

/// How the Detail pane draws a turn's observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetailView {
    /// Flat, one line per observation (the original).
    #[default]
    List,
    /// Box-drawing hierarchy with collapsible subtrees.
    Tree,
    /// Bars over the turn's own time window.
    Timeline,
    /// The loop's numbers: calls, retries, where the time went, context.
    Loop,
    /// What the turn spent: tokens by kind, cost, and calls per tool.
    Summary,
}

impl DetailView {
    pub fn next(self) -> DetailView {
        match self {
            DetailView::List => DetailView::Tree,
            DetailView::Tree => DetailView::Timeline,
            DetailView::Timeline => DetailView::Loop,
            DetailView::Loop => DetailView::Summary,
            DetailView::Summary => DetailView::List,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DetailView::List => "list",
            DetailView::Tree => "tree (hierarchy)",
            DetailView::Timeline => "timeline (time)",
            DetailView::Loop => "loop",
            DetailView::Summary => "summary",
        }
    }

    /// The views in tab order: `1`-`5` pick them.
    pub const ALL: [DetailView; 5] = [
        DetailView::List,
        DetailView::Tree,
        DetailView::Timeline,
        DetailView::Loop,
        DetailView::Summary,
    ];

    /// The tab's name.
    pub fn tab(self) -> &'static str {
        match self {
            DetailView::List => "steps",
            DetailView::Tree => "tree",
            DetailView::Timeline => "timeline",
            DetailView::Loop => "loop",
            DetailView::Summary => "summary",
        }
    }

    /// Whether the view lists the steps one per row, with the selected
    /// step read beside it; the loop and summary views are the whole turn.
    pub fn lists_steps(self) -> bool {
        matches!(
            self,
            DetailView::List | DetailView::Tree | DetailView::Timeline
        )
    }
}

/// A section heading in the browser's reader: `▾ output · 214 lines`.
pub(crate) fn reader_section(label: &str, lines: usize) -> ratatui::text::Line<'static> {
    use ratatui::style::{Color, Modifier, Style};
    let count = if lines == 1 {
        "1 line".to_string()
    } else {
        format!("{lines} lines")
    };
    ratatui::text::Line::styled(
        format!("▾ {label} · {count}"),
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )
}

/// A body for the reader: JSON pretty-printed, so a tool's input reads as
/// its fields rather than one long line; anything else as it is.
pub(crate) fn readable(text: &str) -> String {
    let t = text.trim_start();
    if (t.starts_with('{') || t.starts_with('['))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(text)
        && let Ok(pretty) = serde_json::to_string_pretty(&v)
    {
        return pretty;
    }
    text.replace('\t', "    ").replace('\r', "")
}

/// A shape of the mouse pointer agent-mux asks the terminal for (OSC 22,
/// CSS cursor names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pointer {
    /// The terminal's own shape over text.
    Text = 0,
    /// A hand, on a link with ⌘ held.
    Link = 1,
    /// Left-right arrows, on the sidebar's divider.
    Resize = 2,
    /// Up-down arrows, on the divider between the Agents list and History.
    ResizeRows = 3,
}

impl Pointer {
    pub fn shape(self) -> &'static str {
        match self {
            Pointer::Text => "text",
            Pointer::Link => "pointer",
            Pointer::Resize => "col-resize",
            Pointer::ResizeRows => "row-resize",
        }
    }
}

/// How many launch rows the browser reads to work out the parents of the
/// sessions it lists. The list itself is capped at 500 sessions; a launch
/// scan a few times that covers them even when a workspace is all loops
/// and workflows.
/// Columns one `<` / `>` (or one resize command) moves the divider.
pub const SIDEBAR_STEP: i16 = 2;
/// The step of `+` and `-` in the Agents list, in rows.
pub const HISTORY_STEP: i16 = 2;

const GROUP_SCAN_LIMIT: usize = 5_000;

/// How often the live refresh re-reads the parents anyway, with no new
/// session to prompt it. A launch's `session_key` is filled in once
/// correlation resolves, which can be after the session first appears, so
/// the map has to heal itself without waiting for a full reload.
const GROUPS_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// The `T` trace browser: sessions → turns → observations, read from the
/// local store through a read-only connection. Queries are indexed and
/// `LIMIT`ed, so they run synchronously on the main thread like the
/// history viewer's file reads.
pub struct TraceBrowserState {
    conn: Option<rusqlite::Connection>,
    pub error: Option<String>,
    pub sessions: Vec<crate::tracing::store::query::SessionStat>,
    pub selected_session: usize,
    /// The loop or workflow run behind each listed session, by session
    /// key: what the Sessions pane groups by. Refreshed with the list.
    pub groups: std::collections::HashMap<String, crate::tree::GroupRef>,
    /// Headers folded away in the Sessions pane, by `GroupRef::key`.
    pub collapsed_groups: std::collections::HashSet<String>,
    /// Session keys the last group query covered, so the live refresh can
    /// tell a session it has already resolved (parent or none) from one
    /// that has just appeared.
    groups_seen: std::collections::HashSet<String>,
    /// When the group query last ran, for the slow self-healing sweep.
    last_groups_refresh: Instant,
    pub turns: Vec<crate::tracing::store::query::TraceStat>,
    pub selected_turn: usize,
    pub observations: Vec<crate::tracing::store::query::ObservationView>,
    pub selected_observation: usize,
    /// The reader fills the browser (`z`, `Enter` on a step): for long
    /// outputs. `scroll_offset` is its scroll.
    pub zoomed: bool,
    /// The sidebar beside the browser (`b`, ⌘B). Off by default: the
    /// browser takes the whole screen, and the app's sidebar setting is
    /// left alone, so no harness is resized by opening it.
    pub with_sidebar: bool,
    /// Where `detail_lines`' sections start, for `[` and `]`.
    pub detail_sections: Vec<usize>,
    /// What the reader last drew, written back by the renderer: its rows
    /// once wrapped, and where each section starts among them. Scrolling,
    /// `[`/`]` and finding work on these.
    pub reader_rows: std::cell::RefCell<Vec<String>>,
    pub reader_sections: std::cell::RefCell<Vec<usize>>,
    /// The reader's left edge, so the wheel scrolls what it is over.
    pub reader_x: std::cell::Cell<u16>,
    /// The text `/` looks for in the zoomed reader; `n`/`N` step through.
    pub find: Option<String>,
    /// Which shape the Detail pane draws.
    pub detail_view: DetailView,
    /// Observation ids whose subtree is folded away in the tree view.
    /// Cleared whenever the turn changes.
    pub collapsed: std::collections::HashSet<String>,
    pub detail_lines: Vec<ratatui::text::Line<'static>>,
    pub scroll_offset: usize,
    pub focused: BrowserPane,
    pub all_projects: bool,
    pub project_slug: Option<String>,
    /// Search prompt: `Some` while typing after `/`.
    pub search_input: Option<String>,
    /// The query the turns pane currently shows hits for.
    pub search_query: Option<String>,
    /// Detail-pane interior height, written back by the renderer.
    pub viewport_rows: std::cell::Cell<usize>,
    last_refresh: Instant,
    /// Highest `trace_changes` sequence the browser has already read, so
    /// the live refresh can skip its queries outright while the store is
    /// quiet. `None` until the first tick, and on stores written before
    /// the change feed existed, where every tick re-reads as it used to.
    last_change_seq: Option<i64>,
    /// The store, for the browser's own writes (scores).
    db_path: Option<std::path::PathBuf>,
    /// Latest verdict per turn id, for the marks in the Turns pane.
    pub scores: std::collections::HashMap<String, f64>,
    langfuse: Option<crate::config::ResolvedLangfuse>,
}

impl std::fmt::Debug for TraceBrowserState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraceBrowserState")
            .field("open", &self.conn.is_some())
            .field("error", &self.error)
            .field("sessions", &self.sessions.len())
            .field("selected_session", &self.selected_session)
            .field("turns", &self.turns.len())
            .field("selected_turn", &self.selected_turn)
            .field("observations", &self.observations.len())
            .field("detail_view", &self.detail_view)
            .field("focused", &self.focused)
            .field("all_projects", &self.all_projects)
            .finish()
    }
}

impl TraceBrowserState {
    /// `db_path` is `None` when tracing is off for this run.
    pub fn new(db_path: Option<&std::path::Path>, current_dir: Option<&std::path::Path>) -> Self {
        let (conn, error) = match db_path {
            None => (None, Some("tracing is off — nothing to browse".to_string())),
            Some(path) => match crate::tracing::store::open_ro(path) {
                Ok(c) => (Some(c), None),
                Err(e) => (None, Some(e)),
            },
        };
        let mut state = TraceBrowserState {
            conn,
            error,
            sessions: Vec::new(),
            selected_session: 0,
            groups: std::collections::HashMap::new(),
            collapsed_groups: std::collections::HashSet::new(),
            groups_seen: std::collections::HashSet::new(),
            last_groups_refresh: Instant::now() - GROUPS_REFRESH_INTERVAL,
            turns: Vec::new(),
            selected_turn: 0,
            observations: Vec::new(),
            selected_observation: 0,
            detail_view: DetailView::default(),
            collapsed: std::collections::HashSet::new(),
            zoomed: false,
            with_sidebar: false,
            detail_sections: Vec::new(),
            reader_rows: std::cell::RefCell::new(Vec::new()),
            reader_sections: std::cell::RefCell::new(Vec::new()),
            reader_x: std::cell::Cell::new(u16::MAX),
            find: None,
            detail_lines: Vec::new(),
            scroll_offset: 0,
            focused: BrowserPane::Sessions,
            all_projects: false,
            project_slug: current_dir.map(history::project_slug),
            search_input: None,
            search_query: None,
            viewport_rows: std::cell::Cell::new(30),
            last_refresh: Instant::now(),
            last_change_seq: None,
            db_path: db_path.map(std::path::Path::to_path_buf),
            scores: std::collections::HashMap::new(),
            langfuse: None,
        };
        state.reload_sessions();
        state
    }
    /// Where the browser's writes go (scores), and to Langfuse when set.
    pub fn with_langfuse(mut self, lf: Option<crate::config::ResolvedLangfuse>) -> Self {
        self.langfuse = lf;
        self
    }

    fn refresh_scores(&mut self) {
        if let Some(conn) = &self.conn {
            self.scores =
                crate::tracing::scores::latest_trace_scores(conn, crate::tracing::scores::VERDICT)
                    .unwrap_or_default();
        }
    }

    /// `s`: the selected turn's verdict cycles none → good → bad → none.
    /// A verdict also goes to Langfuse, in the background, when configured.
    pub fn cycle_score(&mut self) -> Result<String, String> {
        use crate::tracing::scores;
        let Some(turn) = self.turns.get(self.selected_turn) else {
            return Err("no turn selected".into());
        };
        let Some(db) = self.db_path.clone() else {
            return Err("no trace store open".into());
        };
        let conn = crate::tracing::store::open_aux(&db)?;
        let (trace_id, ordinal) = (turn.id.clone(), turn.ordinal);
        let next = match self.scores.get(&trace_id) {
            None => Some(1.0),
            Some(v) if *v >= 0.5 => Some(0.0),
            Some(_) => None,
        };
        let message = match next {
            Some(value) => {
                let score = scores::record(&conn, "trace", &trace_id, scores::VERDICT, value, None)
                    .map_err(|e| e.to_string())?;
                if let Some(lf) = self.langfuse.clone() {
                    std::thread::spawn(move || {
                        let _ = scores::export(&lf, &score, &trace_id);
                    });
                }
                format!("turn #{ordinal}: {}", scores::label(value))
            }
            None => {
                scores::clear(&conn, "trace", &trace_id, scores::VERDICT)
                    .map_err(|e| e.to_string())?;
                format!("turn #{ordinal}: verdict cleared")
            }
        };
        self.refresh_scores();
        Ok(message)
    }

    /// Re-reads which loop or workflow run each listed session belongs
    /// to. Grouping is a second read, not a join: `session_stats` is a
    /// shipped view and the parent lives in the launch metadata beside it.
    /// It is also the browser's heaviest query, so the live refresh pays
    /// for it only when a session it has not resolved yet shows up, or
    /// once every `GROUPS_REFRESH_INTERVAL` for launches whose session key
    /// was filled in late.
    fn refresh_groups(&mut self, force: bool) {
        let Some(conn) = &self.conn else {
            return;
        };
        let now = Instant::now();
        let stale = now.duration_since(self.last_groups_refresh) >= GROUPS_REFRESH_INTERVAL;
        let fresh_session = self
            .sessions
            .iter()
            .any(|s| !self.groups_seen.contains(&s.key));
        if !force && !fresh_session && !stale {
            return;
        }
        self.groups = crate::tracing::store::query::session_groups(conn, GROUP_SCAN_LIMIT)
            .unwrap_or_default();
        self.groups_seen = self.sessions.iter().map(|s| s.key.clone()).collect();
        self.last_groups_refresh = now;
    }

    /// The Sessions pane's tree: the loop and workflow runs as parents
    /// over the sessions they launched.
    pub fn session_rows(&self) -> Vec<crate::tree::Row> {
        let groups: Vec<Option<crate::tree::GroupRef>> = self
            .sessions
            .iter()
            .map(|s| self.groups.get(&s.key).cloned())
            .collect();
        crate::tree::build(&groups, &self.collapsed_groups)
    }

    /// Moves the cursor through the tree and loads the turns of whatever
    /// session it lands on.
    fn step_session(&mut self, delta: isize) {
        if self.sessions.is_empty() {
            return;
        }
        let next = crate::tree::step(&self.session_rows(), self.selected_session, delta);
        if next != self.selected_session {
            self.selected_session = next;
            self.search_query = None;
            self.load_turns();
        }
    }

    /// Space on the Sessions pane: fold or unfold the run the selected
    /// session belongs to.
    pub fn toggle_session_group(&mut self) {
        let rows = self.session_rows();
        if let Some(key) = crate::tree::group_key_of(&rows, self.selected_session) {
            crate::tree::toggle(&mut self.collapsed_groups, &key);
        }
    }

    fn filter(&self) -> crate::tracing::store::query::SessionFilter {
        crate::tracing::store::query::SessionFilter {
            project_slug: if self.all_projects {
                None
            } else {
                self.project_slug.clone()
            },
            since_ns: None,
            limit: 500,
        }
    }

    /// Positions the browser on `session_key` (widening to all projects
    /// when it is outside the current one) and, when given, on `trace_id`.
    pub fn focus_session(&mut self, session_key: &str, trace_id: Option<&str>) {
        if !self.sessions.iter().any(|s| s.key == session_key) {
            self.all_projects = true;
            self.reload_sessions();
        }
        let Some(idx) = self.sessions.iter().position(|s| s.key == session_key) else {
            return;
        };
        self.selected_session = idx;
        // Never leave the cursor on a session the tree is hiding.
        if let Some(g) = self.groups.get(&self.sessions[idx].key) {
            self.collapsed_groups.remove(&g.key());
        }
        self.search_query = None;
        self.load_turns();
        if let Some(tid) = trace_id
            && let Some(t) = self.turns.iter().position(|t| t.id == tid)
        {
            self.selected_turn = t;
            self.load_observations();
            self.focused = BrowserPane::Turns;
        }
    }

    pub fn reload_sessions(&mut self) {
        let Some(conn) = &self.conn else {
            return;
        };
        match crate::tracing::store::query::list_sessions(conn, &self.filter()) {
            Ok(rows) => {
                self.sessions = rows;
                self.error = None;
            }
            Err(e) => {
                self.sessions.clear();
                self.error = Some(e.to_string());
            }
        }
        self.refresh_groups(true);
        self.selected_session = self
            .selected_session
            .min(self.sessions.len().saturating_sub(1));
        self.search_query = None;
        self.load_turns();
    }

    pub fn load_turns(&mut self) {
        let Some(conn) = &self.conn else {
            return;
        };
        self.turns = match self.sessions.get(self.selected_session) {
            Some(s) => crate::tracing::store::query::list_traces(conn, &s.key).unwrap_or_default(),
            None => Vec::new(),
        };
        // The browser lists newest turns first, while the store query remains
        // chronological for callers that need replay order.
        self.turns.reverse();
        self.selected_turn = 0;
        self.load_observations();
    }

    pub fn load_observations(&mut self) {
        let Some(conn) = &self.conn else {
            return;
        };
        self.observations = match self.turns.get(self.selected_turn) {
            Some(t) => {
                crate::tracing::store::query::list_observations(conn, &t.id).unwrap_or_default()
            }
            None => Vec::new(),
        };
        self.selected_observation = self
            .selected_observation
            .min(self.observations.len().saturating_sub(1));
        self.zoomed = false;
        self.scroll_offset = 0;
        self.collapsed.clear();
        self.refresh_scores();
        self.rebuild_detail();
    }

    /// Runs an FTS query and shows the matching turns in the turns pane.
    pub fn run_search(&mut self, query: &str) {
        let Some(conn) = &self.conn else {
            return;
        };
        match crate::tracing::store::query::search(conn, query, 200) {
            Ok(hits) => {
                let mut seen = std::collections::HashSet::new();
                let mut turns = Vec::new();
                for hit in hits {
                    if seen.insert(hit.trace_id.clone())
                        && let Ok(Some(t)) =
                            crate::tracing::store::query::find_trace(conn, &hit.trace_id)
                    {
                        turns.push(t);
                    }
                }
                self.turns = turns;
                self.selected_turn = 0;
                self.search_query = Some(query.to_string());
                self.focused = BrowserPane::Turns;
                self.error = None;
                self.load_observations();
            }
            Err(e) => self.error = Some(format!("search: {e}")),
        }
    }

    fn rebuild_detail(&mut self) {
        use ratatui::style::{Color, Style};
        use ratatui::text::Line;
        let mut lines = Vec::new();
        let mut sections = Vec::new();
        // the reader beside the steps always reads the selected one
        if let Some(o) = self.observations.get(self.selected_observation) {
            let dim = Style::default().fg(Color::DarkGray);
            lines.push(Line::styled(
                format!(
                    "{} {}  {}{}",
                    o.obs_type,
                    o.name,
                    o.model.clone().unwrap_or_default(),
                    o.status_message
                        .as_ref()
                        .map(|m| format!("  ({m})"))
                        .unwrap_or_default()
                ),
                Style::default().fg(Color::Cyan),
            ));
            let duration = o
                .end_ns
                .map(|e| crate::tracing::cli::fmt_ms((e - o.start_ns) / 1_000_000))
                .unwrap_or_else(|| "running".into());
            lines.push(Line::styled(
                format!(
                    "{}  {}  tokens {}  cost {}",
                    crate::tracing::cli::fmt_time(o.start_ns),
                    duration,
                    crate::tracing::cli::fmt_tokens(o.total_tokens),
                    match o.total_cost_usd {
                        Some(c) if c > 0.0 =>
                            format!("≈{}", crate::tracing::cli::fmt_cost(Some(c))),
                        _ if o.obs_type == "generation" && o.usage.is_some() =>
                            "? (unpriced)".into(),
                        _ => "-".into(),
                    }
                ),
                dim,
            ));
            // what the store knows beyond the body: token kinds, the tool's
            // identity and where it points, the skill and server behind it
            let tokens: Vec<String> = [
                ("in", o.input_tokens),
                ("out", o.output_tokens),
                ("cache read", o.cache_read_tokens),
                ("cache write", o.cache_write_tokens),
                ("reasoning", o.reasoning_tokens),
            ]
            .into_iter()
            .filter_map(|(k, v)| {
                v.filter(|n| *n > 0)
                    .map(|n| format!("{k} {}", crate::tracing::cli::fmt_tokens(Some(n))))
            })
            .collect();
            if !tokens.is_empty() {
                lines.push(Line::styled(format!("tokens: {}", tokens.join(" · ")), dim));
            }
            let mut facts: Vec<String> = Vec::new();
            if let Some(k) = &o.kind {
                facts.push(format!("kind {k}"));
            }
            if let Some(t) = &o.tool_name {
                facts.push(format!("tool {t}"));
            }
            if o.obs_type == "tool" {
                facts.push(match o.tool_id.as_deref() {
                    Some(id) if !id.is_empty() => format!("id {id}"),
                    _ => "result paired by order (no id from the harness)".into(),
                });
            }
            if let Some(p) = &o.path {
                facts.push(format!("path {p}"));
            }
            if let Some(s) = &o.skill {
                facts.push(format!("skill {s}"));
            }
            if let Some(m) = &o.mcp_server {
                facts.push(format!("mcp {m}"));
            }
            if o.level != "DEFAULT" {
                facts.push(format!("level {}", o.level));
            }
            if let Some(m) = &o.status_message {
                facts.push(format!("status {m}"));
            }
            if !facts.is_empty() {
                lines.push(Line::styled(facts.join(" · "), dim));
            }
            for (label, body) in [
                ("input", &o.input),
                ("output", &o.output),
                ("thinking", &o.thinking),
                (
                    "metadata",
                    &(o.metadata != "{}").then(|| o.metadata.clone()),
                ),
            ] {
                if let Some(text) = body {
                    let text = readable(text);
                    let total = text.lines().count();
                    sections.push(lines.len());
                    lines.push(reader_section(label, total));
                    for l in text.lines().take(2_000) {
                        lines.push(Line::raw(l.to_string()));
                    }
                    if total > 2_000 {
                        lines.push(Line::styled(
                            format!("… {} more lines (Ctrl+O reads them all)", total - 2_000),
                            dim,
                        ));
                    }
                    lines.push(Line::raw(""));
                }
            }
            if o.input.is_none() && o.output.is_none() {
                lines.push(Line::styled(
                    "(no content available — not captured, metadata-only, or still pending)",
                    dim,
                ));
            }
        }
        self.detail_lines = lines;
        self.detail_sections = sections;
    }

    /// The reader's last scroll position: its rows past one screen.
    pub fn max_scroll(&self) -> usize {
        self.reader_rows
            .borrow()
            .len()
            .saturating_sub(self.viewport_rows.get().max(1))
    }

    /// `z`: the reader fills the browser, or goes back beside its list.
    /// There is a reader at the turn and the step levels.
    pub fn toggle_zoom(&mut self) {
        if self.focused == BrowserPane::Sessions || self.turns.is_empty() {
            return;
        }
        self.zoomed = !self.zoomed;
        if !self.zoomed {
            self.find = None;
        }
    }

    /// `→` / `Enter`: one level deeper. A turn with no steps opens its own
    /// reader instead; on a step, the reader fills the browser.
    pub fn drill(&mut self) {
        match self.focused {
            BrowserPane::Sessions if !self.turns.is_empty() => {
                self.focused = BrowserPane::Turns;
                self.scroll_offset = 0;
            }
            BrowserPane::Turns if !self.observations.is_empty() => {
                self.focused = BrowserPane::Detail;
                self.scroll_offset = 0;
                self.rebuild_detail();
            }
            BrowserPane::Turns | BrowserPane::Detail => self.toggle_zoom(),
            BrowserPane::Sessions => {}
        }
    }

    /// `←` / `Esc`: one level back. False at the top, where `Esc` closes
    /// the browser. A search answers at the turn level, so leaving it
    /// clears the search.
    pub fn back(&mut self) -> bool {
        if self.zoomed {
            self.zoomed = false;
            self.find = None;
            return true;
        }
        match self.focused {
            BrowserPane::Detail => {
                self.focused = BrowserPane::Turns;
                self.scroll_offset = 0;
                true
            }
            BrowserPane::Turns if self.search_query.is_some() => {
                self.reload_sessions();
                self.focused = BrowserPane::Sessions;
                true
            }
            BrowserPane::Turns => {
                self.focused = BrowserPane::Sessions;
                true
            }
            BrowserPane::Sessions => false,
        }
    }

    /// `1`-`5`: a view of the turn's steps, from the turn level too.
    pub fn set_view(&mut self, view: DetailView) {
        if self.observations.is_empty() {
            return;
        }
        if self.detail_view != view {
            while self.detail_view != view {
                self.cycle_detail_view();
            }
        }
        if self.focused != BrowserPane::Detail {
            self.focused = BrowserPane::Detail;
            self.scroll_offset = 0;
            self.rebuild_detail();
        }
    }

    /// Moves the cursor of the current level's list.
    pub fn step_level(&mut self, delta: isize) {
        match self.focused {
            BrowserPane::Sessions => self.step_session(delta),
            BrowserPane::Turns => {
                if self.turns.is_empty() {
                    return;
                }
                let max = self.turns.len() as isize - 1;
                let next = (self.selected_turn as isize + delta).clamp(0, max) as usize;
                if next != self.selected_turn {
                    self.selected_turn = next;
                    self.load_observations();
                }
            }
            BrowserPane::Detail => self.step_observation(delta),
        }
    }

    /// Scrolls the reader `delta` rows, within what it drew.
    pub fn scroll_reader(&mut self, delta: isize) {
        let at = self.scroll_offset as isize + delta;
        self.scroll_offset = (at.max(0) as usize).min(self.max_scroll());
    }

    /// `]` / `[`: the reader's next or previous section heading.
    pub fn jump_section(&mut self, forward: bool) {
        let sections = self.reader_sections.borrow().clone();
        let at = self.scroll_offset;
        let target = if forward {
            sections.iter().copied().find(|&r| r > at)
        } else {
            sections.iter().rev().copied().find(|&r| r < at)
        };
        if let Some(row) = target {
            self.scroll_offset = row.min(self.max_scroll());
        }
    }

    /// `n` / `N` (and `Enter` after `/`): scrolls to the next or previous
    /// reader row holding the find text, ignoring case. False when no row
    /// holds it.
    pub fn find_next(&mut self, forward: bool) -> bool {
        let Some(query) = self.find.as_ref().map(|q| q.to_lowercase()) else {
            return false;
        };
        let rows = self.reader_rows.borrow();
        let hits: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.to_lowercase().contains(&query))
            .map(|(i, _)| i)
            .collect();
        drop(rows);
        let at = self.scroll_offset;
        let target = if forward {
            hits.iter()
                .copied()
                .find(|&r| r > at)
                .or(hits.first().copied())
        } else {
            hits.iter()
                .rev()
                .copied()
                .find(|&r| r < at)
                .or(hits.last().copied())
        };
        match target {
            Some(row) => {
                self.scroll_offset = row.min(self.max_scroll());
                true
            }
            None => false,
        }
    }

    /// The reader's whole text, nothing cut, for `Ctrl+O`: the selected
    /// step's bodies, or the selected turn's prompt and answer.
    pub fn reader_export(&self) -> Option<String> {
        let mut out = String::new();
        let mut section = |label: &str, body: &Option<String>| {
            if let Some(text) = body {
                out.push_str(&format!("── {label} ──\n{}\n\n", readable(text)));
            }
        };
        match self.focused {
            BrowserPane::Detail => {
                let o = self.observations.get(self.selected_observation)?;
                section("input", &o.input);
                section("output", &o.output);
                section("thinking", &o.thinking);
                section(
                    "metadata",
                    &(o.metadata != "{}").then(|| o.metadata.clone()),
                );
            }
            BrowserPane::Turns => {
                let t = self.turns.get(self.selected_turn)?;
                section("prompt", &t.input);
                section("answer", &t.output);
                section("thinking", &t.thinking);
            }
            BrowserPane::Sessions => return None,
        }
        Some(out)
    }

    pub fn select_observation(&mut self, idx: usize) {
        if self.observations.is_empty() {
            return;
        }
        self.selected_observation = idx.min(self.observations.len() - 1);
        self.scroll_offset = 0;
        self.rebuild_detail();
    }

    /// The observations the current view actually draws, in draw order.
    /// Only the tree view hides rows (folded subtrees).
    pub fn visible_rows(&self) -> Vec<usize> {
        match self.detail_view {
            DetailView::Tree => {
                let tree =
                    crate::tracing::store::query::nest_observations(self.observations.clone());
                let rows = crate::tracing::view::tree_rows(&tree, &self.collapsed);
                let indexes: std::collections::HashMap<&str, usize> = self
                    .observations
                    .iter()
                    .enumerate()
                    .map(|(i, o)| (o.id.as_str(), i))
                    .collect();
                rows.iter()
                    .filter_map(|r| indexes.get(r.obs.id.as_str()).copied())
                    .collect()
            }
            _ => (0..self.observations.len()).collect(),
        }
    }

    /// Moves the selection `delta` rows through the *visible* rows, so a
    /// folded subtree is stepped over rather than through.
    pub fn step_observation(&mut self, delta: isize) {
        let rows = self.visible_rows();
        if rows.is_empty() {
            return;
        }
        let at = rows
            .iter()
            .position(|&i| i == self.selected_observation)
            .unwrap_or(0);
        let next = (at as isize + delta).clamp(0, rows.len() as isize - 1) as usize;
        self.select_observation(rows[next]);
    }

    /// Cycles list → tree → timeline → loop → summary. Leaving the tree keeps the fold set
    /// so coming back looks the way it was left; the selection is pulled
    /// back onto a visible row.
    pub fn cycle_detail_view(&mut self) {
        self.detail_view = self.detail_view.next();
        self.zoomed = false;
        self.scroll_offset = 0;
        let rows = self.visible_rows();
        if !rows.is_empty() && !rows.contains(&self.selected_observation) {
            // The selection fell inside a folded subtree. Follow parent ids
            // rather than numeric indexes: chronology and tree order are
            // intentionally different views of the same observations.
            let visible: std::collections::HashSet<usize> = rows.iter().copied().collect();
            let indexes: std::collections::HashMap<&str, usize> = self
                .observations
                .iter()
                .enumerate()
                .map(|(i, o)| (o.id.as_str(), i))
                .collect();
            let mut cursor = self.selected_observation;
            let mut fallback = None;
            let mut visited = std::collections::HashSet::new();
            while visited.insert(cursor) {
                let Some(parent) = self.observations[cursor].parent_id.as_deref() else {
                    break;
                };
                let Some(&parent_idx) = indexes.get(parent) else {
                    break;
                };
                if visible.contains(&parent_idx) {
                    fallback = Some(parent_idx);
                    break;
                }
                cursor = parent_idx;
            }
            self.selected_observation = fallback.unwrap_or(rows[0]);
        }
        self.rebuild_detail();
    }

    /// Folds or unfolds the selected row's subtree (tree view only, and
    /// only where there is a subtree to fold).
    pub fn toggle_collapsed(&mut self) {
        if self.detail_view != DetailView::Tree {
            return;
        }
        let Some(o) = self.observations.get(self.selected_observation) else {
            return;
        };
        let id = o.id.clone();
        let tree = crate::tracing::store::query::nest_observations(self.observations.clone());
        let has_children = crate::tracing::view::tree_rows(&tree, &Default::default())
            .iter()
            .any(|r| r.obs.id == id && r.has_children);
        if !has_children {
            return;
        }
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
    }

    /// Live sessions change under the browser: re-query at most twice a
    /// second to keep newly arriving chats and ongoing turns up to date.
    ///
    /// A store nobody is writing to has nothing to re-read, and the
    /// `trace_changes` feed says so in one indexed `MAX(seq)`: while the
    /// browser is only being navigated, the tick costs that single read
    /// instead of re-listing the sessions and the selected session's
    /// turns.
    pub fn refresh_if_live(&mut self, now: Instant) {
        if now.duration_since(self.last_refresh) < std::time::Duration::from_millis(500) {
            return;
        }
        self.last_refresh = now;
        let filter = self.filter();
        let quiet = {
            let Some(conn) = &self.conn else {
                return;
            };
            match crate::tracing::store::latest_change_seq(conn) {
                // Zero means the feed is empty or predates this store's
                // migration: re-read every tick, as before.
                Ok(seq) if seq > 0 => {
                    let seen = self.last_change_seq == Some(seq);
                    self.last_change_seq = Some(seq);
                    seen
                }
                _ => {
                    self.last_change_seq = None;
                    false
                }
            }
        };
        if quiet {
            // A launch's `session_key` is filled in by an update the feed
            // does not record, so the group sweep still runs on its own
            // interval over a store that is otherwise unchanged.
            self.refresh_groups(false);
            return;
        }
        // a search is a filter on a live list: rerun it, keeping the place
        if let Some(query) = self.search_query.clone() {
            let turn_id = self.turns.get(self.selected_turn).map(|t| t.id.clone());
            let focused = self.focused;
            let obs = self.selected_observation;
            let (view, zoomed, scroll) = (self.detail_view, self.zoomed, self.scroll_offset);
            self.run_search(&query);
            if let Some(id) = turn_id
                && let Some(i) = self.turns.iter().position(|t| t.id == id)
            {
                self.selected_turn = i;
                self.load_observations();
            }
            self.focused = focused;
            self.selected_observation = obs.min(self.observations.len().saturating_sub(1));
            self.detail_view = view;
            self.zoomed = zoomed;
            self.scroll_offset = scroll;
            self.rebuild_detail();
            return;
        }
        let Some(conn) = &self.conn else {
            return;
        };
        let selected_key = self
            .sessions
            .get(self.selected_session)
            .map(|s| s.key.clone());
        let selected_turn_id = self.turns.get(self.selected_turn).map(|t| t.id.clone());
        let selected_obs_id = self
            .observations
            .get(self.selected_observation)
            .map(|o| o.id.clone());
        if let Ok(rows) = crate::tracing::store::query::list_sessions(conn, &filter) {
            self.sessions = rows;
        }
        if self.sessions.is_empty() {
            self.turns.clear();
            self.observations.clear();
            self.rebuild_detail();
            return;
        }
        // If the user is focused on the Sessions list at row 0 (the newest session),
        // keep them at row 0 so newest chats/activity are reflected immediately.
        // If they navigated to an older session (> 0) or are focused on another pane,
        // stay locked to the session they were inspecting.
        let target_idx = if self.focused == BrowserPane::Sessions && self.selected_session == 0 {
            0
        } else if let Some(key) = &selected_key
            && let Some(idx) = self.sessions.iter().position(|s| &s.key == key)
        {
            idx
        } else {
            self.selected_session
                .min(self.sessions.len().saturating_sub(1))
        };
        self.selected_session = target_idx;
        if let Some(s) = self.sessions.get(self.selected_session) {
            let key = &s.key;
            self.turns = crate::tracing::store::query::list_traces(conn, key).unwrap_or_default();
            self.turns.reverse();
            // If the user was viewing the newest turn (0), keep newest turn (0) so live
            // execution streams in real time. Otherwise preserve selected turn id.
            // Reading a turn's steps, or zoomed in, the turn stays put.
            let following = self.focused != BrowserPane::Detail && !self.zoomed;
            let target_turn = if self.selected_turn == 0 && following {
                0
            } else {
                selected_turn_id
                    .and_then(|id| self.turns.iter().position(|t| t.id == id))
                    .unwrap_or(0)
            };
            self.selected_turn = target_turn.min(self.turns.len().saturating_sub(1));
            if let Some(t) = self.turns.get(self.selected_turn) {
                self.observations = crate::tracing::store::query::list_observations(conn, &t.id)
                    .unwrap_or_default();
                self.selected_observation = selected_obs_id
                    .and_then(|id| self.observations.iter().position(|o| o.id == id))
                    .unwrap_or(self.observations.len().saturating_sub(1));
                let keep_scroll = self.scroll_offset;
                self.refresh_scores();
                self.rebuild_detail();
                self.scroll_offset = keep_scroll.min(self.max_scroll());
            } else {
                self.observations.clear();
                self.rebuild_detail();
            }
        }
        // Last: it re-borrows the connection this function holds, and a
        // group that lands one tick late costs nothing.
        self.refresh_groups(false);
    }
}

/// A local (non-agent) text selection being dragged or held over one
/// session's screen. `session_id` (not an index) so a selection can be
/// recognized as stale once its session is removed/replaced/reordered.
#[derive(Debug)]
pub struct ActiveSelection {
    pub session_id: usize,
    pub sel: Selection,
    pub dragging: bool,
}

/// Who owns an in-progress left-button drag, latched at `Down(Left)` so a
/// modifier change mid-drag (e.g. releasing Shift) can't retarget its later
/// Drag/Up events -- see `handle_mouse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragOwner {
    Local,
    Agent,
}

pub struct App {
    pub sessions: Vec<Session>,
    pub selected: usize,
    pub sidebar_section: SidebarSection,
    pub history_sessions: Vec<SessionSummary>,
    pub selected_history: usize,
    pub history_all_projects: bool,
    /// The Project step of a past session, by its id (`#412 build`), read
    /// from the trace store when the History list is filled.
    pub history_steps: std::collections::HashMap<String, String>,
    pub mode: Mode,
    pub should_quit: bool,
    /// Set with `should_quit` by "Restart agent-mux": `main` shuts down as
    /// on quit (sessions saved, then stopped) and runs its own binary
    /// again, which restores them.
    pub restart_requested: bool,
    /// Sessions "Close all sessions" killed: each leaves the list once
    /// its exit is recorded (`handle_pty_exit`), so its trace, loop or
    /// workflow run still finishes the normal way.
    pub closing_sessions: std::collections::HashSet<usize>,
    pub notice: Option<Notice>,
    /// The persona the next launch is started as: set by the New session
    /// dialog's launch, taken by the spawn, which records it on the
    /// launch row (`metadata.agent`).
    pub(crate) launch_agent: Option<String>,
    /// Variables the next launch alone sets (the New session dialog's
    /// Environment, or a restored session's): taken by the spawn.
    pub(crate) launch_env: crate::session_env::Vars,
    /// The `profiles.toml` whose `[env]` tables every spawn reads
    /// (`session_env`); `None` uses `saved_env` (tests, a headless app
    /// without a file).
    pub session_env_file: Option<std::path::PathBuf>,
    /// The saved variables when there is no file to read them from.
    pub saved_env: crate::session_env::SavedEnv,
    /// The work item this process runs a Project step for
    /// (`project::cli::run_flow_in`): every workflow session it starts
    /// records it on its launch row (`metadata.project`).
    pub project_launch: Option<crate::project::ProjectLaunch>,
    /// The work item the next interactive launch is about (a chat on an
    /// item): set around the spawn, which takes it.
    pub(crate) launch_project: Option<crate::project::ProjectLaunch>,
    /// The Library screen as it was when it opened a dialog or an editor:
    /// it comes back when that closes (`App::library_resume`).
    pub(crate) library_return: Option<Box<library::LibraryState>>,
    /// The screen the Markdown viewer opened from: closing it (`q`/`Esc`)
    /// comes back here instead of the Agents list.
    pub(crate) markdown_return: Option<Box<Mode>>,
    pub profiles: Vec<Profile>,
    pub pane_size: (u16, u16), // (rows, cols)
    pub selection: Option<ActiveSelection>,
    pub search: Option<SearchState>,
    /// When false, `copy_to_clipboard`/`paste_into_pane` are no-ops.
    /// Tests that don't specifically exercise the clipboard round-trip set
    /// this to `false` so `cargo test` never touches the real system
    /// clipboard.
    pub clipboard_enabled: bool,
    /// Opens a link clicked in the pane; tests swap in a recorder so
    /// `cargo test` never launches a browser.
    pub link_opener: fn(&str) -> std::io::Result<()>,
    /// Launches the dialog linked to an experiment, by session id, until
    /// the session ends and the run is recorded.
    pub experiment_links:
        std::collections::HashMap<usize, crate::tracing::experiments::ExperimentLink>,
    drag_owner: Option<DragOwner>,
    /// A press on a link in the pane (session id, where, target): the
    /// release on the same cell opens it (`crate::links`).
    link_click: Option<(usize, Pos, String)>,
    /// The pane cell under the pointer (terminal coordinates) and whether
    /// a link is there; recomputed when the pointer moves to another cell.
    hover: Option<((u16, u16), bool)>,
    /// ⌘ is held: seen only while the link key mode is on (`main.rs`).
    cmd_held: bool,
    /// A key other than a modifier was typed over a link: the link key
    /// mode is left until the pointer moves, so typing goes through the
    /// ordinary mode.
    link_keys_suspended: bool,
    /// Where the keys go on the main screen (`docs/keyboard.md`).
    pub focus: Focus,
    /// Whether the terminal reports modifiers (the kitty keyboard protocol
    /// on Unix, always on Windows): decides whether the hints print the
    /// `⌘`/`Ctrl+Shift` chords or their protocol-free forms.
    pub keys_enhanced: bool,
    pub command_overlay: Option<commands::Overlay>,
    pub command_origin: Option<usize>,
    pub command_dispatching: bool,
    pub shortcuts: shortcut_probe::ShortcutState,
    pub shortcut_probe: Option<shortcut_probe::ShortcutProbe>,
    pub footer_controls: std::cell::RefCell<Vec<(ratatui::layout::Rect, crate::keymap::ActionId)>>,
    /// The trace strip under the selected session (`T`).
    pub trace_strip: TraceStrip,
    /// What the strip shows: the selected session's latest turn, read
    /// from the store on the tick when the change feed moved.
    pub strip: Option<crate::tracing::store::query::StripView>,
    /// The launch the strip was last read for.
    strip_launch: Option<String>,
    /// The change-feed sequence the strip was last read at.
    strip_seq: i64,
    strip_refreshed: Option<Instant>,
    /// A read-only connection for the strip, opened on first use.
    strip_conn: Option<rusqlite::Connection>,
    next_id: usize,
    tx: Sender<AppEvent>,
    tracing: Option<crate::tracing::TraceRuntime>,
    /// Where the trace browser reads from; `None` when tracing is off.
    pub trace_db_path: Option<std::path::PathBuf>,
    /// agent-mux feeds ai-memory from the trace store for the launches it
    /// can (`memory::feed`). Off in an App built by a test; `main` turns
    /// it on.
    pub memory_feed: bool,
    /// Where active sessions are saved and restored from. None (an App
    /// built by a test) saves nothing: `main` sets the user's file
    /// (`persistence::sessions_file_path`), so a test that launches a
    /// session never overwrites `~/.agent-mux/sessions.json`.
    pub sessions_file: Option<std::path::PathBuf>,
    /// Optional override for Claude's storage directory (defaults to ~/.claude).
    pub claude_dir: Option<std::path::PathBuf>,
    /// Optional override for Antigravity's brain directory (defaults to ~/.gemini/antigravity-cli/brain).
    pub antigravity_dir: Option<std::path::PathBuf>,
    /// Whether the sidebar is currently hidden (full-screen harness).
    pub sidebar_hidden: bool,
    /// Loop and workflow headers folded away in the Active sidebar, by
    /// `tree::GroupRef::key`. Keyed by the parent rather than by a session
    /// index, so a fold survives sessions coming and going.
    pub collapsed_groups: std::collections::HashSet<String>,
    /// Folded headings and agent rows in the Agents list.
    pub collapsed_agents: std::collections::HashSet<String>,
    /// Overall terminal dimensions (rows, cols).
    pub terminal_size: (u16, u16),
    /// The sidebar's width the operator chose (`ui::SIDEBAR_WIDTH` until
    /// they resize it); [`App::sidebar_cols`] is what the screen gets.
    pub sidebar_width: u16,
    /// True while the divider is being dragged with the mouse.
    pub sidebar_drag: bool,
    /// The pointer is over the divider: it is drawn lit, with its hint.
    pub sidebar_hover: bool,
    /// History's height in the sidebar, borders included, when the
    /// operator chose one; `None` is the automatic height.
    pub history_rows: Option<u16>,
    /// The divider between the Agents list and History is being dragged.
    pub history_drag: bool,
    /// The pointer is over that divider.
    pub history_hover: bool,
    /// Where the chosen width is kept between runs; `None` (tests) keeps
    /// it in memory only.
    pub ui_state_file: Option<std::path::PathBuf>,
    /// Skill packages, loaded at startup and rescanned when the Skills
    /// view opens; `launch_skill` resolves ids against this list.
    pub skills: Vec<crate::skill::SkillDefinition>,
    /// Packages with `hidden = true`: workflow step skills and the
    /// planner. Installed and launched by workflows, never listed in the
    /// Agents sidebar.
    pub hidden_skills: Vec<crate::skill::SkillDefinition>,
    /// Where packages are installed for a harness; `None` is the real home.
    /// Tests point this at a temporary directory.
    pub skill_install_home: Option<std::path::PathBuf>,
    /// Where user packages are read from; `None` is `~/.agent-mux/skills`.
    pub skills_dir: Option<std::path::PathBuf>,
    /// Selected row of the Agents sidebar section (index into `skills`).
    pub selected_agent: usize,
    /// Persona agents the Agents list shows (`agents_list`).
    pub personas: Vec<String>,
    /// Agents with a task and no schedule: run when you start them.
    pub task_agents: Vec<String>,

    /// A heading, harness, persona, or run row under the Agents cursor.
    pub agent_focus: Option<agents_list::AgentFocus>,
    /// The Agents list scrolled by the wheel: its first line, kept while
    /// the cursor stays where it was (`agents_list::AgentsScroll`).
    pub agents_scroll: Option<agents_list::AgentsScroll>,
    /// The section the Agents cursor was in when Tab went to History.
    pub list_section: SidebarSection,
    /// Last managed package inspected in the Skills workbench.
    skill_workbench: Option<SkillWorkbenchBookmark>,
    /// `[agents]`: whether launches get briefing snapshots and MCP.
    pub agents: crate::config::AgentsSettings,
    /// Antigravity keeps its MCP servers in a global file, so agent-mux
    /// writes the entry once per run rather than on every launch.
    agy_mcp_checked: bool,
    /// The Grok counterpart of `agy_mcp_checked`.
    grok_mcp_checked: bool,
    cursor_mcp_checked: bool,
    /// Whether a launch bypasses the harness's approval prompts when the
    /// profile does not say. From `bypass_approvals` in profiles.toml.
    pub bypass_approvals_default: bool,
    /// Where briefing snapshots are written; `None` is the runtime
    /// directory (`AGENT_MUX_RUNTIME_DIR` or `~/.agent-mux/snapshots`).
    pub runtime_dir: Option<std::path::PathBuf>,
    /// Cached briefing for the active Agents preview (if capable of trace.read).
    pub cached_briefing: Option<crate::tracing::analysis::Briefing>,
    /// The recap the selected harness row shows (`harness_recap`).
    pub harness_recap: harness_recap::RecapState,
    /// Instant when the briefing was last successfully refreshed.
    pub cached_briefing_as_of: Option<Instant>,
    /// Most recent warning / error from briefing refresh, if any.
    pub cached_briefing_warning: Option<String>,
    /// Monotonically increasing revision counter for briefing queries.
    pub briefing_revision: u64,
    /// Whether an asynchronous briefing query is currently in flight.
    pub briefing_pending: bool,
    /// Timestamp of the last refresh trigger.
    pub last_briefing_refresh: Option<Instant>,
    /// Persistent identifier for this mux run instance.
    pub app_run_id: String,
    /// Revision counter for published live snapshots.
    pub live_snapshot_revision: u64,
    /// Instant of the last published live snapshot.
    pub last_snapshot_published: Option<Instant>,
    /// The Loop Engineering registry (`~/.agent-mux/loops.json`).
    pub loop_registry: crate::loops::registry::Registry,
    /// Where the registry is saved (tests override).
    pub loops_file: Option<std::path::PathBuf>,
    /// `[loops]` resolved.
    pub loops: crate::config::LoopRunnerSettings,
    pub selected_loop: usize,
    /// Loop runs currently live, by session id.
    pub live_loop_runs: Vec<loops::LiveLoopRun>,
    /// Preview cards per loop id, refreshed while the section is visible.
    pub loop_cards: std::collections::HashMap<String, loops::LoopCard>,
    pub last_loop_card_refresh: Option<Instant>,
    pub last_schedule_pass: Option<Instant>,
    /// The scheduler skips its passes until `load_loop_registry` ran.
    pub loops_loaded: bool,
    /// Readiness audits cached per workspace.
    pub loop_audits: loops::AuditCache,
    /// The configuration file that was accepted, for the About overlay.
    pub config_path: Option<std::path::PathBuf>,
    /// The configuration library root (`assets::root()` unless a test
    /// overrides it).
    pub library_root: Option<std::path::PathBuf>,
    /// `editor` from the settings; `$VISUAL`/`$EDITOR`/`vi` otherwise.
    pub editor: Option<String>,
    /// An editor the main loop must run before the next frame.
    pub editor_request: Option<EditorRequest>,
    /// Workflow runs with sessions in flight.
    pub live_workflow_runs: Vec<workflows::LiveWorkflowRun>,
    /// Finished runs since startup, newest first (the store has the rows).
    pub recent_workflow_runs: Vec<workflows::RecentWorkflowRun>,
    pub workflows: crate::config::WorkflowSettings,
    pub last_workflow_pass: Option<Instant>,
    /// Planner sessions in flight and the documents they produced.
    pub live_workflow_plans: Vec<workflows::LivePlan>,
    pub planned_workflows: Vec<workflows::PlannedWorkflow>,
    /// The Workflows section's list and selection.
    pub workflow_list: Vec<crate::workflows::library::Entry>,
    /// Index into `workflow_rows()`.
    pub selected_workflow: usize,
    /// The row the selection is on, so it survives the lists changing.
    pub workflow_anchor: Option<workflows::WorkflowRow>,
    /// Inbox items the user dismissed this session (`run:<id>`).
    pub inbox_dismissed: std::collections::HashSet<String>,
    /// `[factory]` resolved.
    pub factory: crate::config::FactorySettings,
    /// The binary factory processes start from; `None` is this one.
    /// Tests point it at a script.
    pub factory_exe: Option<std::path::PathBuf>,
    /// The repository the Factory screen and the label poll use in place
    /// of the selected session's folder and the launch directory.
    pub factory_workspace_override: Option<std::path::PathBuf>,
    pub last_factory_poll: Option<Instant>,
    /// The Factory screen as it was when it opened an item's run.
    pub(crate) factory_return: Option<Box<factory::FactoryView>>,
    /// The Project screen a run was opened from, kept to return to.
    pub(crate) project_return: Option<Box<project::ProjectView>>,
    pub last_factory_needs: Option<Instant>,
    /// Items of cached Projects that wait on the operator.
    pub project_needs: usize,
    /// The binary a Project step is started from; `None` is this one.
    pub project_exe: Option<std::path::PathBuf>,
    /// The `gh` the Project screens run; `None` is `gh` on `PATH`.
    pub project_gh: Option<String>,
    /// The folder the Project screens open on in place of the selected
    /// session's.
    pub project_dir_override: Option<std::path::PathBuf>,
    /// Work items and brain notes waiting on the operator, as last counted.
    pub factory_needs: usize,
    /// Unix domain socket path for inter-agent bus control (`WakeSession`, `SpawnWorker`).
    pub bus_control_sock: Option<std::path::PathBuf>,
    bus_control_guard: Option<crate::bus::control::ControlListenerGuard>,
    /// Bus wake prompts queued until their target session is `Idle`.
    pub pending_bus_wakes: Vec<PendingWake>,
    /// Wakes whose text is in a session's input box and whose Enter is due:
    /// (launch id as queued, when to press it). See [`WAKE_SUBMIT_DELAY`].
    pub pending_wake_submits: Vec<(String, Instant)>,
    /// When the swarm dispatcher last looked (`swarm_engine`).
    pub last_swarm_engine_pass: Option<Instant>,
    /// `swarm_engine::swarm_catalog_facts`' cache: (workspace, read at,
    /// facts).
    pub(crate) swarm_catalog_cache: std::cell::RefCell<
        Option<(
            std::path::PathBuf,
            Instant,
            crate::bus::swarm::plan::CheckEnv,
        )>,
    >,
    /// How long a ready task stays offered to the coordinator before the
    /// dispatcher starts it ([`crate::bus::swarm::engine::DISPATCH_GRACE_NS`];
    /// `[swarm] dispatch_grace_s`, shorter in tests).
    pub swarm_dispatch_grace_ns: i64,
    /// When it last checked for swarms whose TUI is gone.
    pub last_swarm_adopt_check: Option<Instant>,
    /// What the swarms this TUI dispatches need from the operator, for the
    /// Agents sidebar and the status bar (`swarm_board::needs_for`).
    pub swarm_needs: usize,
    /// The newest swarm that needs the operator (`⚑ swarm needs you` opens
    /// the Swarm screen on it).
    pub swarm_needs_first: Option<String>,
}

/// A bus wake waiting for its session to turn idle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingWake {
    pub launch_id: String,
    pub prompt: String,
    pub queued_at: Instant,
}

/// How long a wake's text sits in the session's input box before its Enter
/// is written, as a write of its own (flushed on the next tick, so 150 to
/// 400 ms in practice).
///
/// Probed 2026-11-02 with a 114-byte prompt written to an idle TUI:
/// Claude Code 2.1.316 and Codex 0.166.0 take one `text\r` burst over about
/// 100 bytes as a paste, so the `\r` becomes part of the text and nothing is
/// submitted (the prompt stays in the input box). The same text as a
/// bracketed paste, or typed, followed by a separate `\r` 150 ms later,
/// submits on all four of Claude Code, Codex, OpenCode 2.0.32 and agy 1.4.12.
pub const WAKE_SUBMIT_DELAY: std::time::Duration = std::time::Duration::from_millis(150);

/// A queued wake not delivered within this long (its session kept working,
/// or waited on a prompt in its terminal) is dropped rather than typed in
/// late; the message it announced stays unread on the bus.
pub const WAKE_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);

impl App {
    pub fn new(
        profiles: Vec<Profile>,
        tracing: Option<crate::tracing::TraceRuntime>,
        tx: Sender<AppEvent>,
    ) -> App {
        let app_run_id = tracing
            .as_ref()
            .map(|rt| rt.run_id().to_string())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let trace_db_path = tracing.as_ref().map(|rt| rt.db_path().to_path_buf());
        let cur_dir = std::env::current_dir().ok();
        let mut history_sessions =
            history::discover_all(&history::HistoryDirs::from_env(), cur_dir.as_deref(), false);
        if history_sessions.is_empty() {
            history_sessions =
                history::discover_all(&history::HistoryDirs::from_env(), cur_dir.as_deref(), true);
        }
        let (skills, _) = crate::skill::load_skills(None);
        let (hidden_skills, skills): (Vec<_>, Vec<_>) = skills.into_iter().partition(|s| s.hidden);
        crate::skill::launch::sweep_briefings(
            &crate::tracing::analysis::default_snapshot_dir(),
            std::time::Duration::from_secs(24 * 3600),
        );
        let mut app = App {
            sessions: Vec::new(),
            selected: 0,
            sidebar_section: SidebarSection::Active,
            history_sessions,
            selected_history: 0,
            history_all_projects: false,
            history_steps: std::collections::HashMap::new(),
            mode: Mode::Main,
            should_quit: false,
            restart_requested: false,
            closing_sessions: std::collections::HashSet::new(),
            notice: None,
            launch_agent: None,
            launch_env: Default::default(),
            session_env_file: None,
            saved_env: Default::default(),
            launch_project: None,
            project_launch: None,
            library_return: None,
            markdown_return: None,
            profiles,
            pane_size: (24, 80),
            selection: None,
            search: None,
            clipboard_enabled: true,
            drag_owner: None,
            link_click: None,
            hover: None,
            cmd_held: false,
            link_keys_suspended: false,
            link_opener: crate::links::open,
            focus: Focus::List,
            keys_enhanced: cfg!(windows),
            command_overlay: None,
            command_origin: None,
            command_dispatching: false,
            shortcuts: shortcut_probe::ShortcutState::default(),
            shortcut_probe: None,
            footer_controls: std::cell::RefCell::new(Vec::new()),
            trace_strip: TraceStrip::Off,
            strip: None,
            strip_launch: None,
            strip_seq: 0,
            strip_refreshed: None,
            strip_conn: None,
            next_id: 0,
            experiment_links: std::collections::HashMap::new(),
            tx,
            tracing,
            trace_db_path,
            memory_feed: false,
            sessions_file: None,
            claude_dir: None,
            antigravity_dir: None,
            sidebar_hidden: false,
            collapsed_groups: std::collections::HashSet::new(),
            collapsed_agents: std::collections::HashSet::new(),
            terminal_size: (27, 112),
            sidebar_width: ui::SIDEBAR_WIDTH,
            sidebar_drag: false,
            sidebar_hover: false,
            history_rows: None,
            history_drag: false,
            history_hover: false,
            ui_state_file: None,
            skills,
            hidden_skills,
            skill_install_home: None,
            skills_dir: None,
            selected_agent: 0,
            personas: Vec::new(),
            task_agents: Vec::new(),

            agent_focus: None,
            agents_scroll: None,
            list_section: SidebarSection::Active,
            skill_workbench: None,
            agents: crate::config::AgentsSettings::default(),
            agy_mcp_checked: false,
            grok_mcp_checked: false,
            cursor_mcp_checked: false,
            bypass_approvals_default: DEFAULT_BYPASS_APPROVALS,
            runtime_dir: None,
            cached_briefing: None,
            harness_recap: Default::default(),
            cached_briefing_as_of: None,
            cached_briefing_warning: None,
            briefing_revision: 0,
            briefing_pending: false,
            last_briefing_refresh: None,
            app_run_id,
            live_snapshot_revision: 0,
            last_snapshot_published: None,
            loop_registry: crate::loops::registry::Registry::default(),
            loops_file: None,
            loops: crate::config::LoopRunnerSettings::default(),
            selected_loop: 0,
            live_loop_runs: Vec::new(),
            loop_cards: std::collections::HashMap::new(),
            last_loop_card_refresh: None,
            last_schedule_pass: None,
            loops_loaded: false,
            loop_audits: std::collections::HashMap::new(),
            config_path: None,
            library_root: None,
            editor: None,
            editor_request: None,
            live_workflow_runs: Vec::new(),
            recent_workflow_runs: Vec::new(),
            workflows: crate::config::WorkflowSettings::default(),
            last_workflow_pass: None,
            live_workflow_plans: Vec::new(),
            planned_workflows: Vec::new(),
            workflow_list: Vec::new(),
            selected_workflow: 0,
            workflow_anchor: None,
            inbox_dismissed: Default::default(),
            factory: Default::default(),
            factory_exe: None,
            factory_workspace_override: None,
            last_factory_poll: None,
            factory_return: None,
            project_return: None,
            last_factory_needs: None,
            project_needs: 0,
            project_exe: None,
            project_gh: None,
            project_dir_override: None,
            factory_needs: 0,
            bus_control_sock: None,
            bus_control_guard: None,
            pending_bus_wakes: Vec::new(),
            pending_wake_submits: Vec::new(),
            last_swarm_engine_pass: None,
            swarm_catalog_cache: std::cell::RefCell::new(None),
            swarm_dispatch_grace_ns: crate::bus::swarm::engine::DISPATCH_GRACE_NS,
            last_swarm_adopt_check: None,
            swarm_needs: 0,
            swarm_needs_first: None,
        };
        if let Some(sock_dir) = app.trace_db_path.as_deref().and_then(|p| p.parent()) {
            let sock = sock_dir.join("bus.sock");
            app.start_bus_listener(sock);
        }
        // the Agents list shows flows and personas from the start
        app.workflow_list = app.workflow_entries();
        app.reload_personas();
        app
    }

    /// Binds a Unix domain control socket for inter-agent bus operations
    /// (`WakeSession` and `SpawnWorker`) and passes `AGENT_MUX_CONTROL_SOCK`
    /// to every child session spawned afterwards.
    pub fn start_bus_listener(&mut self, path: std::path::PathBuf) {
        if let Some(guard) = crate::bus::control::spawn_listener(path.clone(), self.tx.clone()) {
            self.bus_control_sock = Some(path);
            self.bus_control_guard = Some(guard);
        }
    }

    /// Rescans the user skill directory and the compiled-in packages,
    /// keeping the Agents selection on the same id when it still exists.
    pub fn reload_skills(&mut self) {
        let keep = self.selected_agent().map(|s| s.id.clone());
        let (skills, _) = crate::skill::load_skills(self.skills_dir.as_deref());
        let (hidden, skills): (Vec<_>, Vec<_>) = skills.into_iter().partition(|s| s.hidden);
        self.hidden_skills = hidden;
        self.skills = skills;
        self.selected_agent = keep
            .and_then(|id| self.skills.iter().position(|s| s.id == id))
            .unwrap_or_else(|| self.selected_agent.min(self.skills.len().saturating_sub(1)));
        self.reload_personas();
        self.reload_workflow_list();
    }

    /// The package selected in the Agents sidebar section, if any.
    pub fn selected_agent(&self) -> Option<&crate::skill::SkillDefinition> {
        self.skills.get(self.selected_agent)
    }

    /// The Library's skill launch: the SkillLauncher dialog (workspace
    /// choice, as before) for the skill at `idx`, preset to `harness`.
    /// A running skill attaches instead, as `OpenSkillLauncher` does.
    pub fn open_skill_launcher_on(&mut self, idx: usize, harness: crate::harness::Harness) {
        let Some(skill) = self.skills.get(idx).cloned() else {
            return;
        };
        self.selected_agent = idx;
        if let Some(session) = self.running_skill_session(&skill.id) {
            self.attach_to_session(session);
            return;
        }
        let mut state =
            SkillLauncherState::for_skill_in_workspace(&skill, self.skill_launcher_workspace());
        if let Some(pos) = state.harnesses.iter().position(|h| *h == harness) {
            state.selected = pos;
        }
        self.mode = Mode::SkillLauncher(state);
    }

    fn skill_launcher_workspace(&self) -> String {
        if let Some(s) = self.sessions.get(self.selected) {
            return s.dir.to_string_lossy().into_owned();
        }
        if let Some(dir) = self.profiles.iter().find_map(|p| p.default_dir.clone()) {
            return dir;
        }
        std::env::current_dir()
            .map(|cwd| cwd.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".into())
    }

    /// `AI_MEMORY_CAPTURE_OWNER` for a launch whose capture agent-mux takes
    /// over (`memory::feed`): relayed from the trace store, or, for a loop
    /// or workflow run, kept out of ai-memory. Nothing when the feed is off,
    /// ai-memory is not wired for the harness, or the store does not get the
    /// launch's prompts and tool calls.
    fn memory_feed_env(
        &self,
        plan: &crate::tracing::LaunchPlan,
        profile: &Profile,
        is_loop: bool,
    ) -> Vec<(String, String)> {
        use crate::harness::Harness;
        use crate::memory::feed;
        if !self.memory_feed {
            return Vec::new();
        }
        let Some(harness) = Harness::detect(&profile.command) else {
            return Vec::new();
        };
        let home = crate::memory::home();
        let complete = is_loop
            || match harness {
                Harness::Claude => plan.hooks_capture_content(),
                Harness::Codex => {
                    plan.full_content()
                        && crate::tracing::hooks::install::codex_status(&home, None).installed
                }
                // Cursor: ai-memory's own hooks in `~/.cursor/hooks.json`
                // capture the session; nothing is relayed
                Harness::Antigravity
                | Harness::OpenCode
                | Harness::Grok
                | Harness::Pi
                | Harness::Muse
                | Harness::Cursor => false,
            };
        if !feed::should_own(&home, harness, complete) {
            return Vec::new();
        }
        let how = if is_loop {
            feed::Ownership::Suppress
        } else {
            feed::Ownership::Relay
        };
        match feed::own(&self.library_root(), &plan.launch_id, how) {
            Ok(()) => vec![(feed::ENV_OWNER.into(), feed::OWNER.into())],
            Err(_) => Vec::new(),
        }
    }

    /// `skill_home` for the Library screen's install-state column.
    pub fn skill_home_for_library(&self) -> std::path::PathBuf {
        self.skill_home()
    }

    /// The home whose harness skill directories receive installs.
    fn skill_home(&self) -> std::path::PathBuf {
        self.skill_install_home
            .clone()
            .unwrap_or_else(crate::skill::install::home_dir)
    }

    /// A package by id, listed or hidden.
    pub fn find_skill(&self, id: &str) -> Option<&crate::skill::SkillDefinition> {
        self.skills
            .iter()
            .chain(self.hidden_skills.iter())
            .find(|s| s.id == id)
    }

    /// Index of the live session running `skill_id`. Skills are singletons:
    /// one non-exited session per skill id, whatever harness it runs on.
    pub fn running_skill_session(&self, skill_id: &str) -> Option<usize> {
        let now = Instant::now();
        self.sessions.iter().position(|s| {
            s.skill_id.as_deref() == Some(skill_id) && !matches!(s.status(now), Status::Exited(_))
        })
    }

    /// Harness the live session for `skill_id` runs on, if any.
    pub fn running_skill_harness(&self, skill_id: &str) -> Option<crate::harness::Harness> {
        self.running_skill_session(skill_id)
            .and_then(|idx| self.sessions.get(idx))
            .and_then(|s| crate::harness::Harness::detect(&s.profile.command))
    }

    /// Selects session `idx` and gives the pane the keyboard.
    fn attach_to_session(&mut self, idx: usize) {
        self.reveal_session(idx);
    }

    /// Gives the pane the keyboard. With no session to type into the
    /// focus stays in the list.
    pub fn focus_pane(&mut self) {
        let Some(s) = self.sessions.get_mut(self.selected) else {
            self.focus = Focus::List;
            return;
        };
        s.tracker.on_attach();
        self.focus = Focus::Pane;
    }

    /// Gives the list the keyboard.
    pub fn focus_list(&mut self) {
        self.focus = Focus::List;
    }

    /// `⌘E` / `Ctrl+Shift+E` / `F2`: list ⇄ pane.
    pub fn toggle_focus(&mut self) {
        match self.focus {
            Focus::Pane => self.focus_list(),
            Focus::List => self.focus_pane(),
        }
    }

    /// The keyboard is in the list of the main screen.
    pub fn list_focused(&self) -> bool {
        matches!(self.mode, Mode::Main) && self.focus == Focus::List
    }

    /// Where the keys go when agent-mux starts: the pane when there is a
    /// session to type into, else the list.
    pub fn focus_start(&mut self) {
        if self.sessions.is_empty() {
            self.focus = Focus::List;
        } else {
            self.selected = self.selected.min(self.sessions.len() - 1);
            self.sidebar_section = SidebarSection::Active;
            self.focus_pane();
        }
    }

    /// The first start after the attach mode went away says so, once: a
    /// marker file next to the saved sessions remembers it.
    pub fn show_focus_notice_once(&mut self) {
        let Some(marker) = crate::persistence::sessions_file_path()
            .and_then(|p| p.parent().map(|d| d.join("focus-notice-shown")))
        else {
            return;
        };
        if marker.exists() {
            return;
        }
        self.notice = Some(Notice::info(
            "Type straight into the session. F1 opens Commands; Focus Agents moves the keyboard to the list.",
        ));
        let _ = std::fs::write(marker, "");
    }

    /// The pane shows the selected session (not a card for the row under
    /// the list cursor), so a click in it may take the keyboard.
    fn pane_shows_session(&self) -> bool {
        if self.sessions.get(self.selected).is_none() {
            return false;
        }
        self.focus == Focus::Pane
            || self.sidebar_hidden
            || (self.sidebar_section == SidebarSection::Active
                && matches!(self.agent_row(), Some(agents_list::AgentKind::Session(_))))
    }

    /// A paste from the host terminal (`⌘V`, `Ctrl+Shift+V`, middle click)
    /// is typing: it lands in the pane and the pane takes the keyboard.
    pub fn handle_paste(&mut self, text: &str) {
        if self.shortcut_probe.is_some() {
            return;
        }
        if let Some(overlay) = &mut self.command_overlay {
            if let commands::Overlay::Commands(menu) = overlay {
                menu.query.extend(text.chars().filter(|c| !c.is_control()));
                menu.selected = 0;
            }
            return;
        }
        if let Some(search) = &mut self.search {
            search
                .query
                .extend(text.chars().filter(|c| !c.is_control()));
            self.rerun_search();
            return;
        }
        if let Mode::Markdown(view) = &mut self.mode {
            view.paste(text);
            return;
        }
        if let Mode::SessionRun(view) = &self.mode {
            // the terminal has the keyboard: the paste is the session's
            if view.pane_focused
                && let Some(s) = self.sessions.get_mut(self.selected)
            {
                let bytes = paste_bytes(text, s.parser.screen().bracketed_paste());
                let _ = s.write_bytes(&bytes);
            }
            return;
        }
        if let Mode::Library(view) = &mut self.mode {
            if view.pane_focused {
                // the terminal has the keyboard: the paste is the session's
                if let Some(s) = self.sessions.get_mut(self.selected) {
                    let bytes = paste_bytes(text, s.parser.screen().bracketed_paste());
                    let _ = s.write_bytes(&bytes);
                }
            } else if view.filtering {
                view.filter.extend(text.chars().filter(|c| !c.is_control()));
                view.cursor = 0;
                view.anchor = None;
            }
            return;
        }
        if let Mode::Swarm(view) = &mut self.mode {
            if !view.pane_focused {
                view.paste(text);
                return;
            }
            // the pane has the keyboard: the paste is the session's
            if let Some(s) = self.sessions.get_mut(self.selected) {
                let bytes = paste_bytes(text, s.parser.screen().bracketed_paste());
                let _ = s.write_bytes(&bytes);
            }
            return;
        }
        if !matches!(self.mode, Mode::Main) {
            return;
        }
        if self.focus == Focus::List {
            self.focus_pane();
        }
        if self.focus != Focus::Pane {
            return;
        }
        let Some(s) = self.sessions.get(self.selected) else {
            return;
        };
        let bytes = paste_bytes(text, s.parser.screen().bracketed_paste());
        self.snap_selected_to_live();
        self.forward_bytes(&bytes);
    }

    /// The sidebar's columns on this screen: the chosen width, cut so a
    /// wide choice still leaves `ui::MAIN_MIN` columns to the main pane
    /// (never below the default width, which every screen had before).
    pub fn sidebar_cols(&self) -> u16 {
        let room = self
            .terminal_size
            .1
            .saturating_sub(ui::MAIN_MIN)
            .max(ui::SIDEBAR_WIDTH);
        self.sidebar_width.min(room)
    }

    /// The sidebar's columns, 0 when it is hidden.
    fn side_w(&self) -> u16 {
        if self.sidebar_hidden {
            0
        } else {
            self.sidebar_cols()
        }
    }

    /// Whether this screen draws the sidebar (the Agents list, or a tree
    /// in its place), so its divider can be dragged.
    pub fn sidebar_shown(&self) -> bool {
        match &self.mode {
            Mode::Library(_) | Mode::Swarm(_) | Mode::SessionRun(_) | Mode::Run(_) => true,
            Mode::Main => !self.sidebar_hidden,
            Mode::TraceBrowser(b) => b.with_sidebar && !self.sidebar_hidden,
            _ => false,
        }
    }

    /// Makes the sidebar `width` columns wide, within what the screen
    /// holds, and gives the main pane the rest.
    pub fn set_sidebar_width(&mut self, width: u16) {
        let width = ui::clamp_sidebar_width(width, self.terminal_size.1);
        if width == self.sidebar_width {
            return;
        }
        self.sidebar_width = width;
        self.recompute_pane_size();
    }

    /// The sidebar wider (`by > 0`) or narrower, and the width saved.
    pub fn resize_sidebar(&mut self, by: i16) {
        let now = self.sidebar_cols() as i16;
        self.set_sidebar_width((now + by).max(0) as u16);
        self.save_ui_state();
        self.notice = Some(Notice::info(format!(
            "sidebar {} columns wide",
            self.sidebar_width
        )));
    }

    /// The sidebar back to its default width.
    pub fn reset_sidebar_width(&mut self) {
        self.set_sidebar_width(ui::SIDEBAR_WIDTH);
        self.save_ui_state();
    }

    /// The sidebar is the Agents list over History here (not a tree of
    /// another screen), so the divider between the two can be moved.
    pub fn history_shown(&self) -> bool {
        match &self.mode {
            Mode::Main => !self.sidebar_hidden,
            Mode::TraceBrowser(b) => b.with_sidebar && !self.sidebar_hidden,
            _ => false,
        }
    }

    /// The Agents list's and History's rectangles as the frame draws them.
    fn sidebar_split(&self) -> (ratatui::layout::Rect, ratatui::layout::Rect) {
        ui::sidebar_areas_h(
            self.terminal_size.0,
            self.history_sessions.len(),
            self.sidebar_cols(),
            self.history_rows,
        )
    }

    /// History's height now, borders included.
    pub fn history_height(&self) -> u16 {
        self.sidebar_split().1.height
    }

    /// Makes History `rows` tall (borders included), within what the
    /// sidebar holds; the Agents list takes the rest.
    pub fn set_history_rows(&mut self, rows: u16) {
        let side = self.terminal_size.0.saturating_sub(1);
        self.history_rows = Some(ui::clamp_history_rows(rows, side));
    }

    /// History taller (`by > 0`) or shorter, and the height saved.
    pub fn resize_history(&mut self, by: i16) {
        let now = self.history_height() as i16;
        self.set_history_rows((now + by).max(0) as u16);
        self.save_ui_state();
        self.notice = Some(Notice::info(format!(
            "History {} rows tall",
            self.history_height()
        )));
    }

    /// History back to its automatic height.
    pub fn reset_history_height(&mut self) {
        self.history_rows = None;
        self.save_ui_state();
    }

    /// Reads the saved width from `ui_state_file`.
    pub fn load_ui_state(&mut self) {
        let Some(path) = &self.ui_state_file else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let state = serde_json::from_str::<serde_json::Value>(&text).ok();
        let number = |key: &str| {
            state
                .as_ref()
                .and_then(|v| v.get(key).and_then(|w| w.as_u64()))
        };
        if let Some(rows) = number("history_rows") {
            // fitted to the screen when it is drawn, as the width is
            self.history_rows = Some((rows.min(1000) as u16).max(ui::HISTORY_MIN));
        }
        if let Some(w) = number("sidebar_width") {
            // kept as chosen: `sidebar_cols` fits it to the screen, whose
            // size is not known yet
            self.sidebar_width = (w.min(1000) as u16).max(ui::SIDEBAR_MIN);
            self.recompute_pane_size();
        }
    }

    fn save_ui_state(&self) {
        let Some(path) = &self.ui_state_file else {
            return;
        };
        let history = self
            .history_rows
            .map(|rows| format!(",\n  \"history_rows\": {rows}"))
            .unwrap_or_default();
        let text = format!(
            "{{\n  \"sidebar_width\": {}{history}\n}}\n",
            self.sidebar_width
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }

    /// A press, a drag or a release on the divider between the sidebar
    /// and the main pane; true when the event was the divider's.
    fn sidebar_divider_mouse(&mut self, ev: &MouseEvent) -> bool {
        if self.history_drag {
            match ev.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    // the pointer is on History's top border
                    let side = self.terminal_size.0.saturating_sub(1);
                    self.set_history_rows(side.saturating_sub(ev.row));
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    self.history_drag = false;
                    self.save_ui_state();
                }
                _ => {}
            }
            return true;
        }
        if self.sidebar_drag {
            match ev.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    // the pointer is on the sidebar's last column
                    self.set_sidebar_width(ev.column.saturating_add(1));
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    self.sidebar_drag = false;
                    self.save_ui_state();
                }
                _ => {}
            }
            return true;
        }
        // the sidebar's right border and the pane's left border, above
        // the status bar
        let w = self.sidebar_cols();
        let on_divider = self.sidebar_shown()
            && (ev.column + 1 == w || ev.column == w)
            && ev.row + 1 < self.terminal_size.0;
        // the Agents list's bottom border and History's top border, left
        // of the other divider
        let on_history = !on_divider && self.history_shown() && ev.column + 1 < w && {
            let history = self.sidebar_split().1;
            history.height > 0 && (ev.row == history.y || ev.row + 1 == history.y)
        };
        if ev.kind == MouseEventKind::Moved {
            // lit while the pointer is on it; the move still reaches the
            // screen under it
            self.sidebar_hover = on_divider;
            self.history_hover = on_history;
            return false;
        }
        if ev.kind == MouseEventKind::Down(MouseButton::Left) {
            // a press says where the pointer is as well as a move does
            self.sidebar_hover = on_divider;
            self.history_hover = on_history;
            if on_divider {
                self.sidebar_drag = true;
                return true;
            }
            if on_history {
                self.history_drag = true;
                return true;
            }
        }
        false
    }

    /// Toggles the sidebar visibility, expanding or contracting the harness.
    pub fn toggle_sidebar(&mut self) {
        self.sidebar_hidden = !self.sidebar_hidden;
        if self.sidebar_hidden {
            self.sidebar_section = SidebarSection::Active;
            self.focus = Focus::Pane;
        }
        self.recompute_pane_size();
    }

    /// Sets the terminal dimensions and updates the pane size accordingly.
    pub fn set_terminal_size(&mut self, rows: u16, cols: u16) {
        self.terminal_size = (rows, cols);
        self.recompute_pane_size();
    }

    /// The pane's inner size from the terminal size, the sidebar and the
    /// trace strip, which takes its rows from the bottom of the pane.
    fn recompute_pane_size(&mut self) {
        let (rows, cols) = self.terminal_size;
        let (pane_rows, pane_cols) =
            ui::main_pane_inner_dims(ratatui::layout::Rect::new(0, 0, cols, rows), self.side_w());
        let pane_rows = pane_rows.saturating_sub(self.strip_rows()).max(1);
        self.set_pane_size(pane_rows, pane_cols);
    }

    /// Rows the trace strip takes from the pane: none without a session
    /// to describe.
    pub fn strip_rows(&self) -> u16 {
        if self.sessions.get(self.selected).is_none() {
            return 0;
        }
        self.trace_strip.rows()
    }

    /// The Trace Browser on the selected session's folder.
    pub fn open_trace_browser(&mut self) {
        let cur_dir = self
            .sessions
            .get(self.selected)
            .map(|s| s.dir.clone())
            .or_else(|| std::env::current_dir().ok());
        let langfuse = self.tracing.as_ref().and_then(|rt| rt.langfuse().cloned());
        self.mode = Mode::TraceBrowser(Box::new(
            TraceBrowserState::new(self.trace_db_path.as_deref(), cur_dir.as_deref())
                .with_langfuse(langfuse),
        ));
    }

    /// `T`: off → line → rows → the browser (which leaves the strip off).
    /// With no session under the cursor there is nothing to strip, and
    /// `T` opens the browser at once.
    pub fn cycle_trace_strip(&mut self) {
        if self.sessions.get(self.selected).is_none() {
            self.open_trace_browser();
            return;
        }
        match self.trace_strip {
            TraceStrip::Rows => {
                self.trace_strip = TraceStrip::Off;
                self.recompute_pane_size();
                self.open_trace_browser();
            }
            other => {
                self.trace_strip = other.next();
                self.recompute_pane_size();
                self.strip_refreshed = None;
            }
        }
    }

    /// Reads the strip for the selected session when something changed:
    /// the launch, or the store's change feed; at most twice a second.
    pub fn refresh_strip_if_needed(&mut self, now: Instant) {
        if self.trace_strip == TraceStrip::Off || !matches!(self.mode, Mode::Main) {
            return;
        }
        let launch = self
            .sessions
            .get(self.selected)
            .and_then(|s| s.trace.as_ref())
            .map(|t| t.launch_id.clone());
        if launch != self.strip_launch {
            self.strip = None;
            self.strip_seq = 0;
            self.strip_launch = launch.clone();
        }
        let Some(launch) = launch else {
            return;
        };
        if self
            .strip_refreshed
            .is_some_and(|t| now.duration_since(t) < std::time::Duration::from_millis(500))
        {
            return;
        }
        self.strip_refreshed = Some(now);
        if self.strip_conn.is_none() {
            self.strip_conn = self
                .trace_db_path
                .as_deref()
                .and_then(|p| crate::tracing::store::open_ro(p).ok());
        }
        let Some(conn) = self.strip_conn.as_ref() else {
            return;
        };
        let seq = crate::tracing::store::latest_change_seq(conn).unwrap_or(0);
        if seq != 0 && seq == self.strip_seq && self.strip.is_some() {
            return;
        }
        self.strip_seq = seq;
        if let Ok(view) = crate::tracing::store::query::launch_strip(conn, &launch) {
            self.strip = view;
        }
    }

    /// The Active sidebar's tree: every session as a row, with the loop
    /// and workflow runs as parents over the calls they made. Rebuilt on
    /// demand rather than cached -- the list is short and it is the one
    /// place where a stale tree would point the cursor at the wrong
    /// session.
    pub fn active_rows(&self) -> Vec<crate::tree::Row> {
        let groups: Vec<Option<crate::tree::GroupRef>> =
            self.sessions.iter().map(|s| s.group.clone()).collect();
        crate::tree::build(&groups, &self.collapsed_groups)
    }

    /// Folds or unfolds the loop or workflow the selected session belongs
    /// to. A session with no parent has nothing to fold.
    pub fn toggle_selected_group(&mut self) {
        let rows = self.active_rows();
        let Some(key) = crate::tree::group_key_of(&rows, self.selected) else {
            return;
        };
        let folded = crate::tree::toggle(&mut self.collapsed_groups, &key);
        let title = rows
            .iter()
            .find_map(|r| match r {
                crate::tree::Row::Group { key: k, title, .. } if *k == key => Some(title.clone()),
                _ => None,
            })
            .unwrap_or(key);
        self.notice = Some(Notice::info(format!(
            "{title} {}",
            if folded { "folded" } else { "unfolded" }
        )));
    }

    /// Sets a custom path for persistent sessions file.
    pub fn set_sessions_file(&mut self, path: impl Into<std::path::PathBuf>) {
        self.sessions_file = Some(path.into());
    }

    /// Periodic housekeeping driven by `AppEvent::Tick`: the trace browser
    /// re-queries live sessions, live snapshots are published, and agent briefing is refreshed.
    pub fn on_tick(&mut self, now: Instant) {
        if let Mode::TraceBrowser(browser) = &mut self.mode {
            browser.refresh_if_live(now);
        }
        if let Mode::SkillsView(view) = &mut self.mode {
            view.refresh_if_live(now);
        }
        if let Mode::Memory(view) = &mut self.mode {
            view.poll();
        }
        let made = match &mut self.mode {
            Mode::Workspaces(view) => {
                view.poll();
                view.created.take()
            }
            _ => None,
        };
        if let Some(dir) = made {
            // the new folder joins the tree, and a session is one choice away
            self.workspaces_outcome(workspaces_view::Outcome::Reload);
            self.workspaces_outcome(workspaces_view::Outcome::NewSessionDialogInDir(dir));
        }
        self.factory_tick(now);
        self.project_tick();
        if let Mode::Langfuse(view) = &mut self.mode {
            view.poll();
        }
        self.refresh_swarm_if_needed(now);
        self.resync_workflow_selection();
        self.refresh_strip_if_needed(now);
        self.publish_live_snapshot_if_needed(now);
        self.refresh_briefing_if_needed(now);
        self.refresh_harness_recap_if_needed(now);
        self.refresh_loop_cards_if_needed(now);
        self.scheduler_pass(now);
        self.workflow_pass(now);
        self.workflow_plan_pass(now);
        self.refresh_runs_view(now);
        self.refresh_run_screen(now);
        self.refresh_session_screen(now);
        self.library_resume();
        self.library_sync();
        self.swarm_engine_pass(now);
        self.flush_pending_bus_wakes(now);
    }

    /// Publishes live session snapshot bounded to 1MiB every second if needed.
    pub fn publish_live_snapshot_if_needed(&mut self, now: Instant) {
        let should_publish = match self.last_snapshot_published {
            None => true,
            Some(last) => now.saturating_duration_since(last) >= std::time::Duration::from_secs(1),
        };
        if should_publish {
            self.last_snapshot_published = Some(now);
            self.live_snapshot_revision += 1;
            let now_ns = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as i64;
            let sessions = self.collect_live_sessions(now);
            let snapshot = crate::tracing::analysis::LiveSnapshot {
                run_id: self.app_run_id.clone(),
                revision: self.live_snapshot_revision,
                heartbeat_ns: now_ns,
                sessions,
            };
            let root = crate::tracing::analysis::default_snapshot_dir();
            let _ = crate::tracing::analysis::publish_snapshot(&root, &snapshot);
        }
    }

    /// Cleans up the published live snapshot on shutdown.
    pub fn cleanup_live_snapshot(&self) {
        let root = crate::tracing::analysis::default_snapshot_dir();
        let _ = crate::tracing::analysis::clean_up_snapshot(&root, &self.app_run_id);
    }

    /// Refreshes the session briefing asynchronously if a trace-capable preview is visible.
    pub fn refresh_briefing_if_needed(&mut self, now: Instant) {
        let is_trace_preview_visible = !self.sidebar_hidden
            && self.sidebar_section == SidebarSection::Agents
            && self.list_focused()
            && self
                .selected_agent()
                .is_some_and(|a| a.capabilities.iter().any(|c| c == "trace.read"));

        if is_trace_preview_visible && !self.briefing_pending {
            let should_refresh = match self.last_briefing_refresh {
                None => true,
                Some(last) => {
                    now.saturating_duration_since(last) >= std::time::Duration::from_secs(1)
                }
            };
            if should_refresh {
                self.briefing_pending = true;
                self.briefing_revision += 1;
                self.last_briefing_refresh = Some(now);

                let revision = self.briefing_revision;
                let tx = self.tx.clone();
                let db_path = self
                    .trace_db_path
                    .clone()
                    .unwrap_or_else(crate::tracing::analysis::default_trace_db_path);
                let workspace =
                    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                let live_sessions = self.collect_live_sessions(now);

                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn_blocking(move || {
                        let result = (|| -> Result<crate::tracing::analysis::Briefing, String> {
                            let conn = rusqlite::Connection::open_with_flags(
                                &db_path,
                                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                            )
                            .map_err(|e| format!("cannot open traces db: {e}"))?;

                            let now_ns = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_nanos() as i64;
                            let since_ns = now_ns - (24 * 3600 * 1_000_000_000);
                            // The preview list scrolls; fifty cards is far
                            // more than it shows, and the totals beside it
                            // stay exact whatever the cap.
                            crate::tracing::analysis::briefing(
                                &conn,
                                &workspace,
                                since_ns,
                                now_ns,
                                &live_sessions,
                                &crate::tracing::analysis::BriefingScan::with_max(50),
                            )
                            .map_err(|e| e.to_string())
                        })();
                        let _ = tx.blocking_send(AppEvent::AnalysisUpdated { revision, result });
                    });
                }
            }
        }
    }

    /// Collects live session states for trace analysis correlation.
    pub fn collect_live_sessions(
        &self,
        now: Instant,
    ) -> Vec<crate::tracing::analysis::LiveSession> {
        let run_id = self
            .tracing
            .as_ref()
            .map(|rt| rt.run_id().to_string())
            .unwrap_or_else(|| self.app_run_id.clone());
        let now_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as i64;

        self.sessions
            .iter()
            .map(|s| {
                let state = match s.status(now) {
                    Status::Working => crate::tracing::analysis::RuntimeState::Working,
                    Status::Idle => crate::tracing::analysis::RuntimeState::Idle,
                    Status::NeedsAttention => {
                        crate::tracing::analysis::RuntimeState::WaitingForUser
                    }
                    Status::Exited(_) => crate::tracing::analysis::RuntimeState::Exited,
                };
                let provider = crate::harness::Harness::detect(&s.profile.command)
                    .map(|h| h.as_str().to_string());
                let launch_id = s
                    .trace
                    .as_ref()
                    .map(|t| t.launch_id.clone())
                    .unwrap_or_else(|| format!("session-{}", s.id));

                crate::tracing::analysis::LiveSession {
                    run_id: run_id.clone(),
                    launch_id,
                    session_id: s.id,
                    session_key: None,
                    provider,
                    cwd: s.dir.clone(),
                    state,
                    updated_at_ns: now_ns,
                    active_tools: Vec::new(),
                }
            })
            .collect()
    }

    /// Handles completion of a background briefing query.
    pub fn handle_analysis_updated(
        &mut self,
        revision: u64,
        result: Result<crate::tracing::analysis::Briefing, String>,
    ) {
        self.briefing_pending = false;
        if revision >= self.briefing_revision {
            match result {
                Ok(briefing) => {
                    self.cached_briefing = Some(briefing);
                    self.cached_briefing_as_of = Some(Instant::now());
                    self.cached_briefing_warning = None;
                }
                Err(err) => {
                    self.cached_briefing_warning = Some(err);
                }
            }
        }
    }

    /// Discovers and reloads history sessions from Claude Code and Antigravity logs.
    pub fn reload_history_sessions(&mut self) {
        let cur_dir = self
            .sessions
            .get(self.selected)
            .map(|s| s.dir.clone())
            .or_else(|| std::env::current_dir().ok());
        let sessions = Self::discover_history(cur_dir.as_deref(), self.history_all_projects);
        self.apply_history_sessions(sessions);
    }

    /// The History list for `cur_dir`, falling back to every project when
    /// the folder has none of its own.
    fn discover_history(
        cur_dir: Option<&std::path::Path>,
        all: bool,
    ) -> Vec<history::SessionSummary> {
        let mut sessions = history::discover_all(&history::HistoryDirs::from_env(), cur_dir, all);
        if sessions.is_empty() && !all {
            sessions = history::discover_all(&history::HistoryDirs::from_env(), cur_dir, true);
        }
        sessions
    }

    /// The rescan that follows a session's exit, off the main thread: it
    /// reads every project's transcripts, seconds in a big home, and the
    /// result comes back as `AppEvent::HistoryLoaded`.
    pub fn reload_history_sessions_async(&self) {
        let cur_dir = self
            .sessions
            .get(self.selected)
            .map(|s| s.dir.clone())
            .or_else(|| std::env::current_dir().ok());
        let all = self.history_all_projects;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let sessions = Self::discover_history(cur_dir.as_deref(), all);
            let _ = tx.blocking_send(AppEvent::HistoryLoaded(sessions));
        });
    }

    /// The badge of every session a Project step started, by session id.
    /// Empty when there is no trace store.
    pub fn project_step_badges(&self) -> std::collections::HashMap<String, String> {
        use crate::tracing::project_report;
        self.trace_db_path
            .as_deref()
            .filter(|p| p.is_file())
            .and_then(|p| crate::tracing::store::open_ro(p).ok())
            .and_then(|conn| project_report::session_steps(&conn).ok())
            .map(|steps| {
                steps
                    .into_iter()
                    .map(|(id, p)| (id, project_report::badge(&p)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Takes a rescanned History list, keeping the cursor in range.
    pub fn apply_history_sessions(&mut self, sessions: Vec<history::SessionSummary>) {
        self.history_sessions = sessions;
        self.history_steps = self.project_step_badges();
        if self.selected_history >= self.history_sessions.len() {
            self.selected_history = self.history_sessions.len().saturating_sub(1);
        }
    }

    /// Resolves the active conversation for a session, checking for the newest
    /// conversation on disk for the session's workspace when one is available,
    /// falling back to the correlated trace launch and what the session recorded.
    pub fn active_session_conversation(
        &self,
        session: &Session,
        conn: Option<&rusqlite::Connection>,
    ) -> Option<String> {
        let trace_conv = conn.zip(session.trace.as_ref()).and_then(|(c, t)| {
            crate::tracing::store::query::launch_conversation(c, &t.launch_id)
                .ok()
                .flatten()
        });

        let harness = crate::harness::Harness::detect(&session.profile.command);

        // For non-Claude harnesses (Antigravity, Codex, OpenCode), an explicit conversation
        // recorded by the session or trace is definitive and must not be guessed from disk.
        if harness != Some(crate::harness::Harness::Claude)
            && let Some(conv) = trace_conv
                .as_ref()
                .cloned()
                .or_else(|| session.conversation.clone())
        {
            return Some(conv);
        }

        // a conversation another session holds (by its trace or what it
        // recorded) is not this one's to guess
        let held_by_other = |id: &str| {
            self.sessions.iter().any(|other| {
                other.id != session.id
                    && (other.conversation.as_deref() == Some(id)
                        || conn
                            .zip(other.trace.as_ref())
                            .and_then(|(c, t)| {
                                crate::tracing::store::query::launch_conversation(c, &t.launch_id)
                                    .ok()
                                    .flatten()
                            })
                            .as_deref()
                            == Some(id))
            })
        };

        // the store knows which conversations were launched in this very
        // folder; a scan of agy's files only knows which ones mention it
        if let Some(h) = harness.filter(|h| *h != crate::harness::Harness::Claude)
            && let Some(conv) = conn.and_then(|c| {
                Self::conversation_launched_in(c, h, &session.dir, |id| held_by_other(id))
            })
        {
            return Some(conv);
        }

        let disk_conv = match harness {
            Some(crate::harness::Harness::Claude) => {
                let dir = self.claude_dir.clone().or_else(history::default_claude_dir);
                dir.and_then(|d| history::newest_claude_conversation(&d, &session.dir))
            }
            Some(crate::harness::Harness::Antigravity) => history::newest_antigravity_conversation(
                self.antigravity_dir.as_deref(),
                &session.dir,
            ),
            Some(crate::harness::Harness::OpenCode) => {
                let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
                let db = crate::tracing::opencode_db::default_db_path(std::path::Path::new(&home));
                crate::tracing::opencode_db::newest_session_in(&db, &session.dir, 0)
                    .map(|(id, _)| id)
            }
            // not traced yet: no conversation to name from disk
            Some(
                crate::harness::Harness::Codex
                | crate::harness::Harness::Grok
                | crate::harness::Harness::Pi
                | crate::harness::Harness::Muse
                | crate::harness::Harness::Cursor,
            )
            | None => None,
        };

        let disk_claimed_by_other = disk_conv.as_deref().is_some_and(held_by_other);

        if !disk_claimed_by_other && disk_conv.is_some() {
            return disk_conv;
        }

        trace_conv.or_else(|| session.conversation.clone())
    }

    /// The newest conversation of `harness` agent-mux launched in `dir`
    /// that `taken` does not rule out, from the trace store.
    fn conversation_launched_in(
        conn: &rusqlite::Connection,
        harness: crate::harness::Harness,
        dir: &std::path::Path,
        taken: impl Fn(&str) -> bool,
    ) -> Option<String> {
        crate::tracing::store::query::conversations_launched_in(
            conn,
            harness.store_provider(),
            &dir.to_string_lossy(),
        )
        .ok()?
        .into_iter()
        .find(|id| !taken(id))
    }

    /// Persists active (non-exited) sessions to disk so they can be restored on restart.
    pub fn save_active_sessions(&self) -> anyhow::Result<()> {
        let Some(path) = self.sessions_file.clone() else {
            return Ok(());
        };
        let now = Instant::now();
        // the conversation each launch was correlated to; only opened when
        // some session is traced, and a store that cannot be read leaves
        // what the sessions remember
        let conn = self
            .sessions
            .iter()
            .any(|s| s.trace.is_some())
            .then_some(self.trace_db_path.as_deref())
            .flatten()
            .and_then(|p| crate::tracing::store::open_ro(p).ok());
        // one conversation is resumed by one session: a second pane on it
        // (agy says "Conversation already open") comes back as a new one
        let mut claimed = std::collections::HashSet::new();
        let saved: Vec<persistence::SavedSession> = self
            .sessions
            .iter()
            .filter_map(|s| {
                if matches!(s.status(now), Status::Exited(_)) {
                    // a restore that failed stays saved (`handle_pty_exit`)
                    let mut entry = s.restored_from.clone()?;
                    if let Some(c) = &entry.conversation
                        && !claimed.insert(c.clone())
                    {
                        entry.conversation = None;
                        if let Some(h) = crate::harness::Harness::detect(&entry.profile.command) {
                            entry.profile.args = crate::harness::fresh_args(h, &entry.profile.args);
                        }
                    }
                    return Some(entry);
                }
                let mut conversation = self.active_session_conversation(s, conn.as_ref());
                let duplicate = conversation
                    .as_ref()
                    .is_some_and(|c| !claimed.insert(c.clone()));
                if duplicate {
                    conversation = None;
                }
                // a swarm's session: its link and the launch it runs as
                let launch = s.trace.as_ref().map(|t| t.launch_id.clone());
                let swarm = s.swarm.clone().filter(|_| launch.is_some());
                Some(persistence::SavedSession {
                    launch: launch.filter(|_| swarm.is_some()),
                    swarm,
                    // the first message this launch sent is not sent again
                    profile: {
                        let mut p = s.profile.clone();
                        if !s.opening_args.is_empty() && p.args.ends_with(&s.opening_args) {
                            p.args.truncate(p.args.len() - s.opening_args.len());
                        }
                        if duplicate && let Some(h) = crate::harness::Harness::detect(&p.command) {
                            p.args = crate::harness::fresh_args(h, &p.args);
                        }
                        p
                    },
                    continued_from: s.continued_from.clone(),
                    dir: s.dir.clone(),
                    skill_id: s.skill_id.clone(),
                    agent: s.agent.clone(),
                    conversation,
                    env: s.launch_env.clone(),
                })
            })
            .collect();
        persistence::save_sessions(&path, &saved)?;
        Ok(())
    }

    /// Opens a Claude Code background session in a pane with `claude
    /// attach <id>`, standing in for a `--resume` Claude would refuse.
    /// `attach` takes none of the options tracing adds, and the background
    /// process keeps sending the hooks of the launch that started it,
    /// tagged with that launch's id; the pipeline that read them belonged
    /// to the agent-mux that made it, gone after a restart. So the
    /// session is traced the way `t` does it (`plan_attach`: the known
    /// conversation, its transcript primed, new turns emitted, its hook
    /// events read by conversation id), but only when its own profile
    /// would have been traced at launch: tracing on, the profile's
    /// `[profiles.tracing] enabled` not false, a harness agent-mux traces.
    /// The session keeps `profile`, the resume it stands in for, so a save
    /// records the conversation as before.
    pub fn spawn_attached(
        &mut self,
        id: usize,
        profile: &Profile,
        background: &crate::harness::ClaudeBackground,
        dir: std::path::PathBuf,
    ) -> anyhow::Result<Session> {
        let attach = Profile {
            args: crate::harness::attach_args(background),
            tracing: Some(crate::config::ProfileTracing {
                provider: Some("none".into()),
                ..Default::default()
            }),
            ..profile.clone()
        };
        let mut session = self.spawn_traced_with_env(id, attach, dir.clone(), &[], None)?;
        session.profile = profile.clone();
        session.trace = self.attached_trace(id, profile, &dir);
        self.notice = Some(Notice::info(format!(
            "'{}' is running in Claude Code's background: attached to it ({}){}",
            profile.name,
            background.id,
            if session.trace.is_some() {
                ", traced"
            } else {
                ""
            }
        )));
        Ok(session)
    }

    /// The trace of an attached session: the one `t` starts, when
    /// `profile` would have been traced at launch.
    fn attached_trace(
        &mut self,
        id: usize,
        profile: &Profile,
        dir: &std::path::Path,
    ) -> Option<crate::tracing::SessionTraceHandle> {
        let rt = self.tracing.as_mut()?;
        rt.plan_launch(profile, dir)?;
        let plan = rt.plan_attach(profile, dir)?;
        Some(rt.start_session(id, plan))
    }

    /// The swarm link of a saved session that does not carry one (a file
    /// written before it was kept): the newest swarm launch of the same
    /// conversation, or, with none known, of the same swarm profile in the
    /// same folder.
    fn saved_swarm_link(
        conn: &rusqlite::Connection,
        s: &persistence::SavedSession,
    ) -> Option<(crate::bus::swarm::SwarmLaunch, String)> {
        let (id, meta): (String, String) = match s.conversation.as_deref() {
            Some(conv) => conn.query_row(
                "SELECT l.id, l.metadata FROM launches l JOIN sessions s ON s.key = l.session_key
                 WHERE s.session_id = ?1 AND json_extract(l.metadata, '$.swarm_id') IS NOT NULL
                 ORDER BY l.started_ns DESC LIMIT 1",
                rusqlite::params![conv],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ),
            // only the profiles agent-mux names for a swarm's sessions
            // (`claude · coordinator`, `codex · store`): a plain session
            // is never taken for one
            None if s.profile.name.contains(" · ") => conn.query_row(
                "SELECT id, metadata FROM launches
                 WHERE profile = ?1 AND cwd = ?2 AND json_extract(metadata, '$.swarm_id') IS NOT NULL
                 ORDER BY started_ns DESC LIMIT 1",
                rusqlite::params![s.profile.name, s.dir.to_string_lossy()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ),
            None => return None,
        }
        .ok()?;
        let meta = serde_json::from_str::<serde_json::Value>(&meta).ok()?;
        Some((crate::bus::swarm::SwarmLaunch::from_metadata(&meta)?, id))
    }

    /// Restores saved sessions from disk upon application startup.
    pub fn restore_saved_sessions(&mut self) {
        let Some(path) = self.sessions_file.clone() else {
            return;
        };
        let saved = persistence::load_saved_sessions(&path);
        if saved.is_empty() {
            return;
        }
        let mut background = ClaudeBackgroundCache::default();
        // a file saved before conversations were kept apart may name one
        // for several sessions: the first resumes it; the rest, and a
        // session of a harness other than Claude that never had one known,
        // take the newest conversation launched in their own folder that
        // no other session holds, else start anew
        let conn = self
            .trace_db_path
            .as_deref()
            .and_then(|p| crate::tracing::store::open_ro(p).ok());
        let mut claimed: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut owners = std::collections::HashSet::new();
        for (i, s) in saved.iter().enumerate() {
            if let Some(c) = s.conversation.as_ref().filter(|c| !c.trim().is_empty())
                && claimed.insert(c.clone())
            {
                owners.insert(i);
            }
        }
        let mut reconnected = 0usize;
        let mut linked: std::collections::HashSet<(String, Option<String>)> =
            std::collections::HashSet::new();
        for (i, s) in saved.into_iter().enumerate() {
            // a swarm's coordinator or worker goes back to its swarm; a file
            // saved before the link was kept finds it in the store
            let link = s
                .swarm
                .clone()
                .zip(s.launch.clone())
                .or_else(|| Self::saved_swarm_link(conn.as_ref()?, &s));
            if let Some((link, launch)) = link {
                let key = (link.swarm_id.clone(), link.task_id.clone());
                if linked.contains(&key) {
                    // a second entry for the same coordinator or worker
                    continue;
                }
                if self.reconnect_saved_swarm_session(&link, &launch).is_ok() {
                    linked.insert(key);
                    reconnected += 1;
                    continue;
                }
            }
            let mut entry = s.clone();
            let dir = if s.dir.is_dir() {
                s.dir
            } else if let Ok(cwd) = std::env::current_dir() {
                cwd
            } else {
                continue;
            };
            // a session that held a conversation comes back as it; one
            // that never had one known starts as it was first launched
            let mut profile = s.profile;
            let mut conversation = s.conversation.filter(|c| !c.trim().is_empty());
            let harness = crate::harness::Harness::detect(&profile.command);
            if !owners.contains(&i) {
                let replacement = harness
                    .filter(|h| *h != crate::harness::Harness::Claude)
                    .zip(conn.as_ref())
                    .and_then(|(h, c)| {
                        Self::conversation_launched_in(c, h, &dir, |id| claimed.contains(id))
                    });
                if conversation.is_some() || replacement.is_some() {
                    if let Some(h) = harness {
                        profile.args = crate::harness::fresh_args(h, &profile.args);
                    }
                    if let Some(r) = &replacement {
                        claimed.insert(r.clone());
                    }
                    conversation = replacement;
                    entry.conversation = conversation.clone();
                    entry.profile.args = profile.args.clone();
                }
            }
            if let (Some(conv), Some(harness)) = (conversation.as_deref(), harness) {
                profile.args = crate::harness::restore_args(harness, &profile.args, conv);
            }
            let attach = conversation
                .as_deref()
                .and_then(|conv| background.find(&profile, conv));
            let id = self.next_id;
            // a persona's session is recorded as one again
            self.launch_agent = s.agent.clone();
            // and its own variables set again
            self.launch_env = s.env.clone();
            let spawned = match &attach {
                Some(bg) => self.spawn_attached(id, &profile, bg, dir),
                None => self.spawn_traced_with_env(id, profile, dir, &[], s.skill_id.as_deref()),
            };
            self.launch_agent = None;
            self.launch_env.clear();
            match spawned {
                Ok(mut session) => {
                    session.launch_env = s.env;
                    session.skill_id = s.skill_id;
                    session.agent = s.agent;
                    session.conversation = conversation;
                    session.continued_from = s.continued_from;
                    session.restored_from = Some(entry);
                    self.next_id += 1;
                    self.sessions.push(session);
                }
                Err(e) => {
                    self.notice = Some(Notice::warn(format!("Failed to restore session: {e}")));
                }
            }
        }
        if reconnected > 0 {
            self.notice = Some(Notice::info(format!(
                "{reconnected} swarm session(s) reconnected: F1 → Open swarm"
            )));
        }
        if !self.sessions.is_empty() {
            // the first session the Agents list shows
            self.selected = (0..self.sessions.len())
                .find(|i| self.session_listed(*i))
                .unwrap_or(0);
            self.sidebar_section = SidebarSection::Active;
        } else if !self.history_sessions.is_empty() {
            self.sidebar_section = SidebarSection::History;
        }
        let _ = self.save_active_sessions();
    }

    /// Spawns a session with tracing launch extras applied and the tracing
    /// pipeline attached on success. The single spawn path for all three
    /// call sites (dialog, resume, respawn); with tracing off it degrades to
    /// a plain `Session::spawn`.
    fn spawn_traced(
        &mut self,
        id: usize,
        profile: Profile,
        dir: std::path::PathBuf,
    ) -> anyhow::Result<Session> {
        self.spawn_traced_with_env(id, profile, dir, &[], None)
    }

    /// Like `spawn_traced`, with extra environment for the child (a skill
    /// launch's declared variables) merged after the tracing plan's own,
    /// and the skill id recorded on the launch row when there is one.
    fn spawn_traced_with_env(
        &mut self,
        id: usize,
        profile: Profile,
        dir: std::path::PathBuf,
        env: &[(String, String)],
        skill_id: Option<&str>,
    ) -> anyhow::Result<Session> {
        self.spawn_traced_full(id, profile, dir, env, skill_id, None, None, None, &[])
    }

    /// The variables saved for new sessions: read from `profiles.toml`
    /// on every spawn, so `agent-mux env set` in another shell reaches the
    /// next session without a restart. A file that cannot be read leaves
    /// the last tables known.
    pub fn saved_session_env(&mut self) -> crate::session_env::SavedEnv {
        if let Some(path) = &self.session_env_file {
            match crate::session_env::SavedEnv::read(path) {
                Ok(saved) => self.saved_env = saved,
                Err(e) => {
                    self.notice = Some(Notice::warn(format!("saved variables not read: {e}")))
                }
            }
        }
        self.saved_env.clone()
    }

    /// The one spawn path: `spawn_traced_with_env` plus, for a loop run,
    /// the launch row's loop keys and policy and extra harness arguments
    /// (the MCP registration the loop composed itself).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_traced_full(
        &mut self,
        id: usize,
        mut profile: Profile,
        dir: std::path::PathBuf,
        env: &[(String, String)],
        skill_id: Option<&str>,
        loop_launch: Option<crate::loops::LoopLaunch>,
        workflow_launch: Option<crate::workflows::WorkflowLaunch>,
        swarm_launch: Option<crate::bus::swarm::SwarmLaunch>,
        loop_args: &[String],
    ) -> anyhow::Result<Session> {
        prepare_nested_tui(&mut profile);
        // the operator's variables come first, so agent-mux's own below
        // win: saved for every session, then the profile's, then this
        // launch's
        let launch_env = std::mem::take(&mut self.launch_env);
        let mut user_env = self.saved_session_env().for_profile(&profile.name);
        user_env.extend(launch_env.iter().map(|(k, v)| (k.clone(), v.clone())));
        let (rows, cols) = self.pane_size;
        let mut plan = self
            .tracing
            .as_ref()
            .and_then(|rt| rt.plan_launch(&profile, &dir));
        // the persona this launch runs as, when the dialog set one
        let launch_agent = self.launch_agent.take();
        let launch_project = self.launch_project.take();
        if let Some(p) = plan.as_mut() {
            p.agent = launch_agent;
            p.project = launch_project;
        }
        if let (Some(p), Some(skill)) = (plan.as_mut(), skill_id) {
            let harness = crate::harness::Harness::detect(&profile.command)
                .map(|h| h.as_str())
                .unwrap_or("unknown");
            p.skill = Some((skill.to_string(), harness.to_string()));
        }
        let is_loop = loop_launch.is_some() || workflow_launch.is_some();
        // The tree the Active sidebar draws: the parent is recorded on the
        // session itself, not looked up in `live_loop_runs` later, so a
        // session that outlives its run's bookkeeping keeps its place.
        let group = session_group(loop_launch.as_ref(), workflow_launch.as_ref());
        if let (Some(p), Some(w)) = (plan.as_mut(), workflow_launch) {
            p.project = self
                .project_launch
                .as_ref()
                .map(|l| l.for_session(&w.run_id, &w.step));
            p.workflow = Some(w);
        }
        if let (Some(p), Some(launch)) = (plan.as_mut(), loop_launch) {
            let home = self.skill_home();
            p.attach_loop(launch, &home);
        }
        if let (Some(p), Some(sw)) = (plan.as_mut(), swarm_launch.clone()) {
            p.swarm = Some(sw);
        }
        let mut extra_args: Vec<String> = match &plan {
            Some(p) => p.extra_args.clone(),
            None => Vec::new(),
        };
        extra_args.extend(loop_args.iter().cloned());
        let mut extra_env: Vec<(String, String)> = user_env.into_iter().collect();
        if let Some(p) = &plan {
            extra_env.extend(p.extra_env.iter().cloned());
        }
        extra_env.extend(env.iter().cloned());
        if let Some(p) = plan.as_ref() {
            extra_env.extend(self.memory_feed_env(p, &profile, is_loop));
        }
        // An agent launch (fresh, restored or respawned) gets its facts
        // from Rust: the briefing snapshot and the MCP registration.
        let mut briefing_path = None;
        let def = skill_id
            .filter(|_| !is_loop)
            .and_then(|sid| self.skills.iter().find(|s| s.id == sid))
            .cloned();
        let is_agent = def.is_some();
        if let Some(def) = def {
            let prep = self.prepare_agent_launch(&def, &dir);
            extra_args.extend(prep.args);
            extra_env.extend(prep.env);
            briefing_path = prep.briefing_path;
        }
        // Every session of every harness reaches the trace store: the store
        // is local, read-only and scoped to this workspace, and a session
        // that cannot ask what happened in the last one is the odd one out.
        // `[agents] mcp = "off"` is the single switch; a loop or a workflow
        // registers before it calls, so it is not done twice.
        if !is_loop {
            let wanted = self.agents.mcp == crate::skill::McpMode::Auto;
            let registration = if wanted {
                self.ensure_mcp(&profile.command, &dir)
            } else {
                crate::mcp::register::Registration::Unavailable("mcp is off".into())
            };
            if let crate::mcp::register::Registration::PerLaunch { args, env } = &registration {
                extra_args.extend(args.iter().cloned());
                extra_env.extend(env.iter().cloned());
            }
            // Only an agent launch is told; an ordinary session has no
            // skill reading the variable to report to.
            if let (true, true, crate::mcp::register::Registration::Unavailable(why)) =
                (wanted, is_agent, &registration)
            {
                self.notice = Some(Notice::info(format!("runs without MCP tools: {why}")));
            }
            extra_env.push(("AGENT_MUX_MCP".into(), registration.env_value().into()));
            extra_env.push((
                "AGENT_MUX_WORKSPACE".into(),
                dir.to_string_lossy().into_owned(),
            ));
        }
        if let Some(sock) = &self.bus_control_sock {
            extra_env.push((
                crate::bus::control::ENV_CONTROL_SOCK.into(),
                sock.to_string_lossy().into_owned(),
            ));
        }
        // OpenCode reads its per-launch configuration from one
        // environment variable, with `--standalone`: the fragments above
        // become that document here, and an interactive command line
        // loses the `--model` its TUI rejects. The session keeps the
        // profile as composed, so a restart re-adapts it the same way.
        let mut spawn_profile = profile.clone();
        if crate::harness::Harness::detect(&profile.command)
            == Some(crate::harness::Harness::OpenCode)
        {
            crate::opencode::adapt_launch(&mut spawn_profile.args, &mut extra_args, &mut extra_env);
        }
        let mut session = Session::spawn(
            id,
            spawn_profile,
            dir,
            rows,
            cols,
            self.tx.clone(),
            &extra_args,
            &extra_env,
        )?;
        session.profile = profile;
        session.launch_env = launch_env;
        session.briefing_path = briefing_path;
        session.group = group;
        session.swarm = swarm_launch;
        if let (Some(rt), Some(plan)) = (self.tracing.as_mut(), plan) {
            session.trace = Some(rt.start_session(id, plan));
        }
        Ok(session)
    }

    /// Whether this process may write a user's global harness
    /// configuration. `agy mcp add` goes through `agy`, which reads its own
    /// home whatever this App was told, so a sandboxed App (a test, an
    /// embedded use) must never reach it: the guard is a real home and a
    /// binary actually named `agent-mux`.
    fn may_install_globally(&self) -> bool {
        if self.skill_install_home.is_some() {
            return false;
        }
        crate::tracing::hooks::register::current_exe()
            .as_deref()
            .and_then(|e| e.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .is_some_and(|stem| stem == "agent-mux")
    }

    /// How this launch reaches the agent-mux MCP server, installing what
    /// the harness needs first. Claude Code and Codex take the server on
    /// their command line (Pi through agent-mux's extension); Antigravity
    /// and Grok read a global file, so the entry is
    /// written once per run — the same just-in-time install the Agents
    /// sidebar does for a skill. Never fails a launch.
    pub fn ensure_mcp(
        &mut self,
        command: &str,
        dir: &std::path::Path,
    ) -> crate::mcp::register::Registration {
        let harness = crate::harness::Harness::detect(command);
        let exe = crate::tracing::hooks::register::current_exe();
        let home = self.skill_home();
        // Antigravity has no per-launch flag: it reads a global entry, so
        // agent-mux writes one before the first agy session of the run. A
        // failed attempt is reported once and not retried, so a missing
        // `agy` cannot make every launch shell out.
        if harness == Some(crate::harness::Harness::Antigravity)
            && !self.agy_mcp_checked
            && self.trace_db_path.is_some()
            && self.may_install_globally()
            && let Some(exe) = exe.as_deref().filter(|e| e.is_absolute())
        {
            let st = crate::mcp::install::agy_status(&home, Some(exe));
            if !st.installed || !st.current || st.disabled {
                match crate::mcp::install::install_agy(exe) {
                    Ok(_) => {
                        self.agy_mcp_checked = true;
                        self.notice = Some(Notice::info(
                            "registered the agent-mux MCP server with Antigravity",
                        ));
                    }
                    Err(e) => {
                        self.agy_mcp_checked = true;
                        self.notice =
                            Some(Notice::warn(format!("Antigravity gets no MCP tools: {e}")));
                    }
                }
            } else {
                self.agy_mcp_checked = true;
            }
        }
        // Grok 1.0.70 has no per-launch route either (`mcp::install`): the
        // same once-per-run user-level entry, through `grok mcp add`.
        if harness == Some(crate::harness::Harness::Grok)
            && !self.grok_mcp_checked
            && self.trace_db_path.is_some()
            && self.may_install_globally()
            && let Some(exe) = exe.as_deref().filter(|e| e.is_absolute())
        {
            self.grok_mcp_checked = true;
            let st = crate::mcp::install::grok_status(&home, Some(exe));
            if !st.installed || !st.current || st.disabled {
                self.notice = Some(match crate::mcp::install::install_grok(exe, &home) {
                    Ok(_) => Notice::info("registered the agent-mux MCP server with Grok"),
                    Err(e) => Notice::warn(format!("Grok gets no MCP tools: {e}")),
                });
            }
        }
        // Cursor reads `~/.cursor/mcp.json` and has no per-launch flag
        // (`mcp::install`): the same once-per-run user-level entry.
        if harness == Some(crate::harness::Harness::Cursor)
            && !self.cursor_mcp_checked
            && self.trace_db_path.is_some()
            && self.may_install_globally()
            && let Some(exe) = exe.as_deref().filter(|e| e.is_absolute())
        {
            self.cursor_mcp_checked = true;
            let st = crate::mcp::install::cursor_status(&home, Some(exe));
            if !st.installed || !st.current || st.disabled {
                self.notice = Some(match crate::mcp::install::install_cursor(exe, &home) {
                    Ok(_) => Notice::info("registered the agent-mux MCP server with Cursor"),
                    Err(e) => Notice::warn(format!("Cursor gets no MCP tools: {e}")),
                });
            }
        }
        crate::mcp::register::plan(
            harness,
            exe.as_deref(),
            self.trace_db_path.as_deref(),
            dir,
            &home,
        )
    }

    /// The Rust side of an agent launch: writes the briefing snapshot the
    /// package asked for. The MCP server is attached by the spawn itself,
    /// for every session. Nothing here can fail the launch; problems
    /// become notices.
    fn prepare_agent_launch(
        &mut self,
        def: &crate::skill::SkillDefinition,
        dir: &std::path::Path,
    ) -> AgentLaunchPrep {
        let mut prep = AgentLaunchPrep::default();
        if self.agents.hydrate && !def.hydrate.is_empty() {
            let key = uuid::Uuid::new_v4().to_string();
            let runtime_dir = self
                .runtime_dir
                .clone()
                .unwrap_or_else(crate::tracing::analysis::default_snapshot_dir);
            let home = self.skill_home();
            if let Some(h) = crate::skill::launch::hydrate(
                def,
                self.trace_db_path.as_deref(),
                dir,
                &home,
                &runtime_dir,
                &key,
            ) {
                prep.env.push((
                    "AGENT_MUX_BRIEFING".into(),
                    h.path.to_string_lossy().into_owned(),
                ));
                prep.env
                    .push(("AGENT_MUX_BRIEFING_AS_OF".into(), h.as_of.clone()));
                prep.env.push((
                    "AGENT_MUX_BRIEFING_SCHEMA".into(),
                    h.schema_version.to_string(),
                ));
                if let Some(e) = &h.error {
                    self.notice =
                        Some(Notice::warn(format!("{} briefing snapshot: {e}", def.name)));
                }
                prep.briefing_path = Some(h.path);
            }
        }
        prep
    }

    /// Hands the runtime back to `main` for the post-`kill_all` bounded
    /// shutdown flush.
    /// Spawns a session from a ready profile, the way the dialog does, and
    /// returns its index. The headless runner's entry point.
    pub fn launch(&mut self, profile: Profile, dir: std::path::PathBuf) -> anyhow::Result<usize> {
        let id = self.next_id;
        let session = self.spawn_traced(id, profile, dir)?;
        self.next_id += 1;
        self.sessions.push(session);
        self.selected = self.sessions.len() - 1;
        Ok(self.selected)
    }

    pub fn take_tracing(&mut self) -> Option<crate::tracing::TraceRuntime> {
        self.tracing.take()
    }

    /// Routes a live rollup from the store writer to the session it
    /// belongs to (by launch id); unknown launches are ignored.
    pub fn handle_trace_stats(
        &mut self,
        launch_id: &str,
        stats: crate::tracing::store::query::LaunchStats,
    ) {
        if let Some(s) = self
            .sessions
            .iter_mut()
            .find(|s| s.trace.as_ref().is_some_and(|t| t.launch_id == launch_id))
        {
            s.trace_stats = Some(stats);
        }
    }

    /// The session the pane's keyboard goes to, when the pane has it.
    pub fn pane_session(&self) -> Option<usize> {
        let swarm_pane = matches!(&self.mode, Mode::Swarm(v) if v.pane_focused)
            || matches!(&self.mode, Mode::SessionRun(v) if v.pane_focused)
            || matches!(&self.mode, Mode::Library(v) if v.pane_focused);
        ((matches!(self.mode, Mode::Main) && self.focus == Focus::Pane) || swarm_pane)
            .then_some(self.selected)
            .filter(|i| *i < self.sessions.len())
    }

    fn session_index(&self, id: usize) -> Option<usize> {
        self.sessions.iter().position(|s| s.id == id)
    }

    /// The selection, but only if it belongs to the session currently shown
    /// in the main pane -- selections on removed/replaced/other sessions
    /// are treated as gone.
    pub fn displayed_selection(&self) -> Option<&Selection> {
        let shown = self.sessions.get(self.selected)?.id;
        self.selection
            .as_ref()
            .filter(|a| a.session_id == shown)
            .map(|a| &a.sel)
    }

    /// The cursor style that should currently be applied to the terminal.
    /// With the pane focused, follows the session's DECSCUSR requests (or
    /// DefaultUserShape); in the list, a dialog or a browser, DefaultUserShape.
    pub fn active_cursor_style(&self) -> crossterm::cursor::SetCursorStyle {
        if self.pane_session().is_some()
            && self.command_overlay.is_none()
            && self.shortcut_probe.is_none()
        {
            self.sessions
                .get(self.selected)
                .and_then(|s| s.cursor_style())
                .unwrap_or(crossterm::cursor::SetCursorStyle::DefaultUserShape)
        } else {
            crossterm::cursor::SetCursorStyle::DefaultUserShape
        }
    }

    fn copy_to_clipboard(&mut self, text: String) {
        if text.is_empty() || !self.clipboard_enabled {
            return;
        }
        if let Err(e) = arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            self.notice = Some(Notice::error(format!("clipboard: {e}")));
        }
    }

    fn copy_selection(&mut self) {
        let Some(sel) = self.displayed_selection().copied() else {
            return;
        };
        let Some(s) = self.sessions.get_mut(self.selected) else {
            return;
        };
        let (len, _) = s.scroll_view();
        let text = selection::extract_text(&mut s.parser, len, &sel);
        self.copy_to_clipboard(text);
    }

    fn paste_into_pane(&mut self) {
        if !matches!(self.mode, Mode::Main) {
            return;
        }
        if self.focus == Focus::List {
            self.focus_pane();
        }
        if self.focus != Focus::Pane {
            return;
        }
        if !self.clipboard_enabled {
            return;
        }
        let text = match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
            Ok(t) => t,
            Err(e) => {
                self.notice = Some(Notice::error(format!("clipboard: {e}")));
                return;
            }
        };
        let Some(s) = self.sessions.get(self.selected) else {
            return;
        };
        let bytes = paste_bytes(&text, s.parser.screen().bracketed_paste());
        self.snap_selected_to_live();
        self.forward_bytes(&bytes);
    }

    pub fn handle_key(&mut self, key: &KeyEvent, now: Instant) {
        // a modifier alone (the link key mode reports them) is only ever
        // ⌘'s state; it reaches no screen and no child
        if let KeyCode::Modifier(m) = key.code {
            use crossterm::event::ModifierKeyCode::{LeftSuper, RightSuper};
            if matches!(m, LeftSuper | RightSuper) {
                self.cmd_held = key.kind != crossterm::event::KeyEventKind::Release;
            }
            return;
        }
        if key.kind == crossterm::event::KeyEventKind::Release {
            return;
        }
        if self.wants_link_keys() {
            self.link_keys_suspended = true;
            self.cmd_held = false;
        }
        if matches!(self.mode, Mode::Main) {
            self.command_origin = self.sessions.get(self.selected).map(|s| s.id);
        }
        if self.handle_shortcut_probe(key) {
            return;
        }
        if self.handle_command_overlay(key, now) {
            return;
        }
        self.notice = None;
        if self.search.is_some() {
            self.handle_search_key(key);
            return;
        }
        // the sidebar's width, from any screen that shows it and with
        // either focus: the one resize key that works while typing
        if let Some(dir) = crate::keymap::sidebar_resize_chord(key).filter(|_| self.sidebar_shown())
        {
            self.resize_sidebar(dir * SIDEBAR_STEP);
            return;
        }
        if self.handle_ux_key(key) {
            return;
        }
        // Alt/⌘ letters are the session's when a pane has the keyboard (the
        // Swarm screen's too), and nobody's elsewhere
        if (!matches!(self.mode, Mode::Main) || self.focus == Focus::List)
            && self.pane_session().is_none()
            && matches!(key.code, KeyCode::Char(_))
            && key
                .modifiers
                .intersects(KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            return;
        }
        if self.handle_local_command(key, now) {
            return;
        }
        if (!matches!(self.mode, Mode::Main) || self.focus == Focus::List)
            && !self.text_entry_active()
            && !self.command_dispatching
            && matches!(key.code, KeyCode::Char(_))
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && !((self.list_keys_apply()
                || matches!(self.mode, Mode::RunsView(_) | Mode::Markdown(_)))
                && matches!(key.code, KeyCode::Char('d' | 'u')))
        {
            return;
        }
        if (!matches!(self.mode, Mode::Main) || self.focus == Focus::List)
            && !self.text_entry_active()
            && !self.confirmation_active()
            && key.code == KeyCode::Char('?')
        {
            self.execute_command(crate::keymap::ActionId::Help, now);
            return;
        }
        let app_cursor = self
            .sessions
            .get(self.selected)
            .map(|s| s.parser.screen().application_cursor())
            .unwrap_or(false);
        let agent_row = if self.sidebar_hidden {
            RowTag::Other
        } else {
            match self.agent_row() {
                Some(agents_list::AgentKind::Header(_)) => RowTag::Header,
                Some(agents_list::AgentKind::Harness(_)) => RowTag::Harness,
                Some(agents_list::AgentKind::Persona(n)) if self.task_agents.contains(&n) => {
                    RowTag::Task
                }
                Some(agents_list::AgentKind::Persona(_)) => RowTag::Persona,
                Some(agents_list::AgentKind::Session(_)) => RowTag::Session,
                Some(agents_list::AgentKind::Run(k)) if k.starts_with("swarm:") => {
                    RowTag::SwarmGroup
                }
                Some(agents_list::AgentKind::Run(_)) => RowTag::Run,
                _ => RowTag::Other,
            }
        };
        let ctx = DispatchCtx {
            agent_row,
            selected_status: self.sessions.get(self.selected).map(|s| s.status(now)),
            any_working: self
                .sessions
                .iter()
                .any(|s| matches!(s.status(now), Status::Working)),
            focus: self.focus,
            app_cursor,
            sidebar_section: self.sidebar_section,
            sidebar_hidden: self.sidebar_hidden,
        };
        // g/G and Ctrl+D/Ctrl+U in the list views, where nothing is typed
        let aliased;
        let key = if self.list_keys_apply() {
            aliased = crate::keymap::list_alias(key);
            &aliased
        } else {
            key
        };
        let action = dispatch(&self.mode, key, &ctx);
        self.apply(action, key, now);
        // a dialog the Library opened has closed: back to the Library
        self.library_resume();
    }

    /// The list views, when no text is being typed: they take the
    /// keymap's list aliases (`g`/`G`, `Ctrl+D`/`Ctrl+U`).
    fn list_keys_apply(&self) -> bool {
        match &self.mode {
            Mode::Main => self.focus == Focus::List,
            Mode::TraceBrowser(b) => b.search_input.is_none(),
            Mode::SessionHistory(_) | Mode::SkillsView(_) | Mode::Inbox(_) => true,
            Mode::Library(v) => !v.text_entry_active() && !v.confirmation_active(),
            Mode::ConfigView(v) => v.pending == Pending::None,
            Mode::Swarm(v) => !v.text_entry_active() && !v.confirmation_active(),
            Mode::Run(v) => v.confirm.is_none(),
            Mode::SessionRun(v) => !v.pane_focused,
            _ => false,
        }
    }

    /// The chord layer (`keymap::chord`): the keys that work with either
    /// focus and never reach the harness. Returns true if the key was
    /// consumed. Plain `Ctrl+F` opens the search too while the list has
    /// the keyboard, since nothing is forwarded from there.
    fn handle_ux_key(&mut self, key: &KeyEvent) -> bool {
        use crate::keymap::Chord;
        // the browser sits in the pane: the sidebar chord still works there
        if matches!(self.mode, Mode::TraceBrowser(_)) {
            match crate::keymap::chord(key) {
                Some(Chord::ToggleSidebar) => {
                    if let Mode::TraceBrowser(b) = &mut self.mode {
                        b.with_sidebar = !b.with_sidebar;
                    }
                }
                // the traces chord closes what it opened
                Some(Chord::Traces) => self.mode = Mode::Main,
                _ => return false,
            }
            return true;
        }
        if !matches!(self.mode, Mode::Main) {
            return false;
        }
        let plain_ctrl_f = self.focus == Focus::List
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('f') | KeyCode::Char('F'));
        let chord = if plain_ctrl_f {
            Chord::Find
        } else {
            match crate::keymap::chord(key) {
                Some(c) => c,
                None => return false,
            }
        };
        let page = i32::from(self.pane_size.0.saturating_sub(1).max(1));
        match chord {
            Chord::Commands | Chord::FocusAgents | Chord::ReturnSession => {
                unreachable!("global commands handled before screen dispatch")
            }
            Chord::ToggleFocus => self.toggle_focus(),
            Chord::ToggleSidebar => self.toggle_sidebar(),
            Chord::PrevSession => self.select_adjacent_session(-1),
            Chord::NextSession => self.select_adjacent_session(1),
            Chord::Help => self.mode = Mode::Help,
            Chord::Traces => self.open_trace_browser(),
            Chord::Quit => self.quit_from_chord(),
            Chord::LineUp => self.scroll_selected(3),
            Chord::LineDown => self.scroll_selected(-3),
            Chord::PageUp => self.scroll_selected(page),
            Chord::PageDown => self.scroll_selected(-page),
            Chord::Top => {
                if let Some(s) = self.sessions.get_mut(self.selected) {
                    s.scroll_to_top();
                }
            }
            Chord::Bottom => {
                if let Some(s) = self.sessions.get_mut(self.selected) {
                    s.scroll_to_bottom();
                }
            }
            Chord::Copy => self.copy_selection(),
            Chord::Paste => self.paste_into_pane(),
            Chord::Find => {
                self.search = Some(SearchState::new());
            }
        }
        true
    }

    /// The listed session (`session_listed`) `step` away from the
    /// selected one, wrapping round with `wrap`; `None` when there is none.
    fn adjacent_listed_session(&self, step: isize, wrap: bool) -> Option<usize> {
        let n = self.sessions.len() as isize;
        let mut i = self.selected as isize;
        for _ in 0..n {
            i += step;
            if wrap {
                i = i.rem_euclid(n);
            } else if i < 0 || i >= n {
                return None;
            }
            if i as usize == self.selected {
                return None;
            }
            if self.session_listed(i as usize) {
                return Some(i as usize);
            }
        }
        None
    }

    /// `⌘↑` / `⌘↓`: the previous or next session in list order, without
    /// moving the focus; with the pane focused the pane follows.
    fn select_adjacent_session(&mut self, step: i32) {
        if self.sessions.is_empty() {
            return;
        }
        let Some(next) = self.adjacent_listed_session(step.signum() as isize, false) else {
            return;
        };
        self.selection = None;
        self.selected = next;
        self.sidebar_section = SidebarSection::Active;
        self.agent_focus = None;
        if self.focus == Focus::Pane
            && let Some(s) = self.sessions.get_mut(self.selected)
        {
            s.tracker.on_attach();
        }
    }

    fn handle_search_key(&mut self, key: &KeyEvent) {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Esc => {
                self.search = None;
                if let Some(s) = self.sessions.get_mut(self.selected) {
                    s.scroll_to_bottom();
                }
            }
            KeyCode::Enter => {
                if let Some(st) = self.search.as_mut() {
                    if shift {
                        st.prev();
                    } else {
                        st.next();
                    }
                }
                self.scroll_to_current_match();
            }
            KeyCode::Backspace => {
                if let Some(st) = self.search.as_mut() {
                    st.query.pop();
                }
                self.rerun_search();
                self.scroll_to_current_match();
            }
            KeyCode::Char(c) => {
                // Ctrl-modified chars (e.g. Ctrl+Shift+F reopening the
                // chord, or any other Ctrl+letter) must not pollute the
                // query -- only plain/Shift'd character input edits it.
                if key.modifiers.contains(KeyModifiers::CONTROL) {
                    return;
                }
                if let Some(st) = self.search.as_mut() {
                    st.query.push(c);
                }
                self.rerun_search();
                self.scroll_to_current_match();
            }
            _ => {}
        }
    }

    fn rerun_search(&mut self) {
        let Some(st) = self.search.as_mut() else {
            return;
        };
        let Some(s) = self.sessions.get_mut(self.selected) else {
            return;
        };
        let (len, _) = s.scroll_view();
        st.run(&mut s.parser, len);
    }

    fn scroll_to_current_match(&mut self) {
        let Some(row) = self
            .search
            .as_ref()
            .and_then(|st| st.current_match().map(|m| m.row))
        else {
            return;
        };
        let Some(s) = self.sessions.get_mut(self.selected) else {
            return;
        };
        let (len, _) = s.scroll_view();
        // live rows need no scrolling; scrollback rows go to the top of view
        let offset = len.saturating_sub(row);
        s.set_scroll(offset);
    }

    fn scroll_selected(&mut self, delta: i32) {
        if let Some(s) = self.sessions.get_mut(self.selected) {
            s.scroll_by(delta);
        }
    }

    /// Whether the pointer rests on a link in the pane: `main.rs` then
    /// reports every key, modifiers alone included, so ⌘ can be seen.
    pub fn wants_link_keys(&self) -> bool {
        matches!(self.mode, Mode::Main)
            && !self.link_keys_suspended
            && self.hover.is_some_and(|(_, link)| link)
    }

    /// Whether the pointer should be a hand: ⌘ held over a link.
    pub fn link_pointer(&self) -> bool {
        self.cmd_held && self.wants_link_keys()
    }

    /// The shape the mouse pointer should have now: the resize arrows on
    /// the sidebar's divider and for the whole of a drag, a hand on a link
    /// with ⌘ held, else the terminal's own.
    pub fn pointer(&self) -> Pointer {
        if self.sidebar_drag {
            Pointer::Resize
        } else if self.history_drag {
            Pointer::ResizeRows
        } else if self.sidebar_hover && self.sidebar_shown() {
            Pointer::Resize
        } else if self.history_hover && self.history_shown() {
            Pointer::ResizeRows
        } else if self.link_pointer() {
            Pointer::Link
        } else {
            Pointer::Text
        }
    }

    /// The link key mode was left: ⌘'s release can no longer be seen.
    pub fn link_keys_left(&mut self) {
        self.cmd_held = false;
    }

    /// The pointer moved to terminal cell (column, row): is a link there?
    fn hover_at(&mut self, column: u16, row: u16) {
        if self.hover.is_some_and(|(cell, _)| cell == (column, row)) {
            return;
        }
        self.link_keys_suspended = false;
        let link = ui::pane_local_with_sidebar(column, row, self.pane_size, self.side_w())
            .and_then(|(lcol, lrow)| {
                let s = self.sessions.get_mut(self.selected)?;
                let (len, offset) = s.scroll_view();
                let pos = Pos {
                    row: selection::abs_row(len, offset, lrow),
                    col: lcol,
                };
                pane_link(s, len, pos)
            })
            .is_some();
        self.hover = Some(((column, row), link));
    }

    fn open_link(&mut self, url: &str) {
        let dir = self.sessions.get(self.selected).map(|s| s.dir.clone());
        if let Some(path) = markdown_view::markdown_target(url, dir.as_deref()) {
            self.open_markdown(&path);
            return;
        }
        self.open_url(url);
    }

    /// Opens `url` with the platform's handler.
    fn open_url(&mut self, url: &str) {
        self.notice = Some(match (self.link_opener)(url) {
            Ok(()) => Notice::info(format!("opened {url}")),
            Err(e) => Notice::warn(format!("could not open {url}: {e}")),
        });
    }

    /// The Memory screen, for the project of the selected session (else
    /// the default folder).
    pub fn open_memory_view(&mut self) {
        let dir = resolve_working_dir(&self.skill_launcher_workspace());
        let pages = self.workflows_runtime_dir().join("memory-pages");
        self.mode = Mode::Memory(Box::new(memory_view::MemoryView::open(dir, pages)));
    }

    /// Resolves Langfuse credentials from the active trace runtime if configured.
    pub fn resolved_langfuse(&self) -> Option<crate::config::ResolvedLangfuse> {
        self.tracing.as_ref().and_then(|rt| rt.langfuse().cloned())
    }

    /// The Langfuse screen: browses remote traces, observations, and deep links into the web UI.
    pub fn open_langfuse_view(&mut self) {
        let langfuse = self.resolved_langfuse();
        self.mode = Mode::Langfuse(Box::new(langfuse_view::LangfuseView::new(langfuse, None)));
    }

    /// Launches the Langfuse Web UI in the default browser.
    pub fn open_langfuse_web(&mut self) {
        if let Some(lf) = self.resolved_langfuse() {
            let url = crate::tracing::langfuse::api::resolve_web_url(
                &lf.host,
                lf.project_id.as_deref(),
                None,
                None,
            );
            self.open_url(&url);
        } else {
            self.notice = Some(Notice::warn("Langfuse is not configured"));
        }
    }

    fn langfuse_outcome(&mut self, outcome: langfuse_view::Outcome) {
        use langfuse_view::Outcome;
        match outcome {
            Outcome::None => {}
            Outcome::Close => self.mode = Mode::Main,
            Outcome::OpenUrl(url) => self.open_url(&url),
        }
    }

    /// Opens the Workspaces Explorer rooted at the launch directory (or
    /// current working directory).
    pub fn open_workspaces_view(&mut self) {
        let root = std::env::current_dir()
            .unwrap_or_else(|_| resolve_working_dir(&self.skill_launcher_workspace()));
        let source = self.workspace_activity_source();
        let default_harness = self
            .profiles
            .first()
            .and_then(|p| crate::harness::Harness::detect(&p.command))
            .map(|h| h.as_str().to_string())
            .unwrap_or_else(|| "claude".to_string());
        self.mode = Mode::Workspaces(Box::new(workspaces_view::WorkspacesView::open(
            root,
            self.library_root(),
            default_harness,
            &source,
        )));
    }

    /// F1 → "New folder and GitHub repository…": the Workspaces Explorer
    /// with its form open.
    pub fn open_new_repo_form(&mut self) {
        if !matches!(self.mode, Mode::Workspaces(_)) {
            self.open_workspaces_view();
        }
        if let Mode::Workspaces(view) = &mut self.mode {
            view.open_new_repo();
        }
    }

    fn workspace_activity_source(&self) -> crate::workspace::activity::ActivitySource {
        let now = Instant::now();
        let live: Vec<crate::workspace::activity::LiveSessionSnapshot> = self
            .sessions
            .iter()
            .enumerate()
            .map(|(idx, s)| {
                let st = s.status(now);
                let (status_label, is_running) = match st {
                    Status::Working => ("running".into(), true),
                    Status::NeedsAttention => ("needs attention".into(), true),
                    Status::Idle => ("idle".into(), false),
                    Status::Exited(code) => (
                        match code {
                            Some(c) => format!("exited ({c})"),
                            None => "exited".into(),
                        },
                        false,
                    ),
                };
                crate::workspace::activity::LiveSessionSnapshot {
                    session_idx: idx,
                    session_id: s.id,
                    profile_name: s.profile.name.clone(),
                    harness: crate::harness::Harness::detect(&s.profile.command),
                    status_label,
                    is_running,
                    dir: s.dir.clone(),
                }
            })
            .collect();
        crate::workspace::activity::ActivitySource::load(
            self.trace_db_path.as_deref(),
            self.loops_file.as_deref(),
            &self.library_root(),
            live,
        )
    }

    fn workspaces_outcome(&mut self, outcome: workspaces_view::Outcome) {
        use workspaces_view::Outcome;
        match outcome {
            Outcome::None => {}
            Outcome::Close => self.mode = Mode::Main,
            Outcome::Reload => {
                let source = self.workspace_activity_source();
                if let Mode::Workspaces(view) = &mut self.mode {
                    view.rescan(&source);
                }
            }
            Outcome::ChangeRoot(new_root) => {
                let source = self.workspace_activity_source();
                if let Mode::Workspaces(view) = &mut self.mode {
                    view.set_root(new_root, &source);
                }
            }
            Outcome::LaunchDefaultInDir(dir) => {
                if let Some(first_profile) = self.profiles.first().cloned() {
                    if let Err(e) = self.finish_dialog_launch(DialogLaunch {
                        profile: first_profile,
                        dir,
                        opening_args: Vec::new(),
                        continued_from: None,
                        agent: None,
                        link: None,
                        attach: None,
                        env: Vec::new(),
                        launch_env: Default::default(),
                    }) {
                        self.notice = Some(Notice::error(e));
                    }
                } else {
                    self.open_new_session_in_dir(&dir, None);
                }
            }
            Outcome::NewSessionDialogInDir(dir) => {
                self.open_new_session_in_dir(&dir, None);
            }
            Outcome::LaunchPersonaInDir { agent, dir } => {
                self.open_new_session_in_dir(&dir, Some(agent));
            }
            Outcome::AttachSession(idx) => {
                if idx < self.sessions.len() {
                    self.attach_to_session(idx);
                }
            }
            Outcome::ResumeSession {
                provider,
                session_id,
                cwd,
            } => {
                let harness = match provider.as_str() {
                    "claude" => crate::harness::Harness::Claude,
                    "codex" => crate::harness::Harness::Codex,
                    "antigravity" | "agy" => crate::harness::Harness::Antigravity,
                    "opencode" => crate::harness::Harness::OpenCode,
                    "muse" | "muse-code" => crate::harness::Harness::Muse,
                    "cursor" | "cursor-agent" => crate::harness::Harness::Cursor,
                    other => {
                        self.notice = Some(Notice::warn(format!(
                            "resume is not supported for {other} sessions"
                        )));
                        return;
                    }
                };
                self.resume_conversation(harness, &session_id, Some(cwd));
            }
            Outcome::OpenLoopRuns(loop_id) => {
                self.open_runs_view_on_loop(&loop_id);
            }
            Outcome::RunLoopNow(loop_id) => {
                if let Some(pos) = self
                    .loop_registry
                    .loops
                    .iter()
                    .position(|l| l.id == loop_id)
                {
                    self.selected_loop = pos;
                    self.run_selected_loop_now();
                    let source = self.workspace_activity_source();
                    if let Mode::Workspaces(view) = &mut self.mode {
                        view.rescan(&source);
                    }
                }
            }
            Outcome::EditLoop(loop_id) => {
                self.open_scheduled_editor(Some(loop_id), None);
            }
            Outcome::EditPersona(name) => {
                self.open_persona_editor(&name);
            }
            Outcome::OpenMarkdown(path) => {
                self.open_markdown(&path);
            }
        }
    }

    /// `F1 → Open swarm`: the Swarm screen on the selected session's swarm
    /// (its coordinator or a worker, by its launch row), else on the
    /// folder's newest live swarm, else on the newest swarm that needs the
    /// operator (coordinator-first design §9.1). The folder's own swarm
    /// comes before the needs: an older swarm left open with a question
    /// must not take the screen from the run in this folder.
    pub fn open_swarm_view(&mut self) {
        let ws = self
            .sessions
            .get(self.selected)
            .map(|s| s.dir.clone())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let conn = self
            .trace_db_path
            .as_deref()
            .and_then(|db| crate::tracing::store::open_ro(db).ok());
        let of_session = self
            .sessions
            .get(self.selected)
            .and_then(|s| s.trace.as_ref().map(|t| t.launch_id.clone()))
            .and_then(|launch| {
                crate::bus::swarm::record::swarm_of_launch(conn.as_ref()?, &launch)
                    .ok()
                    .flatten()
            });
        let of_folder = || {
            let here = crate::bus::store::normalize_workspace(&ws);
            crate::bus::swarm::record::live_swarm(conn.as_ref()?, &here)
                .ok()
                .flatten()
        };
        let scope = of_session
            .or_else(of_folder)
            .map(|s| s.id)
            .or_else(|| self.swarm_needs_first.clone());
        self.open_swarm_screen(ws, scope);
    }

    /// The Swarm screen on swarm `id` (a group in the Agents sidebar, the
    /// needs badge).
    pub fn open_swarm_view_on(&mut self, id: &str) {
        let ws = self
            .trace_db_path
            .as_deref()
            .and_then(|db| crate::tracing::store::open_ro(db).ok())
            .and_then(|c| crate::bus::swarm::record::get_swarm(&c, id).ok().flatten())
            .map(|s| std::path::PathBuf::from(s.workspace))
            .or_else(|| self.sessions.get(self.selected).map(|s| s.dir.clone()))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        self.open_swarm_screen(ws, Some(id.to_string()));
    }

    fn open_swarm_screen(&mut self, ws: std::path::PathBuf, scope: Option<String>) {
        let live = self.live_sessions_in(None);
        let conn = self
            .trace_db_path
            .as_deref()
            .and_then(|p| crate::tracing::store::open_aux(p).ok());
        let mut harnesses = self.installed_harnesses();
        if harnesses.is_empty() {
            harnesses = crate::bus::swarm::plan::swarm_harnesses().collect();
        }
        let mut view = swarm_board::SwarmBoard::open(
            ws.clone(),
            conn,
            &live,
            None,
            harnesses,
            self.default_swarm_harness(),
            crate::tracing::store::now_ns(),
        )
        .scoped(scope);
        view.writing_agents = self.swarm_writing_agents(&ws);
        // the session selected now: the screen opens on its row if it is
        // one of the swarm's, else on the coordinator's
        let launch = self.sessions.get(self.selected).map(|s| {
            s.trace
                .as_ref()
                .map(|t| t.launch_id.clone())
                .unwrap_or_else(|| format!("session-{}", s.id))
        });
        self.mode = Mode::Swarm(Box::new(view));
        // The plan's checks need the App: a second read with them.
        self.refresh_swarm_board();
        if let Mode::Swarm(v) = &mut self.mode {
            v.open_on(launch.as_deref());
        }
        self.sync_swarm_pane_selection();
    }

    /// Gathers live session telemetry for all active sessions in `workspace` (including worktrees).
    pub fn swarm_live_sessions(
        &self,
        workspace: &std::path::Path,
    ) -> Vec<crate::bus::swarm::LiveSwarmSession> {
        self.live_sessions_in(Some(workspace))
    }

    /// Every session's telemetry (`None`), or those in a workspace and its
    /// worktrees. The Swarm screen lists swarms of every workspace, so it
    /// takes them all.
    pub fn live_sessions_in(
        &self,
        workspace: Option<&std::path::Path>,
    ) -> Vec<crate::bus::swarm::LiveSwarmSession> {
        let now = Instant::now();
        let target_norm = workspace.map(crate::bus::store::normalize_workspace);
        self.sessions
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| {
                let ws_norm = crate::bus::store::normalize_workspace(&s.dir);
                if let (Some(target), Some(w)) = (&target_norm, workspace)
                    && ws_norm != *target
                    && !s.dir.starts_with(w)
                {
                    return None;
                }
                let (turns, tokens, cost, priced) = s
                    .trace_stats
                    .as_ref()
                    .map(|st| {
                        let reported = st.reported_cost_usd.filter(|c| *c > 0.0);
                        (
                            st.turns.max(0) as usize,
                            st.total_tokens.unwrap_or(0),
                            reported.or(st.cost_usd).unwrap_or(0.0),
                            reported.is_some()
                                || (st.unpriced_generations == 0
                                    && st.cost_usd.is_some_and(|c| c > 0.0)),
                        )
                    })
                    .unwrap_or((0, 0, 0.0, false));
                let running_tool = s
                    .trace_stats
                    .as_ref()
                    .and_then(|st| st.running_tool.clone());
                let launch_id = s
                    .trace
                    .as_ref()
                    .map(|t| t.launch_id.clone())
                    .unwrap_or_else(|| format!("session-{}", s.id));
                let provider = crate::harness::Harness::detect(&s.profile.command)
                    .map(|h| h.as_str().to_string())
                    .unwrap_or_else(|| s.profile.command.clone());
                let is_delegated_worker = s
                    .group
                    .as_ref()
                    .is_some_and(|g| g.kind == crate::tree::GroupKind::Bus);
                let state = match s.status(now) {
                    Status::Working => "working",
                    Status::NeedsAttention => "attention",
                    Status::Idle => "idle",
                    Status::Exited(_) => "exited",
                };

                Some(crate::bus::swarm::LiveSwarmSession {
                    session_idx: idx,
                    session_id: s.id,
                    launch_id,
                    provider,
                    profile_name: s.profile.name.clone(),
                    agent_persona: s.agent.clone(),
                    state: state.to_string(),
                    workspace: ws_norm,
                    is_delegated_worker,
                    turns,
                    tokens,
                    cost_usd: cost,
                    priced,
                    running_tool,
                    quiet_ns: s
                        .quiet_for(now)
                        .map(|d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX)),
                })
            })
            .collect()
    }

    /// Ends one swarm: stops its coordinator and its tasks' workers, then
    /// `record::end_swarm`; the workspace's other swarms keep running. Answers the sessions stopped and the store's result.
    /// `export` sends the closed swarm's summary to Langfuse (a close does,
    /// a delete does not: its rows are about to go).
    pub fn stop_swarm_run(
        &mut self,
        swarm: &crate::bus::swarm::record::SwarmRun,
        export: bool,
    ) -> (usize, Result<(usize, usize), String>) {
        let Some(db) = self.trace_db_path.clone() else {
            return (0, Err("no trace store".into()));
        };
        let conn = match crate::tracing::store::open_aux(&db) {
            Ok(c) => c,
            Err(e) => return (0, Err(e)),
        };
        let mut launches: Vec<String> = crate::bus::swarm::record::board(&conn, &swarm.id)
            .unwrap_or_default()
            .into_iter()
            // finished workers stay open until the swarm closes
            .filter_map(|t| t.task.assigned_to)
            .collect();
        if let Some(c) = crate::bus::swarm::record::coordinator(&conn, &swarm.id)
            .ok()
            .flatten()
            .and_then(|c| c.launch)
        {
            launches.push(c);
        }
        launches.extend(swarm.planner_launch.clone());
        let mut stopped = 0;
        for s in self.sessions.iter_mut() {
            if s.trace
                .as_ref()
                .is_some_and(|t| launches.contains(&t.launch_id))
                && !matches!(s.status(Instant::now()), Status::Exited(_))
            {
                s.kill();
                stopped += 1;
            }
        }
        let now = crate::tracing::store::now_ns();
        let ended = crate::bus::swarm::record::end_swarm(&conn, Some(&db), swarm, now);
        if ended.is_ok() && export {
            self.export_swarm_trace(&swarm.id);
        }
        (stopped, ended)
    }

    /// Sends a closed swarm's summary trace to Langfuse (coordinator-first
    /// spec §7.3), from a thread; nothing when Langfuse is not configured.
    pub fn export_swarm_trace(&self, swarm_id: &str) {
        let (Some(db), Some(rt)) = (self.trace_db_path.clone(), self.tracing.as_ref()) else {
            return;
        };
        if rt.langfuse().is_none() {
            return;
        }
        crate::tracing::langfuse::export_swarm_summary_in_background(
            db,
            rt.settings().clone(),
            swarm_id.to_string(),
        );
    }

    /// Ends `workspace`'s swarms: stops its worker sessions (bus-group
    /// sessions there and in its task worktrees), then `record::end_swarm`
    /// (or `bus::store::stop_swarm` when no swarm row is live). Answers the sessions stopped and the
    /// store's result.
    pub fn stop_swarm(
        &mut self,
        workspace: &std::path::Path,
    ) -> (usize, Result<(usize, usize), String>) {
        let targets: Vec<usize> = self
            .swarm_live_sessions(workspace)
            .into_iter()
            .filter(|s| s.state != "exited")
            .filter(|s| {
                self.sessions[s.session_idx]
                    .group
                    .as_ref()
                    .is_some_and(|g| g.kind == crate::tree::GroupKind::Bus)
            })
            .map(|s| s.session_idx)
            .collect();
        for &idx in &targets {
            self.sessions[idx].kill();
        }
        let mut ended: Vec<String> = Vec::new();
        let records = match self.trace_db_path.as_deref() {
            Some(db) => crate::tracing::store::open_aux(db).and_then(|conn| {
                let norm = crate::bus::store::normalize_workspace(workspace);
                let now = crate::tracing::store::now_ns();
                // An orchestrated swarm (schema v21) ends its row too.
                // every swarm the workspace runs (schema v23 allows several)
                let live = crate::bus::swarm::record::live_swarms_in(&conn, &norm)
                    .map_err(|e| e.to_string())?;
                if live.is_empty() {
                    return crate::bus::store::stop_swarm(&conn, Some(db), &norm, now);
                }
                let mut total = (0, 0);
                for s in &live {
                    let (c, r) = crate::bus::swarm::record::end_swarm(&conn, Some(db), s, now)?;
                    total = (total.0 + c, total.1 + r);
                    ended.push(s.id.clone());
                }
                Ok(total)
            }),
            None => Err("no trace store".into()),
        };
        // a closed swarm's summary trace goes to Langfuse (§7.3)
        for id in ended {
            self.export_swarm_trace(&id);
        }
        (targets.len(), records)
    }

    /// The checks the board shows while a plan is drafted or reviewed.
    fn swarm_board_env(
        &self,
        view: &swarm_board::SwarmBoard,
    ) -> Option<crate::bus::swarm::plan::CheckEnv> {
        view.wants_checks().then(|| {
            let isolation = view.swarm.as_ref().map(|s| s.isolation).unwrap_or_default();
            let env = self.swarm_check_env(&view.current_workspace(), isolation);
            // the swarm's workers' pool, as `record::submit_plan` checks it
            let pool = view.swarm.as_ref().and_then(|s| {
                let conn = crate::tracing::store::open_ro(self.trace_db_path.as_deref()?).ok()?;
                Some(crate::bus::swarm::record::worker_pool(&conn, s))
            });
            match pool {
                Some(p) => env.with_pool(p),
                None => env,
            }
        })
    }

    /// The Swarm screen's pane draws `App::sessions[selected]` (selection,
    /// search, key forwarding): keep `selected` on the session it shows.
    pub(crate) fn sync_swarm_pane_selection(&mut self) {
        if let Mode::Swarm(view) = &self.mode
            && let Some(i) = view.pane_session()
            && i < self.sessions.len()
        {
            self.selected = i;
        }
    }

    /// The agents agy cannot run with their tools (`plan::writing_agents`).
    fn swarm_writing_agents(&self, workspace: &std::path::Path) -> Vec<String> {
        self.swarm_catalog_facts(workspace).writing_agents
    }

    /// Re-reads the open Swarm screen now.
    fn refresh_swarm_board(&mut self) {
        let Mode::Swarm(view) = &self.mode else {
            return;
        };
        let env = self.swarm_board_env(view);
        let live = self.live_sessions_in(None);
        let writing = self.swarm_writing_agents(&view.current_workspace());
        if let Mode::Swarm(view) = &mut self.mode {
            view.writing_agents = writing;
            view.refresh(&live, env.as_ref(), crate::tracing::store::now_ns());
        }
        self.sync_swarm_pane_selection();
    }

    /// The Swarm screen's periodic read: a finished background read is put
    /// on the screen, and a due one starts on a thread, so the keyboard
    /// never waits on the store (without a store path, it reads in place).
    pub fn refresh_swarm_if_needed(&mut self, now: Instant) {
        let Mode::Swarm(view) = &mut self.mode else {
            return;
        };
        if view.poll_refresh() {
            self.sync_swarm_pane_selection();
        }
        let live = self.live_sessions_in(None);
        let due = match &mut self.mode {
            Mode::Swarm(view) => view.refresh_due(&live, now),
            _ => false,
        };
        if !due {
            return;
        }
        let Some(db) = self.trace_db_path.clone() else {
            self.refresh_swarm_board();
            return;
        };
        let Mode::Swarm(view) = &self.mode else {
            return;
        };
        let env = self.swarm_board_env(view);
        let ws = view.current_workspace();
        let writing = self.swarm_writing_agents(&ws);
        if let Mode::Swarm(view) = &mut self.mode {
            view.writing_agents = writing;
            view.refresh_in_background(&live, env.as_ref(), crate::tracing::store::now_ns(), db);
        }
    }

    /// What a Swarm screen action did, in the status bar (the screen has
    /// no footer of its own).
    fn set_swarm_status(&mut self, msg: String) {
        self.notice = Some(if msg.starts_with('✗') {
            Notice::error(msg)
        } else {
            Notice::info(msg)
        });
    }

    fn swarm_outcome(&mut self, outcome: swarm_board::Outcome, now: Instant) {
        use swarm_board::Outcome;
        let ws_path = match &self.mode {
            Mode::Swarm(v) => v.workspace.clone(),
            _ => return,
        };
        let now_ns = crate::tracing::store::now_ns();
        let db = self.trace_db_path.clone();
        let with_conn =
            |f: &dyn Fn(&rusqlite::Connection, &std::path::Path) -> Result<String, String>| {
                let db = db.as_deref().ok_or_else(|| "no trace store".to_string())?;
                let conn = crate::tracing::store::open_aux(db)?;
                f(&conn, db)
            };
        // the swarm the cursor is in: a workspace may run several
        let board_swarm: Option<String> = match &self.mode {
            Mode::Swarm(v) => v.swarm.as_ref().map(|s| s.id.clone()),
            _ => None,
        };
        let result: Option<Result<String, String>> = match outcome {
            Outcome::None => return,
            Outcome::Close => {
                self.mode = Mode::Main;
                return;
            }
            Outcome::Reload => None,
            Outcome::FocusPane(idx) => {
                if idx < self.sessions.len() {
                    self.selected = idx;
                    self.notice = Some(Notice::info(
                        "keys go to the session · ⌘L (Ctrl+Shift+L) returns to the swarm tree",
                    ));
                }
                return;
            }
            Outcome::Attach(idx) => {
                if idx < self.sessions.len() {
                    self.mode = Mode::Main;
                    self.selected = idx;
                    self.focus_pane();
                    self.notice = Some(Notice::info("F1 → Open swarm returns to the board"));
                }
                return;
            }
            Outcome::Start {
                goal,
                planner,
                workers,
                max_workers,
                isolation,
                gate,
                check,
                review,
                merge_gate,
            } => {
                let started = self.start_orchestrated_swarm(swarm_engine::StartSwarm {
                    review: Some(review),
                    merge_gate,
                    workspace: ws_path.clone(),
                    goal,
                    planner: Some(planner.as_str().to_string()),
                    max_workers,
                    isolation,
                    gate,
                    check,
                    workers: Some(
                        workers
                            .iter()
                            .map(|h| h.as_str())
                            .collect::<Vec<_>>()
                            .join(","),
                    ),
                });
                // a failed start brings the form back with the reason in it;
                // a started one puts the keyboard in the coordinator's chat
                if let Mode::Swarm(v) = &mut self.mode {
                    match &started {
                        Ok(s) => {
                            v.launch_started();
                            v.select_coordinator(&s.id);
                            v.pane_focused = true;
                        }
                        Err(e) => v.launch_failed(format!("✗ {e}")),
                    }
                }
                if started.is_ok() {
                    self.refresh_swarm_board();
                }
                Some(started.map(|s| {
                    let pool = workers
                        .iter()
                        .map(|h| h.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    if s.headless {
                        format!(
                            "{} is planning with {} · workers: {pool}",
                            s.id, s.planner_harness
                        )
                    } else {
                        format!(
                            "{} started: say the goal in the {} coordinator's chat · workers: {pool}",
                            s.id, s.planner_harness
                        )
                    }
                }))
            }
            Outcome::Verb { verb, task, notes } => Some(self.swarm_action_on(
                board_swarm.as_deref(),
                &ws_path,
                verb,
                task.as_deref(),
                notes.as_deref(),
                &crate::bus::swarm::record::Decider::TUI,
            )),
            Outcome::RetryTask {
                task_id,
                task,
                stop,
            } => {
                // its worker first, then the card, then back on the board
                if let Some(s) = stop.and_then(|i| self.sessions.get_mut(i)) {
                    s.kill();
                }
                let saved = with_conn(&|conn, db| {
                    crate::bus::swarm::record::update_plan_task(
                        conn,
                        Some(db),
                        &task_id,
                        &task,
                        now_ns,
                    )
                    .map(|_| String::new())
                });
                Some(saved.and_then(|_| {
                    self.swarm_action_on(
                        board_swarm.as_deref(),
                        &ws_path,
                        crate::bus::swarm::record::SwarmVerb::Retry,
                        Some(&task_id),
                        None,
                        &crate::bus::swarm::record::Decider::TUI,
                    )
                    .map(|done| {
                        format!(
                            "{done} on {}",
                            task.harness.as_deref().unwrap_or("the workers' harness")
                        )
                    })
                }))
            }
            Outcome::Reconnect { task_id, launch } => {
                Some(self.reconnect_swarm_worker(&task_id, &launch))
            }
            Outcome::CancelTask(task_id) => Some(with_conn(&|conn, db| {
                crate::bus::store::update_task(
                    conn,
                    Some(db),
                    &task_id,
                    "user",
                    crate::bus::TaskStatus::Cancelled,
                    None,
                    Some("cancelled by the operator".into()),
                    None,
                    None,
                    now_ns,
                )
                .map(|t| format!("cancelled `{}`", t.title))
            })),
            Outcome::StopSession(idx) => {
                self.hold_swarm_worker(idx);
                if let Some(s) = self.sessions.get_mut(idx) {
                    s.kill();
                }
                Some(Ok("worker stopped; r retries its task".into()))
            }
            Outcome::Send {
                to_launch,
                reply_to,
                topic,
                body,
                urgent,
            } => {
                let norm = crate::bus::store::normalize_workspace(&ws_path);
                let sent = with_conn(&|conn, db| {
                    crate::bus::store::send_message(
                        conn,
                        Some(db),
                        &norm,
                        "user",
                        to_launch.as_deref(),
                        &topic,
                        &body,
                        reply_to.as_deref(),
                        now_ns,
                    )
                    .map(|_| String::new())
                    .map_err(|e| e.to_string())
                });
                match sent {
                    Err(e) => Some(Err(e)),
                    Ok(_) => {
                        let prompt = if urgent {
                            format!("[URGENT from the operator]: {body}")
                        } else {
                            format!("[Message on {topic}]: {body}")
                        };
                        let req = match to_launch.as_deref() {
                            Some(target) => crate::bus::control::ControlRequest::WakeSession {
                                launch_id: target.to_string(),
                                prompt,
                            },
                            None => crate::bus::control::ControlRequest::WakeWorkspace {
                                workspace: norm.clone(),
                                prompt,
                                exclude: None,
                            },
                        };
                        let resp = self.handle_bus_control(req, now);
                        Some(Ok(match (resp.ok, resp.detail) {
                            (true, Some(d)) => format!("message sent · {d}"),
                            (true, None) => "message sent".into(),
                            (false, _) => format!(
                                "message sent; wake failed: {}",
                                resp.error.unwrap_or_default()
                            ),
                        }))
                    }
                }
            }
        };
        if let Some(r) = result {
            self.set_swarm_status(match r {
                Ok(m) => m,
                Err(e) => format!("✗ {e}"),
            });
        }
        self.last_swarm_engine_pass = None;
        self.refresh_swarm_board();
    }

    /// The mouse on the Swarm screen: a click on a tree row selects it, a
    /// click on a terminal in the pane types into it, and the wheel scrolls
    /// what it is over (the terminal's scrollback, a card's text or list, or
    /// the tree's cursor).
    fn swarm_mouse(&mut self, ev: MouseEvent) {
        let Mode::Swarm(view) = &mut self.mode else {
            return;
        };
        let drawn = view.drawn.get();
        let at = ratatui::layout::Position::new(ev.column, ev.row);
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => match view.click(ev.column, ev.row) {
                swarm_board::Click::FocusPane(idx) if idx < self.sessions.len() => {
                    self.selected = idx;
                    if let Some(s) = self.sessions.get_mut(idx) {
                        s.tracker.on_attach();
                    }
                    self.notice = Some(Notice::info(
                        "keys go to the session · ⌘L (Ctrl+Shift+L) returns to the swarm tree",
                    ));
                }
                swarm_board::Click::Row => self.sync_swarm_pane_selection(),
                _ => {}
            },
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = matches!(ev.kind, MouseEventKind::ScrollUp);
                if drawn.pane.contains(at) && view.pane_session().is_some() {
                    self.sync_swarm_pane_selection();
                    self.scroll_selected(if up { 3 } else { -3 });
                } else if drawn.pane.contains(at) {
                    // a card (Board, Task, Trace, Changes, Timeline, Log…)
                    if view.modal.is_none() && view.confirm.is_none() {
                        view.scroll_panel(if up { -3 } else { 3 });
                    }
                } else if drawn.tree.contains(at) && !view.text_entry_active() {
                    view.handle_key(KeyEvent::new(
                        if up { KeyCode::Up } else { KeyCode::Down },
                        KeyModifiers::NONE,
                    ));
                    self.sync_swarm_pane_selection();
                }
            }
            _ => {}
        }
    }

    fn open_new_session_in_dir(&mut self, dir: &std::path::Path, agent: Option<String>) {
        self.open_new_session_dialog(None);
        if let Mode::NewSession(d) = &mut self.mode {
            d.dir = dir.to_string_lossy().into_owned();
            d.dir_edited = true;
            d.dir_picker = dir_picker::DirPicker::for_path(&d.dir);
            d.agent = agent;
        }
    }

    fn memory_outcome(&mut self, outcome: memory_view::Outcome) {
        use memory_view::Outcome;
        match outcome {
            Outcome::None => {}
            Outcome::Close => self.mode = Mode::Main,
            Outcome::OpenUrl(url) => self.open_url(&url),
            Outcome::OpenPage(path) => self.open_markdown(&path),
            Outcome::Ask {
                harness,
                dir,
                message,
            } => {
                if let Err(e) = self.ask_memory(harness, dir, message)
                    && let Mode::Memory(view) = &mut self.mode
                {
                    view.error = Some(e);
                }
            }
        }
    }

    /// A new session on `harness`'s first profile, in `dir`, whose opening
    /// message is a question for the memory.
    fn ask_memory(
        &mut self,
        harness: crate::harness::Harness,
        dir: std::path::PathBuf,
        message: String,
    ) -> Result<(), String> {
        let mut profile = self
            .profiles
            .iter()
            .find(|p| crate::harness::Harness::detect(&p.command) == Some(harness))
            .cloned()
            .ok_or_else(|| format!("no profile runs {}", harness.as_str()))?;
        let opening = harness.opening_args(message);
        profile.args.extend(opening.iter().cloned());
        self.finish_dialog_launch(DialogLaunch {
            profile,
            dir,
            opening_args: opening,
            continued_from: Some("a memory question".into()),
            agent: None,
            link: None,
            attach: None,
            env: Vec::new(),
            launch_env: Default::default(),
        })
    }

    /// Opens a Markdown file in the viewer, over the current screen.
    /// Closing the viewer comes back to that screen.
    pub fn open_markdown(&mut self, path: &std::path::Path) {
        match markdown_view::MarkdownView::open(path) {
            Ok(view) => {
                let prev = std::mem::replace(&mut self.mode, Mode::Markdown(Box::new(view)));
                // A second open from inside the viewer keeps the original
                // return; only a first open stores where to come back to.
                if !matches!(prev, Mode::Markdown(_)) {
                    self.markdown_return = Some(Box::new(prev));
                }
            }
            Err(e) => self.notice = Some(Notice::error(e)),
        }
    }

    /// Opens rendered `text` in the viewer via a temporary `.md` file, over
    /// the current screen. Used for content that has no file of its own
    /// (a persona's instructions, a config asset, a workflow document).
    pub fn open_markdown_text(&mut self, stem: &str, text: &str) {
        let mut dir = self.workflows_runtime_dir();
        dir.push("markdown-view");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.notice = Some(Notice::error(format!("could not stage markdown view: {e}")));
            return;
        }
        let safe: String = stem
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let safe = if safe.is_empty() {
            "view".to_string()
        } else {
            safe
        };
        let path = dir.join(format!("{safe}.md"));
        if let Err(e) = std::fs::write(&path, text) {
            self.notice = Some(Notice::error(format!("could not stage markdown view: {e}")));
            return;
        }
        self.open_markdown(&path);
    }

    /// Whether `text` already reads as Markdown (else callers fence it as
    /// code so the viewer still renders it usefully).
    pub(crate) fn looks_like_markdown(text: &str) -> bool {
        let t = text.trim_start();
        t.starts_with('#')
            || t.starts_with('-')
            || t.starts_with('*')
            || t.starts_with('>')
            || t.starts_with("```")
            || t.starts_with("---")
            || t.contains("\n# ")
            || t.contains("\n## ")
    }

    /// The selected config asset as Markdown: the file itself when it is a
    /// Markdown file on disk, else the effective text (fenced when it is
    /// TOML or another non-Markdown format).
    pub(crate) fn config_viewer_target(asset: &crate::assets::Asset) -> Option<ViewerTarget> {
        if crate::markdown::is_markdown_path(&asset.path) && asset.path.is_file() {
            return Some(ViewerTarget::File(asset.path.clone()));
        }
        let text = asset.effective();
        if text.trim().is_empty() {
            return None;
        }
        let body =
            if crate::markdown::is_markdown_path(&asset.path) || Self::looks_like_markdown(&text) {
                text
            } else {
                format!("```toml\n{text}\n```\n")
            };
        Some(ViewerTarget::Text {
            stem: format!("config-{}", asset.id.replace('/', "-")),
            text: body,
        })
    }

    /// Opens the selected config asset in the native Markdown viewer.
    pub(crate) fn open_config_in_markdown(&mut self) {
        let target = match &self.mode {
            Mode::ConfigView(view) => view.selected_asset().map(Self::config_viewer_target),
            _ => None,
        };
        match target {
            Some(Some(ViewerTarget::File(path))) => self.open_markdown(&path),
            Some(Some(ViewerTarget::Text { stem, text })) => self.open_markdown_text(&stem, &text),
            _ => {
                self.notice = Some(Notice::info("nothing viewable: select a config item first"));
            }
        }
    }

    /// Opens the selected skill (package or native) in the viewer.
    pub(crate) fn open_skills_in_markdown(&mut self) {
        let target = match &self.mode {
            Mode::SkillsView(view) => view.markdown_target(),
            _ => None,
        };
        match target {
            Some(ViewerTarget::File(path)) => self.open_markdown(&path),
            Some(ViewerTarget::Text { stem, text }) => self.open_markdown_text(&stem, &text),
            None => {
                self.notice = Some(Notice::info("nothing viewable: select a skill first"));
            }
        }
    }

    /// Opens the selected runs-view row in the viewer: a loop run's Result
    /// tab is its final message, already Markdown. Anything else says what
    /// `m` needs.
    pub(crate) fn open_runs_result_in_markdown(&mut self) {
        let target = match &self.mode {
            Mode::RunsView(st) => st
                .selected_item()
                .and_then(|i| runs_view::result_target_for(&i.run, st.tab)),
            _ => None,
        };
        match target {
            Some(ViewerTarget::File(path)) => self.open_markdown(&path),
            Some(ViewerTarget::Text { stem, text }) => self.open_markdown_text(&stem, &text),
            None => {
                self.notice = Some(Notice::info(
                    "m shows a loop run's Result tab: select one first",
                ));
            }
        }
    }

    /// Opens the run on the Run screen in the viewer: its Result tab as
    /// Markdown, staged from the run's own answer.
    pub(crate) fn open_run_result_in_markdown(&mut self) {
        let target = match &self.mode {
            Mode::Run(st) => Some(self.result_viewer_target(st)),
            _ => None,
        };
        match target {
            Some(ViewerTarget::File(path)) => self.open_markdown(&path),
            Some(ViewerTarget::Text { stem, text }) => self.open_markdown_text(&stem, &text),
            None => {
                self.notice = Some(Notice::info("nothing viewable: open a run first"));
            }
        }
    }

    /// Opens the Library item under the cursor in the viewer: a skill's
    /// `SKILL.md`, a persona's file or instructions, or a flow's document.
    pub(crate) fn open_library_in_markdown(&mut self) {
        let target = self.library_viewer_target();
        match target {
            Some(ViewerTarget::File(path)) => self.open_markdown(&path),
            Some(ViewerTarget::Text { stem, text }) => self.open_markdown_text(&stem, &text),
            None => {
                self.notice = Some(Notice::info("no Markdown file for this row"));
            }
        }
    }

    fn markdown_outcome(&mut self, outcome: markdown_view::Outcome) {
        match outcome {
            markdown_view::Outcome::None => {}
            markdown_view::Outcome::Close => {
                self.mode = self
                    .markdown_return
                    .take()
                    .map(|m| *m)
                    .unwrap_or(Mode::Main)
            }
            markdown_view::Outcome::OpenUrl(url) => self.open_url(&url),
            markdown_view::Outcome::OpenEditor(path) => {
                self.request_editor(path, "markdown:view".into())
            }
        }
    }

    pub fn handle_mouse(&mut self, ev: MouseEvent, _now: Instant) {
        if self.command_overlay.is_some() || self.shortcut_probe.is_some() {
            return;
        }
        if self.sidebar_divider_mouse(&ev) {
            return;
        }
        if ev.kind == MouseEventKind::Down(MouseButton::Left) {
            let action = self
                .footer_controls
                .borrow()
                .iter()
                .find(|(r, _)| r.contains((ev.column, ev.row).into()))
                .map(|(_, id)| *id);
            if let Some(id) = action {
                self.execute_command(id, _now);
                return;
            }
        }
        if matches!(self.mode, Mode::Library(_)) {
            self.library_mouse(ev);
            return;
        }
        if matches!(self.mode, Mode::Swarm(_)) {
            self.swarm_mouse(ev);
            return;
        }
        if matches!(self.mode, Mode::Project(_)) {
            self.project_mouse(&ev);
            return;
        }
        if let Mode::Markdown(ref mut view) = self.mode {
            let outcome = view.handle_mouse(&ev);
            self.markdown_outcome(outcome);
            return;
        }
        if let Mode::TraceBrowser(ref mut browser) = self.mode {
            let delta = match ev.kind {
                MouseEventKind::ScrollUp => -3,
                MouseEventKind::ScrollDown => 3,
                _ => return,
            };
            // the wheel scrolls what it is over: the reader, or the list,
            // whose rows follow its cursor
            if browser.zoomed || ev.column >= browser.reader_x.get() {
                browser.scroll_reader(delta);
            } else {
                browser.step_level(delta);
            }
            return;
        }
        if let Mode::SkillsView(ref mut view) = self.mode {
            let delta = match ev.kind {
                MouseEventKind::ScrollUp => -3,
                MouseEventKind::ScrollDown => 3,
                _ => return,
            };
            match (view.focus, view.tab) {
                (SkillsPane::Skills, _) => view.step(delta),
                (SkillsPane::Detail, SkillsTab::Executions) => view.step_execution(delta),
                (SkillsPane::Detail, _) => {
                    view.scroll_offset = if delta < 0 {
                        view.scroll_offset.saturating_sub(3)
                    } else {
                        view.scroll_offset.saturating_add(3).min(view.max_scroll())
                    };
                }
            }
            return;
        }
        if let Mode::SessionRun(ref mut view) = self.mode {
            match ev.kind {
                MouseEventKind::ScrollUp => view.scroll = view.scroll.saturating_sub(3),
                MouseEventKind::ScrollDown => {
                    view.scroll = (view.scroll + 3).min(view.max_scroll.get())
                }
                _ => {}
            }
            return;
        }
        if let Mode::Run(ref mut view) = self.mode {
            match ev.kind {
                MouseEventKind::ScrollUp => view.scroll = view.scroll.saturating_sub(3),
                MouseEventKind::ScrollDown => {
                    view.scroll = (view.scroll + 3).min(view.max_scroll.get())
                }
                _ => {}
            }
            return;
        }
        if let Mode::RunsView(ref mut view) = self.mode {
            match ev.kind {
                MouseEventKind::ScrollUp => view.scroll = view.scroll.saturating_sub(3),
                MouseEventKind::ScrollDown => view.scroll += 3,
                _ => {}
            }
            return;
        }
        if let Mode::ConfigView(ref mut view) = self.mode {
            let delta = match ev.kind {
                MouseEventKind::ScrollUp => -3,
                MouseEventKind::ScrollDown => 3,
                _ => return,
            };
            match view.focus {
                ConfigPane::List => view.step(delta, &self.loop_registry),
                ConfigPane::Detail => view.scroll(delta),
            }
            return;
        }
        if let Mode::SessionHistory(ref mut history) = self.mode {
            if matches!(ev.kind, MouseEventKind::ScrollUp) {
                history.scroll_offset = history.scroll_offset.saturating_sub(3);
            } else if matches!(ev.kind, MouseEventKind::ScrollDown) {
                history.scroll_offset = history
                    .scroll_offset
                    .saturating_add(3)
                    .min(history.max_scroll());
            }
            return;
        }
        // Mouse handling is scoped to Control (sidebar preview scroll) and
        // Attached (the pane showing a live child): during the NewSession
        // dialog or a Confirm prompt the pane underneath must not react to
        // clicks/drags/wheel meant for the dialog.
        if !matches!(self.mode, Mode::Main) {
            return;
        }
        match ev.kind {
            MouseEventKind::Moved => self.hover_at(ev.column, ev.row),
            // the text under the pointer moves: look again on the next move
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => self.hover = None,
            _ => {}
        }
        // Left click on a sidebar row selects that session (and follows it
        // when attached). Only a fresh Down, never a drag that slid over.
        if !self.sidebar_hidden
            && matches!(ev.kind, MouseEventKind::Down(MouseButton::Left))
            && self.selection.as_ref().is_none_or(|a| !a.dragging)
            && ev.column > 0
            && ev.column < self.sidebar_cols().saturating_sub(1)
        {
            let (agents_rect, history_rect) = ui::sidebar_areas_h(
                self.terminal_size.0,
                self.history_sessions.len(),
                self.sidebar_cols(),
                self.history_rows,
            );
            if ev.row >= agents_rect.y && ev.row < agents_rect.y + agents_rect.height {
                if ev.row > agents_rect.y
                    && ev.row < agents_rect.y + agents_rect.height.saturating_sub(1)
                {
                    // the list draws a session under a harness on two rows
                    let lines = self.agent_lines();
                    let visible = usize::from(agents_rect.height.saturating_sub(2));
                    let heights = ui::agent_row_heights(&lines);
                    let start = self.agents_start(&lines, &heights, visible);
                    let at =
                        ui::agent_line_at(&heights, start, usize::from(ev.row - agents_rect.y - 1));
                    if let Some(at) = at
                        && lines.get(at).is_some_and(|l| l.kind.selectable())
                    {
                        // a heading anywhere, an agent on its arrow column
                        let line = &lines[at];
                        let fold_click = matches!(line.kind, agents_list::AgentKind::Header(_))
                            || (line.is_owner()
                                && line.children > 0
                                && ev.column == ui::agent_arrow_column(line));
                        self.select_agent_line(&lines, at);
                        if fold_click {
                            self.toggle_agent_fold();
                            return;
                        }
                        // a session row takes the keyboard to its pane,
                        // the way a tab click does; any other row keeps
                        // it in the list
                        if matches!(line.kind, agents_list::AgentKind::Session(_)) {
                            self.focus_pane();
                        } else {
                            self.focus = Focus::List;
                        }
                    }
                }
                return;
            } else if ev.row >= history_rect.y && ev.row < history_rect.y + history_rect.height {
                if ev.row > history_rect.y
                    && ev.row < history_rect.y + history_rect.height.saturating_sub(1)
                {
                    let visible = usize::from(history_rect.height.saturating_sub(2));
                    let row = usize::from(ev.row - history_rect.y - 1);
                    let idx = ui::sidebar_window(
                        self.selected_history,
                        self.history_sessions.len(),
                        visible,
                    ) + row;
                    if idx < self.history_sessions.len() {
                        self.sidebar_section = SidebarSection::History;
                        self.selected_history = idx;
                    }
                }
                return;
            }
        }
        // A live left-button drag must be able to finish even if the
        // terminating Drag/Up event lands outside the pane (e.g. the mouse
        // slid into the adjacent sidebar): clamp into the pane instead of
        // dropping the event, so the drag can't get stranded with
        // `dragging: true` and a frozen highlight. Any other out-of-pane
        // event is still dropped -- the sidebar stays keyboard-driven.
        // Keyed to an active LOCAL drag: `self.selection`'s `dragging` flag
        // is only ever set true from the local (non-agent-owned) branch
        // below, so this is already local-drag-specific.
        let dragging = self.selection.as_ref().is_some_and(|a| a.dragging);
        let finalizing_drag = dragging
            && matches!(
                ev.kind,
                MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
            );
        let pane_pos =
            ui::pane_local_with_sidebar(ev.column, ev.row, self.pane_size, self.side_w());
        let (lcol, lrow) = match pane_pos {
            Some(p) => p,
            None if finalizing_drag => {
                ui::pane_clamped_with_sidebar(ev.column, ev.row, self.pane_size, self.side_w())
            }
            // Wheel gestures should scroll the selected session even when
            // the pointer is over the sidebar. This is especially important
            // for macOS trackpads: the pointer often stays parked over the
            // session list while the user performs a two-finger scroll.
            // Child mouse protocols remain pane-scoped, so an out-of-pane
            // wheel is always handled locally.
            None if matches!(
                ev.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            ) =>
            {
                if !self.sidebar_hidden && ev.column < self.sidebar_cols() {
                    // over the Agents list a wheel scrolls the list when it
                    // overflows, else the selected session (a trackpad often
                    // rests there); History scrolls
                    let (agents_rect, history_rect) = ui::sidebar_areas_h(
                        self.terminal_size.0,
                        self.history_sessions.len(),
                        self.sidebar_cols(),
                        self.history_rows,
                    );
                    if ev.row < history_rect.y
                        && self.scroll_agents_list(
                            agents_rect,
                            if matches!(ev.kind, MouseEventKind::ScrollUp) {
                                -3
                            } else {
                                3
                            },
                        )
                    {
                        return;
                    }
                    if ev.row >= history_rect.y && !self.history_sessions.is_empty() {
                        let delta = if matches!(ev.kind, MouseEventKind::ScrollUp) {
                            -1
                        } else {
                            1
                        };
                        if delta > 0 {
                            self.selected_history =
                                (self.selected_history + 1).min(self.history_sessions.len() - 1);
                        } else {
                            self.selected_history = self.selected_history.saturating_sub(1);
                        }
                        return;
                    }
                }
                let delta = if matches!(ev.kind, MouseEventKind::ScrollUp) {
                    3
                } else {
                    -3
                };
                self.scroll_selected(delta);
                return;
            }
            None => return,
        };
        // a click in the pane, when it shows a session, takes the keyboard
        if matches!(ev.kind, MouseEventKind::Down(MouseButton::Left))
            && self.focus == Focus::List
            && self.pane_shows_session()
        {
            self.focus_pane();
        }
        let attached = self.focus == Focus::Pane;
        let shift = ev.modifiers.contains(KeyModifiers::SHIFT);
        // read child terminal state up front so no borrow is held across
        // the mutating calls below
        let Some((mouse_mode, enc, alt, app_cursor, codex_local_scroll)) =
            self.sessions.get(self.selected).map(|s| {
                let sc = s.parser.screen();
                let configured_provider = s
                    .profile
                    .tracing
                    .as_ref()
                    .and_then(|t| t.provider.as_deref());
                let codex = configured_provider == Some("codex")
                    || crate::harness::Harness::detect(&s.profile.command)
                        == Some(crate::harness::Harness::Codex);
                (
                    sc.mouse_protocol_mode(),
                    sc.mouse_protocol_encoding(),
                    sc.alternate_screen(),
                    sc.application_cursor(),
                    codex,
                )
            })
        else {
            return;
        };
        match ev.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = matches!(ev.kind, MouseEventKind::ScrollUp);
                match route_wheel(shift, attached, mouse_mode, alt, codex_local_scroll) {
                    WheelRoute::Local => {
                        if let Some(s) = self.sessions.get_mut(self.selected) {
                            s.scroll_by(if up { 3 } else { -3 });
                        }
                    }
                    WheelRoute::Forward => {
                        if let Some(bytes) = encode_mouse(ev.kind, lcol, lrow, mouse_mode, enc) {
                            self.forward_bytes(&bytes);
                        }
                    }
                    WheelRoute::Arrows => {
                        let seq: &[u8] = match (up, app_cursor) {
                            (true, false) => b"\x1b[A",
                            (true, true) => b"\x1bOA",
                            (false, false) => b"\x1b[B",
                            (false, true) => b"\x1bOB",
                        };
                        self.forward_bytes(&seq.repeat(3));
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left)
            | MouseEventKind::Drag(MouseButton::Left)
            | MouseEventKind::Up(MouseButton::Left) => {
                let is_up = matches!(ev.kind, MouseEventKind::Up(_));
                // Ownership is decided fresh at Down (agent owns the mouse
                // when attached + it asked for events, unless Shift forces
                // local selection -- the iTerm2 rule) and then latched in
                // `drag_owner` for the rest of the drag. Without this, a
                // modifier change mid-drag (e.g. releasing Shift) would let
                // this same computation -- re-run per event, from that
                // event's own shift flag -- retarget the Drag/Up to the
                // child, stranding a local drag with `dragging: true` still
                // set (and, worse, a later unrelated out-of-pane Up could
                // then clamp and finalize that stale selection). Latching
                // at Down means Drag/Up always follow where the drag
                // started, regardless of the shift flag on those events.
                // A press on a link is agent-mux's whoever owns the mouse
                // (the outer terminal never sees it): the release on the
                // same cell opens it. Alt keeps its click-to-move meaning.
                if matches!(ev.kind, MouseEventKind::Down(_)) {
                    self.link_click = None;
                    if !ev.modifiers.contains(KeyModifiers::ALT)
                        && let Some(s) = self.sessions.get_mut(self.selected)
                    {
                        let (len, offset) = s.scroll_view();
                        let pos = Pos {
                            row: selection::abs_row(len, offset, lrow),
                            col: lcol,
                        };
                        self.link_click = pane_link(s, len, pos).map(|url| (s.id, pos, url));
                    }
                }
                let agent_owns = match ev.kind {
                    MouseEventKind::Down(_) => {
                        let owns = attached
                            && !shift
                            && mouse_mode != vt100::MouseProtocolMode::None
                            && self.link_click.is_none();
                        self.drag_owner = Some(if owns {
                            DragOwner::Agent
                        } else {
                            DragOwner::Local
                        });
                        owns
                    }
                    _ => matches!(self.drag_owner, Some(DragOwner::Agent)),
                };
                if agent_owns {
                    if let Some(bytes) = encode_mouse(ev.kind, lcol, lrow, mouse_mode, enc) {
                        self.forward_bytes(&bytes);
                    }
                } else if let Some(s) = self.sessions.get(self.selected) {
                    let (len, offset) = s.scroll_view();
                    let session_id = s.id;
                    let pos = Pos {
                        row: selection::abs_row(len, offset, lrow),
                        col: lcol,
                    };
                    match ev.kind {
                        MouseEventKind::Down(_) => {
                            let alt = ev.modifiers.contains(KeyModifiers::ALT);
                            if attached && alt && offset == 0 {
                                let (cur_row, cur_col) = s.parser.screen().cursor_position();
                                let mut seq = Vec::new();
                                if lrow < cur_row {
                                    seq.extend(b"\x1b[A".repeat((cur_row - lrow) as usize));
                                } else if lrow > cur_row {
                                    seq.extend(b"\x1b[B".repeat((lrow - cur_row) as usize));
                                }
                                if lcol < cur_col {
                                    seq.extend(b"\x1b[D".repeat((cur_col - lcol) as usize));
                                } else if lcol > cur_col {
                                    seq.extend(b"\x1b[C".repeat((lcol - cur_col) as usize));
                                }
                                if !seq.is_empty() {
                                    self.forward_bytes(&seq);
                                }
                                return;
                            }
                            self.selection = Some(ActiveSelection {
                                session_id,
                                sel: Selection::new(pos),
                                dragging: true,
                            });
                        }
                        MouseEventKind::Drag(_) => {
                            if let Some(a) = self.selection.as_mut().filter(|a| a.dragging) {
                                a.sel.head = pos;
                            }
                        }
                        _ => {
                            // release: apply the final position (a
                            // throttled terminal may not have sent a Drag
                            // for it), finish the drag, then copy-on-select
                            // or clear
                            let finished = self.selection.take_if(|a| a.dragging);
                            if let Some(mut a) = finished {
                                a.sel.head = pos;
                                a.dragging = false;
                                if a.sel.is_empty() {
                                    // plain click: selection stays cleared,
                                    // and a link pressed here opens
                                    if let Some((_, _, url)) = self
                                        .link_click
                                        .take()
                                        .filter(|(id, at, _)| *id == session_id && *at == pos)
                                    {
                                        self.open_link(&url);
                                    }
                                } else {
                                    self.selection = Some(a);
                                    self.copy_selection();
                                }
                            }
                        }
                    }
                }
                if is_up {
                    self.drag_owner = None;
                    self.link_click = None;
                }
            }
            _ => {
                // other buttons: forward when the agent owns the mouse
                if attached
                    && !shift
                    && let Some(bytes) = encode_mouse(ev.kind, lcol, lrow, mouse_mode, enc)
                {
                    self.forward_bytes(&bytes);
                }
            }
        }
    }

    fn apply(&mut self, action: Action, key: &KeyEvent, _now: Instant) {
        match action {
            Action::None => {}
            Action::Quit => self.should_quit = true,
            Action::EnterConfirmQuit => self.mode = Mode::ConfirmQuit,
            Action::ResizeSidebar(by) => self.resize_sidebar(by),
            Action::ResizeHistory(by) => self.resize_history(by),
            Action::ToggleSidebar => self.toggle_sidebar(),
            Action::MoveDown => {
                self.selection = None;
                if self.sidebar_hidden {
                    if let Some(i) = self.adjacent_listed_session(1, false) {
                        self.selected = i;
                    }
                } else if self.sidebar_section == SidebarSection::History {
                    if !self.history_sessions.is_empty() {
                        self.selected_history =
                            (self.selected_history + 1).min(self.history_sessions.len() - 1);
                    }
                } else if self.sidebar_section == SidebarSection::Workflows {
                    // the section's own selection (its rows live in the Library now)
                    let rows = self.workflow_rows();
                    if !rows.is_empty() {
                        self.selected_workflow = (self.selected_workflow + 1).min(rows.len() - 1);
                        self.workflow_anchor = rows.get(self.selected_workflow).cloned();
                    }
                } else if self.sidebar_section == SidebarSection::Loops {
                    let n = self.loop_registry.loops.len();
                    if n > 0 {
                        self.selected_loop = (self.selected_loop + 1).min(n - 1);
                    }
                } else if self.sidebar_section == SidebarSection::Agents {
                    let n = self.skills.len();
                    if n > 0 {
                        self.selected_agent = (self.selected_agent + 1).min(n - 1);
                    }
                } else if !self.move_agent_cursor(1) && !self.history_sessions.is_empty() {
                    // past the last agent: into History
                    self.sidebar_section = SidebarSection::History;
                    self.selected_history = 0;
                }
            }
            Action::MoveUp => {
                self.selection = None;
                if self.sidebar_hidden {
                    if let Some(i) = self.adjacent_listed_session(-1, false) {
                        self.selected = i;
                    }
                } else if self.sidebar_section == SidebarSection::History {
                    if self.selected_history > 0 {
                        self.selected_history -= 1;
                    } else {
                        // back onto the last agent row
                        let lines = self.agent_lines();
                        if let Some(last) = lines.iter().rposition(|l| l.kind.selectable()) {
                            self.select_agent_line(&lines, last);
                        }
                    }
                } else if self.sidebar_section == SidebarSection::Workflows {
                    self.selected_workflow = self.selected_workflow.saturating_sub(1);
                    self.workflow_anchor =
                        self.workflow_rows().get(self.selected_workflow).cloned();
                } else if self.sidebar_section == SidebarSection::Loops {
                    self.selected_loop = self.selected_loop.saturating_sub(1);
                } else if self.sidebar_section == SidebarSection::Agents {
                    self.selected_agent = self.selected_agent.saturating_sub(1);
                } else {
                    self.move_agent_cursor(-1);
                }
            }
            Action::ToggleSessionGroup => self.toggle_selected_group(),
            Action::ToggleAgentFold => self.toggle_agent_fold(),
            Action::FoldAgent => self.fold_agent(),
            Action::UnfoldAgent => self.unfold_agent(),
            Action::ToggleSidebarSection => {
                if self.sidebar_hidden {
                    if let Some(i) = self.adjacent_listed_session(1, true) {
                        self.selected = i;
                    }
                } else if self.sidebar_section == SidebarSection::History {
                    // back to the Agents list, on the row it left
                    self.sidebar_section = self.list_section;
                } else {
                    self.list_section = self.sidebar_section;
                    self.sidebar_section = SidebarSection::History;
                }
            }
            Action::OpenAbout => self.open_about(),
            Action::MemoryKey => {
                if let Mode::Memory(view) = &mut self.mode {
                    let outcome = view.handle_key(key);
                    self.memory_outcome(outcome);
                }
            }
            Action::FactoryKey => self.handle_factory_key(key),
            Action::ProjectKey => self.handle_project_key(key),
            Action::WorkspacesKey => {
                if let Mode::Workspaces(view) = &mut self.mode {
                    let outcome = view.handle_key(key);
                    self.workspaces_outcome(outcome);
                }
            }
            Action::SwarmKey => {
                if let Mode::Swarm(view) = &mut self.mode {
                    let outcome = view.handle_key(*key);
                    if let Some(msg) = view.status_msg.take() {
                        self.notice = Some(Notice::info(msg));
                    }
                    self.swarm_outcome(outcome, _now);
                }
                self.sync_swarm_pane_selection();
            }
            Action::LangfuseKey => {
                if let Mode::Langfuse(view) = &mut self.mode {
                    let outcome = view.handle_key(key);
                    self.langfuse_outcome(outcome);
                }
            }
            Action::MarkdownKey => {
                if let Mode::Markdown(view) = &mut self.mode {
                    let outcome = view.handle_key(key);
                    self.markdown_outcome(outcome);
                }
            }
            Action::AboutKey => {
                if let Mode::About(state) = &mut self.mode {
                    let page = state.viewport_rows.get().max(1) as isize;
                    match key.code {
                        KeyCode::Down | KeyCode::Char('j') => state.scroll(1),
                        KeyCode::Up | KeyCode::Char('k') => state.scroll(-1),
                        KeyCode::PageDown | KeyCode::Char(' ') => state.scroll(page),
                        KeyCode::PageUp => state.scroll(-page),
                        KeyCode::Home => state.scroll_offset = 0,
                        KeyCode::End => state.scroll_offset = state.max_scroll(),
                        _ => {}
                    }
                }
            }
            Action::LoopRunNow => self.run_selected_loop_now(),
            Action::LoopTogglePause => self.toggle_selected_loop_pause(),
            Action::OpenNewLoop => self.open_scheduled_editor(None, None),
            Action::EditLoop => {
                let entry = self.selected_loop().cloned();
                // an agent whose task is a skill or a prompt is edited with
                // its task; a pattern's loop in the scheduled editor
                let own_task = entry.as_ref().and_then(|e| e.agent.clone()).filter(|name| {
                    crate::agents::Catalog::load(&self.library_root(), None)
                        .entry(name)
                        .and_then(|x| x.spec.as_ref())
                        .and_then(|s| s.task.as_ref())
                        .is_some_and(|t| !matches!(t.body(), crate::agents::TaskBody::Pattern(_)))
                });
                match (own_task, entry) {
                    (Some(name), _) => self.open_persona_editor(&name),
                    (None, Some(e)) => self.open_scheduled_editor(Some(e.id), None),
                    (None, None) => {}
                }
            }
            Action::EnterConfirmRemoveLoop => {
                if matches!(self.mode, Mode::ConfirmRemoveLoop) {
                    self.remove_selected_loop();
                    self.mode = Mode::Main;
                } else if self.selected_loop().is_some() {
                    self.mode = Mode::ConfirmRemoveLoop;
                }
            }
            Action::ToggleKillSwitch => self.toggle_kill_switch(),
            Action::OpenSkillsView => self.open_skills_view(),
            Action::OpenLibrary => self.open_library(library::Section::Flows),
            Action::LibraryKey => self.handle_library_key(key),
            Action::SkillsKey => self.handle_skills_key(key),
            Action::OpenConfigView => self.open_config_view(),
            Action::ConfigKey => self.handle_config_key(key),
            Action::OpenWorkflowRun => self.open_workflow_run(),
            Action::OpenWorkflowPlan => self.open_workflow_plan(),
            Action::OpenFlowBuilder => self.open_flow_builder_new(),
            Action::OpenFlowBuilderSelected => self.open_flow_builder_selected(),
            Action::DeleteWorkflowRow => self.delete_selected_workflow_row(),
            Action::AgentEditorKey => self.handle_agent_editor_key(key),
            Action::OpenLoopBuilder => self.open_task_library(false),
            Action::OpenLoopBuilderNew => self.open_task_library(true),
            Action::EditWorkflow => self.edit_selected_workflow(),
            Action::CancelWorkflow => self.cancel_selected_workflow(),
            // on a scheduled agent's row, its newest run
            Action::OpenRunsView => match self.selected_loop().map(|l| l.id.clone()) {
                Some(id) if self.sidebar_section == SidebarSection::Loops => {
                    self.open_runs_view_on_loop(&id)
                }
                _ => self.open_runs_view(),
            },
            Action::OpenSwarmGroup => {
                if let Some(agents_list::AgentKind::Run(k)) = self.agent_row()
                    && let Some(id) = k.strip_prefix("swarm:")
                {
                    let id = id.to_string();
                    self.open_swarm_view_on(&id);
                }
            }
            Action::ConfirmDeleteSwarm => {
                if let Some(agents_list::AgentKind::Run(k)) = self.agent_row()
                    && let Some(id) = k.strip_prefix("swarm:")
                {
                    let id = id.to_string();
                    match self.swarm_delete_confirm(&id) {
                        Ok(c) => {
                            self.command_overlay = Some(commands::Overlay::DeleteSwarm {
                                swarm_id: id,
                                question: c.question(),
                            })
                        }
                        Err(e) => self.notice = Some(Notice::error(e)),
                    }
                }
            }
            Action::RunsKey => self.handle_runs_view_key(key),
            Action::RunScreenKey => self.handle_run_screen_key(key),
            Action::SessionScreenKey => self.handle_session_screen_key(key),
            Action::OpenSessionScreen => {
                self.open_session_screen();
            }
            Action::OpenInbox => self.open_inbox(),
            Action::InboxKey => self.handle_inbox_key(key),
            Action::WorkflowDialogKey => self.handle_workflow_dialog_key(key),
            Action::OpenSkillLauncher => {
                let Some(skill) = self.selected_agent() else {
                    return;
                };
                // Singleton: a running agent session is attached to, never
                // relaunched; the harness can only change once it is closed.
                if let Some(idx) = self.running_skill_session(&skill.id) {
                    self.attach_to_session(idx);
                } else {
                    let state = SkillLauncherState::for_skill_in_workspace(
                        skill,
                        self.skill_launcher_workspace(),
                    );
                    self.mode = Mode::SkillLauncher(state);
                }
            }
            Action::SkillLauncherKey => self.handle_skill_launcher_key(key),
            // (the Library's picker opens the launcher through
            // `open_skill_launcher_on`, below)
            Action::RestartHistorySession => {
                if let Some(summary) = self.history_sessions.get(self.selected_history).cloned() {
                    self.resume_history_session(&summary);
                }
            }
            Action::ToggleHistoryAllProjects => {
                self.history_all_projects = !self.history_all_projects;
                self.reload_history_sessions();
            }
            Action::SelectSession(idx) => {
                // The digits count the rows the tree draws, so the number
                // beside a session is the number that selects it. With the
                // sidebar hidden nothing is drawn and the flat list stands.
                let target = if self.sidebar_hidden {
                    (idx < self.sessions.len()).then_some(idx)
                } else {
                    // the digits count sessions in the Agents list's order
                    self.agent_lines()
                        .iter()
                        .filter_map(|l| match l.kind {
                            agents_list::AgentKind::Session(i) => Some(i),
                            _ => None,
                        })
                        .nth(idx)
                };
                if let Some(target) = target {
                    self.selection = None;
                    self.selected = target;
                    self.sidebar_section = SidebarSection::Active;
                    self.agent_focus = None;
                }
            }
            Action::FocusPane => self.focus_pane(),
            Action::ForwardBytes(bytes) => {
                self.snap_selected_to_live();
                self.forward_bytes(&bytes);
            }
            Action::OpenNewSession | Action::NewSessionFromHarness => {
                let p = self.harness_under_cursor();
                self.open_new_session_dialog(p);
            }
            Action::EditPersona => {
                if let Some(agents_list::AgentKind::Persona(name)) = self.agent_focus().cloned() {
                    self.open_persona_editor(&name);
                }
            }
            Action::ForkSession => self.open_handoff_dialog(self.selected),
            Action::RunAgent => {
                if let Some(agents_list::AgentKind::Persona(name)) = self.agent_focus().cloned() {
                    self.open_agent_session(&name);
                }
            }
            Action::OpenNewAgent => self.open_new_agent(),
            Action::NewAgentKey => self.handle_new_agent_key(key),
            Action::OpenHelp => self.command_overlay = Some(commands::Overlay::Help(0)),
            Action::EnterConfirmKill => self.mode = Mode::ConfirmKill,
            Action::KillSelected => {
                self.hold_swarm_worker(self.selected);
                if let Some(s) = self.sessions.get_mut(self.selected) {
                    s.kill();
                }
                self.mode = Mode::Main;
                let _ = self.save_active_sessions();
            }
            Action::Restart => {
                self.mode = Mode::Main;
                self.restart_requested = true;
                self.should_quit = true;
            }
            Action::EnterConfirmCloseAll => {
                if self.sessions.is_empty() {
                    self.notice = Some(Notice::info("No session available"));
                } else {
                    self.mode = Mode::ConfirmCloseAll;
                }
            }
            Action::CloseAllSessions => {
                self.mode = Mode::Main;
                self.close_all_sessions();
            }
            Action::RemoveSelected => {
                self.selection = None;
                if self.selected < self.sessions.len() {
                    self.sessions.remove(self.selected);
                    if self.selected >= self.sessions.len() {
                        self.selected = self.sessions.len().saturating_sub(1);
                    }
                    if self.sessions.is_empty() && !self.history_sessions.is_empty() {
                        self.sidebar_section = SidebarSection::History;
                    }
                    let _ = self.save_active_sessions();
                }
            }
            Action::RemoveExited => {
                let before = self.sessions.len();
                let now = Instant::now();
                self.sessions
                    .retain(|session| !matches!(session.status(now), Status::Exited(_)));
                if self.sessions.len() != before {
                    self.selection = None;
                    self.selected = self.selected.min(self.sessions.len().saturating_sub(1));
                    if self.sessions.is_empty() && !self.history_sessions.is_empty() {
                        self.sidebar_section = SidebarSection::History;
                    }
                    let _ = self.save_active_sessions();
                }
            }
            Action::OpenSessionHistory => {
                let cur_dir = self
                    .sessions
                    .get(self.selected)
                    .map(|s| s.dir.clone())
                    .or_else(|| std::env::current_dir().ok());
                let mut state = HistoryState::new(cur_dir.as_deref());
                state.steps = self.project_step_badges();
                self.mode = Mode::SessionHistory(state);
            }
            Action::HistoryKey => self.handle_history_key(key),
            Action::OpenTraceBrowser => self.open_trace_browser(),
            Action::CycleTraceStrip => self.cycle_trace_strip(),
            Action::BrowserKey => self.handle_browser_key(key),
            Action::RespawnSelected => {
                self.selection = None;
                self.respawn_selected();
            }
            Action::ToggleTracing => self.toggle_selected_tracing(),
            Action::BackToMain => self.mode = Mode::Main,
            Action::DialogKey => self.handle_dialog_key(key),
        }
    }

    /// Writes `bytes` to the selected session. Returns `true` if the write
    /// succeeded (or there was no selected session to write to -- a no-op
    /// counts as success for callers deciding whether to proceed), `false`
    /// if the write failed. On failure this already applies the full spec
    /// consequence (status-bar error, session marked Exited, the keyboard
    /// back in the list) -- callers must not refocus the pane or otherwise
    /// treat the session as still live when this returns `false`.
    fn forward_bytes(&mut self, bytes: &[u8]) -> bool {
        if let Some(s) = self.sessions.get_mut(self.selected)
            && let Err(e) = s.write_bytes(bytes)
        {
            // spec: write failure -> status-bar error, session Exited
            self.notice = Some(Notice::error(format!(
                "write to '{}' failed: {e}",
                s.profile.name
            )));
            s.tracker.on_exit(None);
            // this path marks Exited with no PtyExit event ever arriving —
            // the tracing pipeline must still learn about it
            if let Some(trace) = &s.trace {
                trace.mark_exited(None);
            }
            self.mode = Mode::Main;
            self.focus = Focus::List;
            return false;
        }
        true
    }

    /// Spec: any keystroke forwarded while scrolled first snaps the view
    /// back to the live bottom, like every terminal emulator.
    fn snap_selected_to_live(&mut self) {
        if let Some(s) = self.sessions.get_mut(self.selected)
            && s.scrolled() > 0
        {
            s.scroll_to_bottom();
        }
    }

    fn handle_dialog_key(&mut self, key: &KeyEvent) {
        let Mode::NewSession(dialog) = &mut self.mode else {
            return;
        };
        match dialog.handle_key(key, &self.profiles) {
            DialogResult::Consumed => {}
            DialogResult::Cancel => self.mode = Mode::Main,
            DialogResult::Submit => {
                // a copy: preparing an agent needs the App itself
                let dialog = dialog.clone();
                let mut profile = match self.profiles.get(dialog.profile_idx) {
                    Some(p) => p.clone(),
                    None => return,
                };
                let mut launch_env = match dialog.launch_env() {
                    Ok(v) => v,
                    Err(e) => {
                        let Mode::NewSession(dialog) = &mut self.mode else {
                            return;
                        };
                        dialog.error = Some(e);
                        return;
                    }
                };
                // saved first: a launch that cannot save them does not start
                if !launch_env.is_empty() && dialog.remember_env != RememberEnv::No {
                    let scope = match dialog.remember_env {
                        RememberEnv::Profile => {
                            crate::session_env::Scope::Profile(profile.name.clone())
                        }
                        _ => crate::session_env::Scope::All,
                    };
                    if let Err(e) = self.remember_session_env(&scope, &launch_env) {
                        let Mode::NewSession(dialog) = &mut self.mode else {
                            return;
                        };
                        dialog.error = Some(e);
                        return;
                    }
                    // the session reads them from the saved tables, as the
                    // next one will
                    launch_env.clear();
                }
                let mut p_tracing = profile.tracing.unwrap_or_default();
                if dialog.guard_available() {
                    match dialog.budget() {
                        Ok((cost, turns)) => {
                            p_tracing.max_cost_usd = cost;
                            p_tracing.max_turns = turns;
                        }
                        Err(e) => {
                            let Mode::NewSession(dialog) = &mut self.mode else {
                                return;
                            };
                            dialog.error = Some(e);
                            return;
                        }
                    }
                }
                p_tracing.enabled = Some(dialog.tracing_enabled);
                p_tracing.content_mode = Some(dialog.content_mode.to_string());
                p_tracing.backend = Some(dialog.backend.as_str().to_string());
                profile.tracing = Some(p_tracing);
                // options become real arguments before planning, so the
                // trace planner sees --continue / -p / --resume and can
                // decide about session-id injection on the same command
                // line the CLI will get
                let dir = resolve_working_dir(&dialog.dir);
                let agent = match dialog.agent.as_deref() {
                    Some(name) => match self.session_agent(name, dialog.harness, &dir) {
                        Ok(a) => Some(a),
                        Err(e) => {
                            let Mode::NewSession(dialog) = &mut self.mode else {
                                return;
                            };
                            dialog.error = Some(e);
                            return;
                        }
                    },
                    None => None,
                };
                // what this launch alone sends first, left out of a save
                let mut opening_args: Vec<String> = Vec::new();
                let continued_from = dialog.handoff.and_then(|from| {
                    self.sessions.iter().find(|s| s.id == from).map(|s| {
                        let folder = s
                            .dir
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        format!("{} · {folder}", s.profile.name)
                    })
                });
                let handoff = match dialog.handoff {
                    Some(from) => match self.session_handoff(from, dialog.harness, &dir) {
                        Ok(h) => Some(h),
                        Err(e) => {
                            let Mode::NewSession(dialog) = &mut self.mode else {
                                return;
                            };
                            dialog.error = Some(e);
                            return;
                        }
                    },
                    None => None,
                };
                let attach =
                    self.resume_last_attach(&dialog, &profile, &dir, agent.is_some(), &handoff);
                let env: Vec<(String, String)> = agent
                    .as_ref()
                    .map(|(plan, _)| plan.env.clone())
                    .unwrap_or_default();
                if let Some(harness) = dialog.harness {
                    let mut options = dialog.launch_options();
                    if options.model.is_none() {
                        options.model = agent.as_ref().and_then(|a| a.0.model.clone());
                    }
                    // the same harness copies the conversation itself
                    if let Some(crate::handoff::Continue::Fork(id)) = &handoff {
                        options.resume = crate::harness::Resume::Fork(id.clone());
                    }
                    if !options.is_empty() {
                        profile.args =
                            crate::harness::compose(&profile.args, &options.render(harness));
                    }
                    if let Some((plan, opening)) = &agent {
                        profile.args.retain(|a| !plan.remove.contains(a));
                        profile.args.extend(plan.args.iter().cloned());
                        if let Some(e) = plan.effort.as_deref()
                            && let Some(mut a) = crate::workflows::harness::effort_args(harness, e)
                        {
                            profile.args.append(&mut a);
                        }
                        profile.args.extend(opening.iter().cloned());
                        opening_args.extend(opening.iter().cloned());
                    }
                    // another harness reads the old conversation first
                    if let Some(crate::handoff::Continue::Transcript(opening)) = &handoff {
                        profile.args.extend(opening.iter().cloned());
                        opening_args.extend(opening.iter().cloned());
                    }
                }
                let launch = DialogLaunch {
                    profile,
                    dir,
                    opening_args,
                    continued_from,
                    agent: dialog.agent.clone(),
                    link: dialog.experiment_link(),
                    attach,
                    env,
                    launch_env,
                };
                if let Err(e) = self.finish_dialog_launch(launch) {
                    let Mode::NewSession(dialog) = &mut self.mode else {
                        return;
                    };
                    dialog.error = Some(e);
                }
            }
        }
    }

    /// The background session a plain "resume last" on Claude Code has to
    /// attach to: Claude refuses `--continue` when the newest conversation
    /// in the folder is running in its background. Only for a launch that
    /// asks nothing else of the conversation (no one-shot prompt, agent or
    /// hand-off), since `claude attach` takes no options.
    fn resume_last_attach(
        &self,
        dialog: &DialogState,
        profile: &Profile,
        dir: &std::path::Path,
        has_agent: bool,
        handoff: &Option<crate::handoff::Continue>,
    ) -> Option<crate::harness::ClaudeBackground> {
        let options = dialog.launch_options();
        if dialog.harness != Some(crate::harness::Harness::Claude)
            || options.resume != crate::harness::Resume::Last
            || options.one_shot.is_some()
            || has_agent
            || handoff.is_some()
        {
            return None;
        }
        let claude_dir = self
            .claude_dir
            .clone()
            .or_else(history::default_claude_dir)?;
        let conversation = history::newest_claude_conversation(&claude_dir, dir)?;
        ClaudeBackgroundCache::default().find(profile, &conversation)
    }

    /// Spawns what the New session dialog asked for.
    /// Saves variables for later sessions: into `profiles.toml` when
    /// there is one to write, else for this process only.
    pub fn remember_session_env(
        &mut self,
        scope: &crate::session_env::Scope,
        vars: &crate::session_env::Vars,
    ) -> Result<(), String> {
        match &self.session_env_file {
            Some(path) => {
                self.saved_env = crate::session_env::write(path, scope, vars, &[])
                    .map_err(|e| format!("environment not saved: {e}"))?;
            }
            None => {
                let table = match scope {
                    crate::session_env::Scope::All => &mut self.saved_env.all,
                    crate::session_env::Scope::Profile(name) => {
                        self.saved_env.profiles.entry(name.clone()).or_default()
                    }
                };
                table.extend(vars.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        }
        let names: Vec<&str> = vars.keys().map(String::as_str).collect();
        self.notice = Some(Notice::info(format!(
            "saved {} for {}",
            names.join(", "),
            scope.label()
        )));
        Ok(())
    }

    fn finish_dialog_launch(&mut self, l: DialogLaunch) -> Result<(), String> {
        let id = self.next_id;
        self.launch_agent = l.agent.clone();
        self.launch_env = l.launch_env.clone();
        let spawned = match &l.attach {
            Some(background) => self.spawn_attached(id, &l.profile, background, l.dir),
            None => self.spawn_traced_with_env(id, l.profile, l.dir, &l.env, None),
        };
        // an attached session does not pass through the spawn that takes it
        self.launch_agent = None;
        self.launch_env.clear();
        let mut session = spawned.map_err(|e| e.to_string())?;
        session.launch_env = l.launch_env;
        session.agent = l.agent;
        session.opening_args = l.opening_args;
        session.continued_from = l.continued_from;
        self.next_id += 1;
        self.sessions.push(session);
        // a persona's session is shown in the Library, any other in Agents
        self.reveal_session(self.sessions.len() - 1);
        let _ = self.save_active_sessions();
        if let Some(link) = l.link {
            self.experiment_links.insert(id, link);
        }
        Ok(())
    }

    fn handle_browser_key(&mut self, key: &KeyEvent) {
        let Mode::TraceBrowser(browser) = &mut self.mode else {
            return;
        };
        // the prompt captures every key until Enter/Esc: a full-text search
        // of the turns, or, in the zoomed reader, a find in what it shows
        if let Some(input) = browser.search_input.as_mut() {
            match key.code {
                KeyCode::Esc => browser.search_input = None,
                KeyCode::Enter => {
                    let query = input.trim().to_string();
                    browser.search_input = None;
                    if browser.zoomed {
                        browser.find = (!query.is_empty()).then_some(query.clone());
                        if browser.find.is_some() && !browser.find_next(true) {
                            self.notice = Some(Notice::warn(format!("not found: {query}")));
                        }
                    } else if query.is_empty() {
                        browser.reload_sessions();
                    } else {
                        browser.run_search(&query);
                    }
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
                _ => {}
            }
            return;
        }
        let page = browser.viewport_rows.get().max(1) as isize;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // the same everywhere in the browser
        if !ctrl && matches!(key.code, KeyCode::Char('w') | KeyCode::Char('o')) {
            let session_key = browser
                .sessions
                .get(browser.selected_session)
                .map(|s| s.key.clone());
            let trace_id = browser
                .turns
                .get(browser.selected_turn)
                .map(|t| t.id.clone());
            let lf = browser.langfuse.clone();
            if let Some(lf) = lf {
                let url = crate::tracing::langfuse::api::resolve_web_url(
                    &lf.host,
                    lf.project_id.as_deref(),
                    trace_id.as_deref(),
                    session_key.as_deref(),
                );
                self.open_url(&url);
            } else {
                self.notice = Some(Notice::warn("Langfuse is not configured"));
            }
            return;
        }
        if key.code == KeyCode::Char('L') {
            let session_key = browser
                .sessions
                .get(browser.selected_session)
                .map(|s| s.key.clone());
            let langfuse = browser.langfuse.clone();
            self.mode = Mode::Langfuse(Box::new(langfuse_view::LangfuseView::new(
                langfuse,
                session_key,
            )));
            return;
        }
        match key.code {
            KeyCode::Char('b') | KeyCode::Char('B') => {
                browser.with_sidebar = !browser.with_sidebar;
                return;
            }
            KeyCode::Char('o') if ctrl => {
                if let Some(text) = browser.reader_export() {
                    self.open_reader_in_editor(&text);
                }
                return;
            }
            KeyCode::Char('/') => {
                browser.search_input = Some(String::new());
                return;
            }
            _ => {}
        }
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
            if !browser.zoomed {
                browser.focused = if browser.focused == BrowserPane::Detail {
                    BrowserPane::Sessions
                } else {
                    BrowserPane::Detail
                };
            }
            return;
        }
        // the zoomed reader: the keys scroll it
        if browser.zoomed {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('z') | KeyCode::Left => {
                    browser.back();
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Enter => browser.scroll_reader(1),
                KeyCode::Up | KeyCode::Char('k') => browser.scroll_reader(-1),
                KeyCode::PageDown | KeyCode::Char(' ') => browser.scroll_reader(page),
                KeyCode::PageUp => browser.scroll_reader(-page),
                KeyCode::Home => browser.scroll_offset = 0,
                KeyCode::End => browser.scroll_offset = browser.max_scroll(),
                KeyCode::Char(']') => browser.jump_section(true),
                KeyCode::Char('[') => browser.jump_section(false),
                KeyCode::Char('n') => {
                    browser.find_next(true);
                }
                KeyCode::Char('N') => {
                    browser.find_next(false);
                }
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Left => {
                if !browser.back() && key.code != KeyCode::Left {
                    self.mode = Mode::Main;
                }
            }
            KeyCode::Right | KeyCode::Enter => browser.drill(),
            KeyCode::Char('z') => browser.toggle_zoom(),
            KeyCode::Char(c @ '1'..='5') => {
                browser.set_view(DetailView::ALL[c as usize - '1' as usize]);
            }
            KeyCode::Char('v') | KeyCode::Char('V') => {
                let next = browser.detail_view.next();
                browser.set_view(next);
            }
            // Folding is what the level holds: a run in the Sessions tree,
            // a step's subtree in the tree view.
            KeyCode::Char(' ') => match browser.focused {
                BrowserPane::Sessions => browser.toggle_session_group(),
                _ => browser.toggle_collapsed(),
            },
            KeyCode::Char('a') | KeyCode::Char('A') => {
                browser.all_projects = !browser.all_projects;
                browser.reload_sessions();
                browser.focused = BrowserPane::Sessions;
            }
            KeyCode::Char('r') => {
                if let Some(session) = browser.sessions.get(browser.selected_session).cloned() {
                    self.resume_traced_session(&session);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => browser.step_level(1),
            KeyCode::Up | KeyCode::Char('k') => browser.step_level(-1),
            // the list moves with the arrows; the paging keys read on
            KeyCode::PageDown => browser.scroll_reader(page),
            KeyCode::PageUp => browser.scroll_reader(-page),
            KeyCode::Home => browser.step_level(isize::MIN / 2),
            KeyCode::End => browser.step_level(isize::MAX / 2),
            _ => {}
        }
    }

    /// `Ctrl+O` in the Trace Browser: the reader's whole text in the
    /// external editor, from a scratch file removed when it returns.
    fn open_reader_in_editor(&mut self, text: &str) {
        let path = std::env::temp_dir().join(format!(
            "agent-mux-trace-{}-{}.txt",
            std::process::id(),
            self.next_id
        ));
        match std::fs::write(&path, text) {
            Ok(()) => self.request_editor(path, "trace:reader".into()),
            Err(e) => self.notice = Some(Notice::error(format!("editor: {e}"))),
        }
    }

    /// The quit chord: quits at once with nothing running, and asks first
    /// while any session does. A key that can be hit while typing into a
    /// harness asks more readily than the list's `q`, which asks only
    /// while a session is working.
    /// "Restart agent-mux": asks first when sessions are live (they stop
    /// and come back through the saved sessions file), else restarts.
    pub fn request_restart(&mut self) {
        let now = Instant::now();
        if self
            .sessions
            .iter()
            .any(|s| !matches!(s.status(now), Status::Exited(_)))
        {
            self.mode = Mode::ConfirmRestart;
        } else {
            self.restart_requested = true;
            self.should_quit = true;
        }
    }

    fn quit_from_chord(&mut self) {
        let now = Instant::now();
        if self
            .sessions
            .iter()
            .any(|s| !matches!(s.status(now), Status::Exited(_)))
        {
            self.mode = Mode::ConfirmQuit;
        } else {
            self.should_quit = true;
        }
    }

    /// Resumes a session picked in the trace browser through the same path
    /// the history viewer uses.
    fn resume_traced_session(&mut self, session: &crate::tracing::store::query::SessionStat) {
        let harness = match session.provider.as_str() {
            "claude" => crate::harness::Harness::Claude,
            "codex" => crate::harness::Harness::Codex,
            "antigravity" => crate::harness::Harness::Antigravity,
            "opencode" => crate::harness::Harness::OpenCode,
            "muse" => crate::harness::Harness::Muse,
            "cursor" => crate::harness::Harness::Cursor,
            other => {
                self.notice = Some(Notice::warn(format!(
                    "resume is not supported for {other} sessions"
                )));
                return;
            }
        };
        self.resume_conversation(
            harness,
            &session.session_id,
            session.cwd.as_ref().map(std::path::PathBuf::from),
        );
    }

    fn handle_history_key(&mut self, key: &KeyEvent) {
        let Mode::SessionHistory(history) = &mut self.mode else {
            return;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.mode = Mode::Main;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                history.focused_pane = match history.focused_pane {
                    HistoryPane::SessionsList => HistoryPane::LogDetail,
                    HistoryPane::LogDetail => HistoryPane::SessionsList,
                };
            }
            KeyCode::Left => {
                history.focused_pane = HistoryPane::SessionsList;
            }
            KeyCode::Right => {
                history.focused_pane = HistoryPane::LogDetail;
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                history.all_projects = !history.all_projects;
                history.reload_sessions();
            }
            KeyCode::Char('p') | KeyCode::Char('P') => {
                history.project_only = !history.project_only;
                history.reload_sessions();
            }
            KeyCode::Char('r') | KeyCode::Enter => {
                if let Some(summary) = history.sessions.get(history.selected_session_idx).cloned() {
                    self.resume_history_session(&summary);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => match history.focused_pane {
                HistoryPane::SessionsList => {
                    if !history.sessions.is_empty() {
                        let next =
                            (history.selected_session_idx + 1).min(history.sessions.len() - 1);
                        if next != history.selected_session_idx {
                            history.selected_session_idx = next;
                            history.load_selected_log();
                        }
                    }
                }
                HistoryPane::LogDetail => {
                    history.scroll_offset = history
                        .scroll_offset
                        .saturating_add(1)
                        .min(history.max_scroll());
                }
            },
            KeyCode::Up | KeyCode::Char('k') => match history.focused_pane {
                HistoryPane::SessionsList => {
                    if history.selected_session_idx > 0 {
                        history.selected_session_idx -= 1;
                        history.load_selected_log();
                    }
                }
                HistoryPane::LogDetail => {
                    history.scroll_offset = history.scroll_offset.saturating_sub(1);
                }
            },
            KeyCode::PageDown => {
                history.scroll_offset = history
                    .scroll_offset
                    .saturating_add(15)
                    .min(history.max_scroll());
            }
            KeyCode::PageUp => {
                history.scroll_offset = history.scroll_offset.saturating_sub(15);
            }
            KeyCode::Home => {
                history.scroll_offset = 0;
            }
            KeyCode::End => {
                history.scroll_offset = history.max_scroll();
            }
            _ => {}
        }
    }

    fn handle_skill_launcher_key(&mut self, key: &KeyEvent) {
        let Mode::SkillLauncher(ref mut state) = self.mode else {
            return;
        };
        // The Workspace field is a text field: every key belongs to the
        // path, including the letters the harness shortcuts below use.
        // `Tab` and `Enter` are how focus reaches the harness list.
        if state.field == SkillLauncherField::Workspace {
            match state.dir_picker.handle_key(key, &mut state.workspace) {
                dir_picker::PickerEvent::Submit => {
                    state.field = SkillLauncherField::Harness;
                    state.dir_picker.leave();
                    state.error = None;
                    return;
                }
                dir_picker::PickerEvent::Consumed { .. } => {
                    state.error = None;
                    return;
                }
                dir_picker::PickerEvent::Ignored => {}
            }
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.mode = Mode::Main;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                state.field = match state.field {
                    SkillLauncherField::Workspace => SkillLauncherField::Harness,
                    SkillLauncherField::Harness => SkillLauncherField::Workspace,
                };
                state.dir_picker.leave();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                state.move_up();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.move_down();
            }
            KeyCode::Char('1') | KeyCode::Char('c') | KeyCode::Char('C') => {
                if !state.harnesses.is_empty() {
                    state.field = SkillLauncherField::Harness;
                    state.selected = 0;
                }
            }
            KeyCode::Char('2') | KeyCode::Char('x') | KeyCode::Char('X') => {
                if state.harnesses.len() > 1 {
                    state.field = SkillLauncherField::Harness;
                    state.selected = 1;
                }
            }
            KeyCode::Char('3') | KeyCode::Char('a') | KeyCode::Char('A') => {
                if state.harnesses.len() > 2 {
                    state.field = SkillLauncherField::Harness;
                    state.selected = 2;
                }
            }
            KeyCode::Enter => {
                let skill_id = state.skill_id.clone();
                let harness = state.selected_harness();
                let workspace = std::path::PathBuf::from(state.workspace.trim());
                if !workspace.is_dir() {
                    state.error = Some(format!(
                        "workspace {} does not exist",
                        state.workspace.trim()
                    ));
                    return;
                }
                let launch_res = self.launch_skill_in_dir(&skill_id, harness, workspace);
                match launch_res {
                    // the launch put the session on screen (`reveal_session`)
                    Ok(_) => {}
                    Err(e) => {
                        self.mode = Mode::Main;
                        self.notice = Some(Notice::error(format!("Skill launch failed: {e}")));
                    }
                }
            }
            _ => {}
        }
    }

    /// `v`: what this binary is, where its files are, what this session
    /// runs. The facts are gathered once, here, never on the draw path.
    pub fn open_about(&mut self) {
        let facts = about::AboutFacts {
            config_path: self.config_path.as_deref(),
            trace_db: self.trace_db_path.as_deref(),
            runtime_dir: self
                .runtime_dir
                .clone()
                .unwrap_or_else(crate::tracing::analysis::default_snapshot_dir),
            run_id: &self.app_run_id,
            sessions: self.sessions.len(),
            traced_sessions: self.sessions.iter().filter(|s| s.trace.is_some()).count(),
            skills: self.skills.len(),
            loops: self.loop_registry.loops.len(),
            loops_paused: self
                .loop_registry
                .loops
                .iter()
                .filter(|l| l.paused())
                .count(),
            loops_kill_switch: self.loop_registry.pause_all,
            keys_enhanced: self.keys_enhanced,
        };
        self.mode = Mode::About(Box::new(about::AboutState {
            rows: about::rows(&facts),
            scroll_offset: 0,
            viewport_rows: std::cell::Cell::new(24),
        }));
    }

    /// `S`: opens the Skills view over the current screen.
    /// The configuration library root.
    pub fn library_root(&self) -> std::path::PathBuf {
        self.library_root
            .clone()
            .unwrap_or_else(crate::assets::root)
    }

    fn open_config_view(&mut self) {
        let root = self.library_root();
        self.mode = Mode::ConfigView(Box::new(ConfigViewState::new(
            &root,
            self.config_path.as_deref(),
            &self.loop_registry,
        )));
    }

    /// Records an editor request for `path`; the main loop runs it and
    /// calls `editor_finished`.
    fn request_editor(&mut self, path: std::path::PathBuf, asset_id: String) {
        let command = crate::assets::editor_command(self.editor.as_deref());
        self.editor_request = Some(EditorRequest {
            path,
            asset_id,
            command,
        });
    }

    pub fn take_editor_request(&mut self) -> Option<EditorRequest> {
        self.editor_request.take()
    }

    /// After the editor returns: rescans the library, re-validates the
    /// item, reloads whatever reads it, and reports.
    pub fn editor_finished(&mut self, request: EditorRequest, result: Result<(), String>) {
        if let Err(e) = result {
            self.notice = Some(Notice::error(format!("editor: {e}")));
        }
        if request.asset_id == "agent-editor:text" {
            self.agent_editor_text_finished(&request.path);
            return;
        }
        if request.asset_id == project::BODY_EDITOR {
            self.project_body_edited(&request.path);
            return;
        }
        if request.asset_id == "trace:reader" {
            let _ = std::fs::remove_file(&request.path);
            return;
        }
        if request.asset_id == "markdown:view" {
            if let Mode::Markdown(view) = &mut self.mode {
                view.reload();
            }
            return;
        }
        if request.asset_id == "dialog:text" {
            self.dialog_editor_finished(&request.path);
            return;
        }
        if let Some(name) = request.asset_id.strip_prefix("agent:") {
            self.reload_personas();
            // a scheduled agent's file holds its loop's settings
            self.load_loop_registry();
            self.refresh_loop_cards(Instant::now());
            let catalog = crate::agents::Catalog::load(&self.library_root(), None);
            self.notice = Some(match catalog.entry(name) {
                Some(e) if !e.problems.is_empty() => {
                    Notice::warn(format!("agent {name}: {}", e.problems.join("; ")))
                }
                _ => Notice::info(format!("agent {name} saved")),
            });
            return;
        }
        if request.asset_id == "loop:prompt" {
            self.loop_builder_editor_finished(&request.path);
            return;
        }
        if request.asset_id.starts_with("flow:") {
            self.flow_editor_finished(&request);
            return;
        }
        if let Some(plan_id) = request.asset_id.strip_prefix("plan:") {
            self.reload_planned_after_edit(plan_id);
            if self.notice.is_none() {
                self.notice = Some(Notice::info("planned document updated"));
            }
            return;
        }
        if request.asset_id.starts_with("workflows/") {
            self.reload_workflow_list();
        }
        let skill_validation = request
            .asset_id
            .strip_prefix("skills/")
            .and_then(|rest| rest.strip_suffix("/SKILL.md"))
            .map(|id| {
                let result = request
                    .path
                    .parent()
                    .ok_or_else(|| format!("{} has no package directory", request.path.display()))
                    .and_then(|dir| {
                        crate::skill::load_skill_dir(dir)
                            .map(|_| ())
                            .map_err(|error| error.to_string())
                    });
                (id.to_string(), result)
            });
        let root = self.library_root();
        let catalog = crate::assets::Catalog::load(&root, self.config_path.as_deref());
        let asset = catalog.get(&request.asset_id).cloned();
        let kind = asset.as_ref().map(|a| a.kind);
        self.reload_after_config_change(kind);
        if let Mode::ConfigView(view) = &mut self.mode {
            view.reload(&self.loop_registry);
            view.select_id(&request.asset_id, &self.loop_registry);
        }
        if let Mode::SkillsView(view) = &mut self.mode {
            let selected = view.selected_identity();
            if skill_validation
                .as_ref()
                .is_none_or(|(_, validation)| validation.is_ok())
            {
                view.reload();
                if let Some((id, harness)) = selected {
                    view.select_package(&id, harness);
                }
            }
        }
        if self.notice.is_some() {
            return;
        }
        if let Some((id, validation)) = skill_validation {
            self.notice = Some(match validation {
                Ok(()) => Notice::info(format!("saved skills/{id}/SKILL.md")),
                Err(error) => Notice::warn(error),
            });
            return;
        }
        self.notice = Some(match asset {
            Some(a) if a.valid() => {
                let extra = match a.kind {
                    crate::assets::Kind::LoopSkill | crate::assets::Kind::LoopAgent => {
                        let stale = catalog
                            .workspace_copies(&a, &self.loop_registry)
                            .iter()
                            .filter(|c| !c.same)
                            .count();
                        if stale > 0 {
                            format!("; {stale} workspace copy(ies) differ, u pushes them")
                        } else {
                            String::new()
                        }
                    }
                    _ => String::new(),
                };
                Notice::info(format!("saved {}{extra}", a.id))
            }
            Some(a) => Notice::warn(format!(
                "{}: {}",
                a.id,
                a.problems.first().cloned().unwrap_or_default()
            )),
            None => Notice::info(format!("{} was removed", request.asset_id)),
        });
    }

    /// Reloads the state that reads a kind of configuration item.
    fn reload_after_config_change(&mut self, kind: Option<crate::assets::Kind>) {
        use crate::assets::Kind;
        match kind {
            Some(Kind::Skill) => self.reload_skills(),
            Some(Kind::LoopPattern)
            | Some(Kind::LoopSkill)
            | Some(Kind::LoopAgent)
            | Some(Kind::LoopTemplate) => {
                crate::loops::patterns::reload();
                self.loop_audits.clear();
            }
            Some(Kind::Settings) => self.reload_settings(),
            Some(Kind::Workflow) | Some(Kind::Agent) | Some(Kind::Prompts) | None => {}
        }
    }

    /// Re-reads `profiles.toml`: profiles, agents, loops settings and the
    /// editor apply immediately; the tracing runtime keeps its startup
    /// configuration.
    fn reload_settings(&mut self) {
        let path = match &self.config_path {
            Some(p) => p.clone(),
            None => self.library_root().join("profiles.toml"),
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                self.notice = Some(Notice::warn(format!("{}: {e}", path.display())));
                return;
            }
        };
        match crate::config::parse(&text) {
            Ok(cfg) => {
                if !cfg.profiles.is_empty() {
                    self.profiles = cfg.profiles;
                }
                self.agents = crate::config::resolve_agents(cfg.agents.as_ref());
                self.loops = crate::config::resolve_loops(cfg.loops.as_ref());
                self.editor = cfg.editor;
                self.config_path = Some(path);
            }
            Err(e) => {
                self.notice = Some(Notice::error(format!("{}: {e}", path.display())));
            }
        }
    }

    fn handle_config_key(&mut self, key: &KeyEvent) {
        use crate::assets::Kind;
        let Mode::ConfigView(view) = &mut self.mode else {
            return;
        };
        let page = view.viewport_rows.get().max(1) as isize;
        // a footer question first
        match &mut view.pending {
            Pending::Reset => {
                let yes = matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y'));
                let no = matches!(
                    key.code,
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc
                );
                if !yes && !no {
                    return;
                }
                view.pending = Pending::None;
                if !yes {
                    return;
                }
                let Some(asset) = view.selected_asset().cloned() else {
                    return;
                };
                let notice = match view.catalog.reset(&asset) {
                    Ok(()) => Notice::info(format!("{} reset", asset.id)),
                    Err(e) => Notice::warn(e),
                };
                self.notice = Some(notice);
                self.reload_after_config_change(Some(asset.kind));
                if let Mode::ConfigView(view) = &mut self.mode {
                    view.reload(&self.loop_registry);
                }
                return;
            }
            Pending::Push => {
                let yes = matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y'));
                let no = matches!(
                    key.code,
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc
                );
                if !yes && !no {
                    return;
                }
                view.pending = Pending::None;
                if !yes {
                    return;
                }
                let report = view.catalog.push(&self.loop_registry, false);
                view.reload(&self.loop_registry);
                self.notice = Some(if report.errors.is_empty() {
                    Notice::info(format!(
                        "pushed {} file(s), {} unchanged{}",
                        report.written.len(),
                        report.unchanged.len(),
                        if report.skipped_loops.is_empty() {
                            String::new()
                        } else {
                            format!(", skipped {}", report.skipped_loops.join(", "))
                        }
                    ))
                } else {
                    Notice::error(report.errors.join("; "))
                });
                return;
            }
            Pending::NewName { kind, input } => {
                match key.code {
                    KeyCode::Esc => view.pending = Pending::None,
                    KeyCode::Backspace => {
                        input.pop();
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        input.push(c);
                    }
                    KeyCode::Enter => {
                        let (kind, name) = (*kind, input.clone());
                        view.pending = Pending::None;
                        match view.catalog.new_item(kind, &name) {
                            Ok(path) => {
                                let id = path
                                    .strip_prefix(&view.root)
                                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                                    .unwrap_or_else(|_| path.display().to_string());
                                view.reload(&self.loop_registry);
                                view.select_id(&id, &self.loop_registry);
                                self.request_editor(path, id);
                            }
                            Err(e) => self.notice = Some(Notice::warn(e)),
                        }
                    }
                    _ => {}
                }
                return;
            }
            Pending::None => {}
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                if view.focus == ConfigPane::Detail {
                    view.focus = ConfigPane::List;
                } else {
                    self.mode = Mode::Main;
                }
            }
            KeyCode::Tab | KeyCode::BackTab => {
                view.focus = match view.focus {
                    ConfigPane::List => ConfigPane::Detail,
                    ConfigPane::Detail => ConfigPane::List,
                }
            }
            KeyCode::Right => view.focus = ConfigPane::Detail,
            KeyCode::Left => view.focus = ConfigPane::List,
            KeyCode::Down | KeyCode::Char('j') => match view.focus {
                ConfigPane::List => view.step(1, &self.loop_registry),
                ConfigPane::Detail => view.scroll(1),
            },
            KeyCode::Up | KeyCode::Char('k') => match view.focus {
                ConfigPane::List => view.step(-1, &self.loop_registry),
                ConfigPane::Detail => view.scroll(-1),
            },
            KeyCode::PageDown => match view.focus {
                ConfigPane::List => view.step(page, &self.loop_registry),
                ConfigPane::Detail => view.scroll(page),
            },
            KeyCode::PageUp => match view.focus {
                ConfigPane::List => view.step(-page, &self.loop_registry),
                ConfigPane::Detail => view.scroll(-page),
            },
            KeyCode::Home => view.scroll_offset = 0,
            KeyCode::End => view.scroll_offset = view.max_scroll(),
            KeyCode::Enter | KeyCode::Char('e') | KeyCode::Char('o') => {
                let Some(asset) = view.selected_asset().cloned() else {
                    return;
                };
                match view.catalog.create_override(&asset) {
                    Ok(path) => self.request_editor(path, asset.id),
                    Err(e) => self.notice = Some(Notice::warn(e)),
                }
            }
            KeyCode::Char('n') => {
                let kind = view.selected_kind();
                match kind {
                    Some(k) if k.creatable() => {
                        view.pending = Pending::NewName {
                            kind: k,
                            input: String::new(),
                        };
                    }
                    Some(Kind::LoopPattern) => {
                        self.notice = Some(Notice::info(
                            "add a [[patterns]] table to loops/registry.toml (Enter edits it)",
                        ));
                    }
                    Some(k) => {
                        self.notice = Some(Notice::info(format!(
                            "{} items are edited in place; n creates skills, workflows, agents, loop skills and loop agents",
                            k.label()
                        )));
                    }
                    None => {}
                }
            }
            KeyCode::Char('R') => match view.selected_asset() {
                Some(a) if a.kind == Kind::Settings => {
                    self.notice = Some(Notice::info(
                        "profiles.toml is never deleted; edit it instead",
                    ));
                }
                Some(a) if a.source == crate::assets::Source::Builtin => {
                    self.notice = Some(Notice::info(format!(
                        "{} already uses the built-in text",
                        a.id
                    )));
                }
                Some(_) => view.pending = Pending::Reset,
                None => {}
            },
            KeyCode::Char('u') => {
                if self.loop_registry.loops.is_empty() {
                    self.notice = Some(Notice::info("no registered loops to push into"));
                } else {
                    view.pending = Pending::Push;
                }
            }
            KeyCode::Char('m') => {
                self.open_config_in_markdown();
            }
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                view.reload(&self.loop_registry);
                self.notice = Some(Notice::info("configuration rescanned"));
            }
            _ => {}
        }
    }

    fn open_skills_view(&mut self) {
        self.reload_skills();
        // A test override of the install home is the whole home: harness
        // definitions are read from the same tree the installs land in, and
        // the project scan runs there too rather than in the real cwd.
        let cwd = match &self.skill_install_home {
            Some(h) => h.clone(),
            None => std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
        };
        let install_home = self.skill_home();
        let home = match &self.skill_install_home {
            Some(h) => h.clone(),
            None => self
                .tracing
                .as_ref()
                .map(|rt| rt.home().to_path_buf())
                .unwrap_or_else(crate::skill::install::home_dir),
        };
        let mut view = SkillsViewState::new(
            self.trace_db_path.as_deref(),
            &cwd,
            &home,
            &install_home,
            self.skills_dir.as_deref(),
        );
        if let Some(bookmark) = &self.skill_workbench
            && view.select_package(&bookmark.id, bookmark.harness)
        {
            view.tab = bookmark.tab;
        }
        self.mode = Mode::SkillsView(Box::new(view));
    }

    fn handle_skills_key(&mut self, key: &KeyEvent) {
        self.remember_skill_workbench();
        match key.code {
            KeyCode::Char('e') => {
                self.edit_selected_skill();
                return;
            }
            KeyCode::Char('m') => {
                self.open_skills_in_markdown();
                return;
            }
            KeyCode::Char('v') => {
                self.validate_selected_skill();
                return;
            }
            KeyCode::Char('r') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.launch_selected_workbench_skill();
                return;
            }
            _ => {}
        }
        let Mode::SkillsView(view) = &mut self.mode else {
            return;
        };
        let page = view.viewport_rows.get().max(1);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                if view.focus == SkillsPane::Detail {
                    view.focus = SkillsPane::Skills;
                } else if !view.clear_filter() {
                    self.mode = Mode::Main;
                }
            }
            KeyCode::Tab | KeyCode::BackTab => {
                view.focus = match view.focus {
                    SkillsPane::Skills => SkillsPane::Detail,
                    SkillsPane::Detail => SkillsPane::Skills,
                }
            }
            KeyCode::Char('1') => view.tab = SkillsTab::Details,
            KeyCode::Char('2') => view.tab = SkillsTab::Executions,
            KeyCode::Right => view.focus = SkillsPane::Detail,
            KeyCode::Left => view.focus = SkillsPane::Skills,
            KeyCode::Char('c') | KeyCode::Char('C') => {
                view.toggle_filter(crate::harness::Harness::Claude)
            }
            KeyCode::Char('x') | KeyCode::Char('X') => {
                view.toggle_filter(crate::harness::Harness::Codex)
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                view.toggle_filter(crate::harness::Harness::Antigravity)
            }
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                view.reload();
                self.reload_skills();
            }
            KeyCode::Char('T') => {
                let target = view.selected_execution().and_then(|e| {
                    e.session_key()
                        .map(|k| (k.to_string(), e.trace_id().map(str::to_string)))
                });
                let Some((session_key, trace_id)) = target else {
                    self.notice = Some(Notice::info(
                        "select an execution to open in the Trace Browser",
                    ));
                    return;
                };
                let cur_dir = std::env::current_dir().ok();
                let langfuse = self.tracing.as_ref().and_then(|rt| rt.langfuse().cloned());
                let mut browser =
                    TraceBrowserState::new(self.trace_db_path.as_deref(), cur_dir.as_deref())
                        .with_langfuse(langfuse);
                browser.focus_session(&session_key, trace_id.as_deref());
                self.mode = Mode::TraceBrowser(Box::new(browser));
            }
            KeyCode::Enter => match view.focus {
                SkillsPane::Skills => view.focus = SkillsPane::Detail,
                SkillsPane::Detail => {
                    // a live launch of the skill is attached to; everything
                    // else in this view is read-only
                    if view.tab == SkillsTab::Executions
                        && let Some(Execution::Launch(launch)) = view.selected_execution()
                    {
                        let launch_id = launch.id.clone();
                        let live = self.sessions.iter().position(|s| {
                            s.trace.as_ref().is_some_and(|t| t.launch_id == launch_id)
                                && !matches!(s.status(Instant::now()), Status::Exited(_))
                        });
                        match live {
                            Some(idx) => self.attach_to_session(idx),
                            None => {
                                self.notice = Some(Notice::info(
                                    "that launch is not running in this agent-mux; T opens its traces",
                                ));
                            }
                        }
                    }
                }
            },
            KeyCode::Down | KeyCode::Char('j') => match (view.focus, view.tab) {
                (SkillsPane::Skills, _) => view.step(1),
                (SkillsPane::Detail, SkillsTab::Executions) => view.step_execution(1),
                (SkillsPane::Detail, _) => {
                    view.scroll_offset =
                        view.scroll_offset.saturating_add(1).min(view.max_scroll());
                }
            },
            KeyCode::Up | KeyCode::Char('k') => match (view.focus, view.tab) {
                (SkillsPane::Skills, _) => view.step(-1),
                (SkillsPane::Detail, SkillsTab::Executions) => view.step_execution(-1),
                (SkillsPane::Detail, _) => {
                    view.scroll_offset = view.scroll_offset.saturating_sub(1);
                }
            },
            KeyCode::PageDown => {
                view.scroll_offset = view
                    .scroll_offset
                    .saturating_add(page)
                    .min(view.max_scroll());
            }
            KeyCode::PageUp => view.scroll_offset = view.scroll_offset.saturating_sub(page),
            KeyCode::Home => view.scroll_offset = 0,
            KeyCode::End => view.scroll_offset = view.max_scroll(),
            _ => {}
        }
        self.remember_skill_workbench();
    }

    fn remember_skill_workbench(&mut self) {
        let bookmark = match &self.mode {
            Mode::SkillsView(view) => {
                view.selected_identity()
                    .map(|(id, harness)| SkillWorkbenchBookmark {
                        id,
                        harness,
                        tab: view.tab,
                    })
            }
            _ => None,
        };
        if bookmark.is_some() {
            self.skill_workbench = bookmark;
        }
    }

    fn launch_selected_workbench_skill(&mut self) {
        let selected = match &self.mode {
            Mode::SkillsView(view) => view
                .selected_package()
                .map(|(skill, harness)| (skill.clone(), harness)),
            _ => None,
        };
        let Some((skill, harness)) = selected else {
            self.notice = Some(Notice::info(
                "native harness skills cannot be launched as agent-mux packages",
            ));
            return;
        };
        let package_dir = skill.dir.clone().or_else(|| {
            let override_dir = self.library_root().join("skills").join(&skill.id);
            override_dir
                .join("SKILL.md")
                .is_file()
                .then_some(override_dir)
        });
        if let Some(dir) = package_dir
            && let Err(error) = crate::skill::load_skill_dir(&dir)
        {
            self.notice = Some(Notice::warn(format!(
                "{} is invalid and was not launched: {error}",
                skill.id
            )));
            return;
        }
        self.skill_workbench = Some(SkillWorkbenchBookmark {
            id: skill.id.clone(),
            harness,
            tab: SkillsTab::Executions,
        });
        self.reload_skills();
        if let Err(error) = self.launch_skill(&skill.id, harness) {
            self.notice = Some(Notice::error(format!("Skill launch failed: {error}")));
        }
    }

    fn edit_selected_skill(&mut self) {
        let selected = match &self.mode {
            Mode::SkillsView(view) => view.selected_package().map(|(skill, _)| skill.clone()),
            _ => None,
        };
        let Some(skill) = selected else {
            self.notice = Some(Notice::info(
                "native harness skills are read-only here; edit their source path directly",
            ));
            return;
        };
        let asset_id = format!("skills/{}/SKILL.md", skill.id);
        let path = if let Some(dir) = skill.dir {
            dir.join("SKILL.md")
        } else {
            let catalog =
                crate::assets::Catalog::load(&self.library_root(), self.config_path.as_deref());
            let Some(asset) = catalog.get(&asset_id) else {
                self.notice = Some(Notice::error(format!(
                    "configuration entry for {} was not found",
                    skill.id
                )));
                return;
            };
            match catalog.create_override(asset) {
                Ok(path) => path,
                Err(error) => {
                    self.notice = Some(Notice::warn(error));
                    return;
                }
            }
        };
        self.request_editor(path, asset_id);
    }

    fn validate_selected_skill(&mut self) {
        let selected = match &self.mode {
            Mode::SkillsView(view) => view.selected_package().map(|(skill, _)| skill.clone()),
            _ => None,
        };
        let Some(skill) = selected else {
            self.notice = Some(Notice::info(
                "native harness skills are not validated as agent-mux packages",
            ));
            return;
        };
        let package_dir = skill.dir.or_else(|| {
            let override_dir = self.library_root().join("skills").join(&skill.id);
            override_dir
                .join("SKILL.md")
                .is_file()
                .then_some(override_dir)
        });
        self.notice = Some(match package_dir {
            Some(dir) => match crate::skill::load_skill_dir(&dir) {
                Ok(_) => Notice::info(format!("{} is valid", skill.id)),
                Err(error) => Notice::warn(error.to_string()),
            },
            None => Notice::info(format!("{} is valid (built-in)", skill.id)),
        });
    }

    /// Launches a harness session around `skill_id`, or attaches to the one
    /// already running it. The skill is (re)installed into the harness's
    /// skill directory right before the spawn, so the session always sees
    /// the current package.
    pub fn launch_skill(
        &mut self,
        skill_id: &str,
        harness: crate::harness::Harness,
    ) -> anyhow::Result<usize> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        self.launch_skill_in_dir(skill_id, harness, cwd)
    }

    fn launch_skill_in_dir(
        &mut self,
        skill_id: &str,
        harness: crate::harness::Harness,
        cwd: std::path::PathBuf,
    ) -> anyhow::Result<usize> {
        let skill = self
            .skills
            .iter()
            .find(|s| s.id == skill_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Skill '{skill_id}' not found"))?;

        // 1. Singleton: attach to a live session for this skill.
        if let Some(idx) = self.running_skill_session(skill_id) {
            let running = self.running_skill_harness(skill_id);
            if running.is_some() && running != Some(harness) {
                self.notice = Some(Notice::warn(format!(
                    "{} is already running on {}; close that session to switch harness",
                    skill.name,
                    running.map(|h| h.as_str()).unwrap_or("another harness")
                )));
            }
            self.attach_to_session(idx);
            return Ok(idx);
        }

        // 2. Install the skill where this harness reads it.
        let home = self.skill_home();
        crate::skill::install::install(&skill, harness, &home, false)
            .map_err(|e| anyhow::anyhow!("cannot install skill for {}: {e}", harness.as_str()))?;

        // 3. Base profile for the harness, or a bare one.
        let base = self
            .profiles
            .iter()
            .find(|p| crate::harness::Harness::detect(&p.command) == Some(harness))
            .cloned()
            .unwrap_or_else(|| Profile {
                name: String::new(),
                command: harness.command().to_string(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
            });
        // A profile that says nothing takes the configured default, the
        // same rule the New session dialog shows.
        let mut base = base;
        if base.bypass_approvals.is_none() {
            base.bypass_approvals = Some(self.bypass_approvals_default);
        }
        let launch = crate::skill::launch::build_skill_launch_full(
            &skill,
            harness,
            &base,
            &cwd,
            self.trace_db_path.as_deref(),
            self.agents.hydrate && !skill.hydrate.is_empty(),
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;

        let id = self.next_id;
        let mut session = self.spawn_traced_with_env(
            id,
            launch.profile,
            launch.cwd,
            &launch.env,
            Some(&skill.id),
        )?;
        session.skill_id = Some(skill.id.clone());
        self.next_id += 1;
        self.sessions.push(session);
        let idx = self.sessions.len() - 1;
        self.attach_to_session(idx);
        let _ = self.save_active_sessions();
        Ok(idx)
    }

    pub fn resume_history_session(&mut self, summary: &SessionSummary) {
        let harness = summary.provider.harness();
        self.resume_conversation(harness, &summary.session_id, summary.cwd.clone());
    }

    /// Spawns a resume of one recorded conversation. The flags come from
    /// the harness mapping, so the history viewer and the trace browser
    /// cannot drift apart — and Codex, which spells resume as a
    /// subcommand rather than a flag, works through the same path.
    fn resume_conversation(
        &mut self,
        harness: crate::harness::Harness,
        session_id: &str,
        cwd: Option<std::path::PathBuf>,
    ) {
        let command = harness.command();
        let label = match harness {
            crate::harness::Harness::Claude => "claude",
            crate::harness::Harness::Codex => "codex",
            crate::harness::Harness::Antigravity => "antigravity",
            crate::harness::Harness::OpenCode => "opencode",
            crate::harness::Harness::Grok => "grok",
            crate::harness::Harness::Pi => "pi",
            crate::harness::Harness::Muse => "muse",
            crate::harness::Harness::Cursor => "cursor",
        };
        let mut profile = self
            .profiles
            .iter()
            .find(|p| {
                crate::harness::Harness::detect(&p.command) == Some(harness)
                    || p.name.to_lowercase().contains(label)
            })
            .cloned()
            .unwrap_or_else(|| Profile {
                name: command.to_string(),
                command: command.to_string(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
            });
        // a resume replaces the profile's arguments: resuming an id and
        // whatever the profile said about starting fresh cannot both hold
        profile.args = crate::harness::resume_args(harness, session_id);

        // The resumed session must run where it originally ran — the
        // transcript records it. Only if that is unknown (or gone) fall
        // back to the selected session's dir / the current dir.
        let dir = cwd
            .filter(|p| p.is_dir())
            .or_else(|| self.sessions.get(self.selected).map(|s| s.dir.clone()))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| std::path::PathBuf::from("."));

        let id = self.next_id;
        match self.spawn_traced(id, profile, dir) {
            Ok(mut session) => {
                session.conversation = Some(session_id.to_string());
                self.next_id += 1;
                self.sessions.push(session);
                self.selected = self.sessions.len() - 1;
                self.sidebar_section = SidebarSection::Active;
                self.mode = Mode::Main;
                self.focus_pane();
                let _ = self.save_active_sessions();
            }
            Err(e) => {
                self.notice = Some(Notice::error(format!("Failed to resume session: {e}")));
                self.mode = Mode::Main;
            }
        }
    }

    fn respawn_selected(&mut self) {
        let Some(old) = self.sessions.get(self.selected) else {
            return;
        };
        let profile = old.profile.clone();
        let dir = old.dir.clone();
        let skill_id = old.skill_id.clone();
        // a failed restore retried: still the conversation it restores,
        // attached to when Claude has it running in the background
        let restored_from = old.restored_from.clone();
        let launch_env = old.launch_env.clone();
        let conversation = restored_from.as_ref().and(old.conversation.clone());
        let attach = conversation
            .as_deref()
            .and_then(|conv| ClaudeBackgroundCache::default().find(&profile, conv));
        // Fresh id: a stale reader thread from the dead session may still
        // send PtyExit for the old id; it must not find the new session.
        // Launch extras are re-planned fresh too (never stored in the
        // profile), so a respawned Claude tab gets a NEW session uuid.
        let id = self.next_id;
        self.launch_env = launch_env.clone();
        let spawned = match &attach {
            Some(bg) => self.spawn_attached(id, &profile, bg, dir),
            None => self.spawn_traced_with_env(id, profile, dir, &[], skill_id.as_deref()),
        };
        self.launch_env.clear();
        match spawned {
            Ok(mut session) => {
                session.launch_env = launch_env;
                session.skill_id = skill_id;
                session.restored_from = restored_from;
                session.conversation = conversation;
                self.next_id += 1;
                self.sessions[self.selected] = session;
                self.focus_pane();
                let _ = self.save_active_sessions();
            }
            Err(e) => self.notice = Some(Notice::error(format!("respawn failed: {e}"))),
        }
    }

    pub fn toggle_selected_tracing(&mut self) {
        let Some(s) = self.sessions.get_mut(self.selected) else {
            return;
        };
        if let Some(trace) = s.trace.take() {
            trace.mark_stopped();
            s.trace_stats = None;
            self.notice = Some(Notice::info(format!(
                "tracing stopped for '{}'",
                s.profile.name
            )));
        } else {
            if matches!(s.status(Instant::now()), Status::Exited(_)) {
                self.notice = Some(Notice::warn("cannot trace an exited session"));
                return;
            }
            let Some(rt) = self.tracing.as_mut() else {
                self.notice = Some(Notice::warn(
                    "tracing is off (store unavailable or [tracing] enabled = false)",
                ));
                return;
            };
            if let Some(plan) = rt.plan_attach(&s.profile, &s.dir) {
                let id = s.id;
                s.trace = Some(rt.start_session(id, plan));
                self.notice = Some(Notice::info(format!(
                    "tracing started for '{}'",
                    s.profile.name
                )));
            } else {
                self.notice = Some(Notice::warn(format!(
                    "tracing is not supported for '{}'",
                    s.profile.name
                )));
            }
        }
    }

    pub fn handle_pty_output(&mut self, id: usize, bytes: &[u8], now: Instant) {
        let focused = self
            .pane_session()
            .and_then(|i| self.sessions.get(i))
            .map(|s| s.id)
            == Some(id);
        if let Some(i) = self.session_index(id) {
            self.sessions[i].process_output(bytes, now, focused);
        }
        if !self.live_workflow_runs.is_empty() {
            self.capture_workflow_output(id, bytes);
        }
        if !self.live_workflow_plans.is_empty() {
            self.capture_plan_output(id, bytes);
        }
        if self.search.is_some() && self.sessions.get(self.selected).map(|s| s.id) == Some(id) {
            self.rerun_search();
        }
    }

    pub fn handle_pty_exit(&mut self, id: usize) {
        if let Some(i) = self.session_index(id) {
            self.sessions[i].mark_exited();
            // A restored session that dies at once did not come back: keep
            // its saved entry for the next start instead of forgetting it.
            // One that lived past the grace ended normally.
            let session = &mut self.sessions[i];
            if session.restored_from.is_some() {
                let failed = session
                    .started_at
                    .elapsed()
                    .is_ok_and(|d| d < crate::session::RESTORE_GRACE);
                if !failed {
                    session.restored_from = None;
                } else {
                    self.notice = Some(Notice::warn(format!(
                        "'{}' exited right after it was restored; it stays saved for the next start (r retries, d forgets it)",
                        session.profile.name
                    )));
                }
            }
            if let Some(path) = self.sessions[i].briefing_path.take() {
                let _ = std::fs::remove_file(path);
            }
            // notify the tracing pipeline (idempotent against the
            // documented duplicate PtyExit) with the exit code now known
            if let Some(trace) = &self.sessions[i].trace {
                let code = match self.sessions[i].status(Instant::now()) {
                    Status::Exited(code) => code,
                    _ => None,
                };
                trace.mark_exited(code);
            }
            self.record_experiment_link(i);
            self.finish_loop_run_for_session(id);
            self.finish_workflow_session_for_session(id);
            self.finish_plan_for_session(id);
            // the pane's session is gone: the keyboard goes back to the
            // list, where `r` respawns and `d` removes it
            if self.pane_session() == Some(i) {
                self.focus = Focus::List;
            }
            // A loop's or a workflow's headless session is not one the
            // History list waits for, and the rescan runs on this thread:
            // in a workspace with no history of its own it reads every
            // project's transcripts, seconds per exit, twice per session.
            if self.sessions[i].group.is_none() {
                self.reload_history_sessions_async();
            }
            if self.closing_sessions.remove(&id) {
                self.remove_session_at(i);
            }
            let _ = self.save_active_sessions();
        }
    }

    /// "Close all sessions": kills every session in the list. One that has
    /// already exited leaves at once; a live one leaves when its exit
    /// arrives, after `handle_pty_exit` has recorded it.
    pub fn close_all_sessions(&mut self) {
        let now = Instant::now();
        for i in 0..self.sessions.len() {
            if !matches!(self.sessions[i].status(now), Status::Exited(_)) {
                self.hold_swarm_worker(i);
            }
        }
        let (mut live, mut exited) = (0usize, 0usize);
        for s in &mut self.sessions {
            if matches!(s.status(now), Status::Exited(_)) {
                exited += 1;
                continue;
            }
            // closed on purpose: not a restore that failed
            s.restored_from = None;
            s.kill();
            self.closing_sessions.insert(s.id);
            live += 1;
        }
        self.sessions
            .retain(|s| !matches!(s.status(now), Status::Exited(_)));
        self.selection = None;
        self.selected = self.selected.min(self.sessions.len().saturating_sub(1));
        self.focus = Focus::List;
        if self.sessions.is_empty() && !self.history_sessions.is_empty() {
            self.sidebar_section = SidebarSection::History;
        }
        let _ = self.save_active_sessions();
        self.notice = Some(Notice::info(match (live, exited) {
            (0, n) => format!("closed {n} exited session(s)"),
            (n, 0) => format!("closing {n} session(s)"),
            (n, m) => format!("closing {n} session(s), removed {m} exited"),
        }));
    }

    fn remove_session_at(&mut self, i: usize) {
        self.sessions.remove(i);
        self.selection = None;
        if self.selected > i || self.selected >= self.sessions.len() {
            self.selected = self.selected.saturating_sub(1);
        }
        self.selected = self.selected.min(self.sessions.len().saturating_sub(1));
        if self.sessions.is_empty() && !self.history_sessions.is_empty() {
            self.sidebar_section = SidebarSection::History;
        }
    }

    pub fn set_pane_size(&mut self, rows: u16, cols: u16) {
        if self.pane_size == (rows, cols) {
            return;
        }
        self.pane_size = (rows, cols);
        let side_w = self.side_w();
        self.terminal_size = (rows + 3 + self.strip_rows(), cols + side_w + 2);
        for s in &mut self.sessions {
            s.resize(rows, cols);
        }
    }

    pub fn kill_all(&mut self) {
        // Kill unconditionally, even for sessions whose status is already
        // Exited: forward_bytes marks a session Exited(None) on a write
        // failure without killing the child, so skipping "Exited" sessions
        // here could leave a still-live child running past app quit.
        // Session::kill() already swallows errors on a dead/already-exited
        // child, so calling it again here is harmless.
        for s in &mut self.sessions {
            s.kill();
            if let Some(path) = s.briefing_path.take() {
                let _ = std::fs::remove_file(path);
            }
        }
        for i in 0..self.sessions.len() {
            self.record_experiment_link(i);
        }
    }

    /// Writes the experiment run for a session that named one, once it is
    /// over (or is being killed with the app): the launch row is in the
    /// store by then, and the exit code is as known as it will get.
    fn record_experiment_link(&mut self, i: usize) {
        let Some(link) = self.experiment_links.remove(&self.sessions[i].id) else {
            return;
        };
        let (Some(rt), Some(trace)) = (&self.tracing, &self.sessions[i].trace) else {
            return;
        };
        let code = match self.sessions[i].status(Instant::now()) {
            Status::Exited(code) => code,
            _ => None,
        };
        if let Err(e) = crate::tracing::experiments::link_launch(
            rt.db_path(),
            &trace.launch_id,
            &link,
            &self.sessions[i].dir,
            code,
        ) {
            self.notice = Some(Notice::error(format!(
                "experiment {}: {e}",
                link.experiment
            )));
        }
    }

    /// Resolves a session index by launch id (exact or >=6-char unique prefix)
    /// or `session-<id>`.
    fn find_session_by_launch(&self, query: &str) -> Option<usize> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        let mut prefix_matches = Vec::new();
        for (idx, s) in self.sessions.iter().enumerate() {
            let lid = s
                .trace
                .as_ref()
                .map(|t| t.launch_id.clone())
                .unwrap_or_else(|| format!("session-{}", s.id));
            if lid == q || format!("session-{}", s.id) == q {
                return Some(idx);
            }
            if q.len() >= 6 && lid.starts_with(q) {
                prefix_matches.push(idx);
            }
        }
        if prefix_matches.len() == 1 {
            Some(prefix_matches[0])
        } else {
            None
        }
    }

    /// Writes a wake's text into session `idx`'s input box as one paste
    /// (bracketed when the child asked for it) and schedules its Enter
    /// [`WAKE_SUBMIT_DELAY`] later, as a separate write. Newlines become
    /// spaces: a wake is one line.
    fn inject_wake(
        &mut self,
        idx: usize,
        launch_id: &str,
        prompt: &str,
        now: Instant,
    ) -> std::io::Result<()> {
        let text = prompt.replace(['\r', '\n'], " ");
        let bracketed = self.sessions[idx].parser.screen().bracketed_paste();
        self.sessions[idx].write_bytes(&paste_bytes(&text, bracketed))?;
        self.pending_wake_submits
            .push((launch_id.to_string(), now + WAKE_SUBMIT_DELAY));
        Ok(())
    }

    /// Whether a wake's text is in this session's input box, its Enter not
    /// yet written: another wake waits so the two don't merge.
    fn wake_submit_pending(&self, idx: usize) -> bool {
        self.pending_wake_submits
            .iter()
            .any(|(id, _)| self.find_session_by_launch(id) == Some(idx))
    }

    /// Presses Enter for wakes whose text is in place, then delivers queued
    /// wakes whose session is idle, and drops those older than [`WAKE_TTL`].
    pub fn flush_pending_bus_wakes(&mut self, now: Instant) {
        if !self.pending_wake_submits.is_empty() {
            let submits = std::mem::take(&mut self.pending_wake_submits);
            for (launch_id, due) in submits {
                if due > now {
                    self.pending_wake_submits.push((launch_id, due));
                } else if let Some(idx) = self.find_session_by_launch(&launch_id) {
                    let _ = self.sessions[idx].write_bytes(b"\r");
                }
            }
        }
        if self.pending_bus_wakes.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_bus_wakes);
        for wake in pending {
            let Some(idx) = self.find_session_by_launch(&wake.launch_id) else {
                continue;
            };
            if now.saturating_duration_since(wake.queued_at) >= WAKE_TTL {
                continue;
            }
            match self.sessions[idx].status(now) {
                Status::Idle if !self.wake_submit_pending(idx) => {
                    let _ = self.inject_wake(idx, &wake.launch_id, &wake.prompt, now);
                }
                Status::Exited(_) => {}
                _ => self.pending_bus_wakes.push(wake),
            }
        }
    }

    /// Queues a wake for `launch_id` unless one is already queued for it.
    fn queue_wake(&mut self, launch_id: &str, prompt: String, now: Instant) {
        if !self
            .pending_bus_wakes
            .iter()
            .any(|w| w.launch_id == launch_id)
        {
            self.pending_bus_wakes.push(PendingWake {
                launch_id: launch_id.to_string(),
                prompt,
                queued_at: now,
            });
        }
    }

    /// Handles an incoming request on the inter-agent bus control socket
    /// (`WakeSession` or `SpawnWorker`).
    pub fn handle_bus_control(
        &mut self,
        req: crate::bus::control::ControlRequest,
        now: Instant,
    ) -> crate::bus::control::ControlResponse {
        use crate::bus::control::{ControlRequest, ControlResponse};
        match req {
            req @ (ControlRequest::StartSwarm { .. } | ControlRequest::SwarmAction { .. }) => {
                self.handle_swarm_control(req)
            }
            ControlRequest::WakeWorkspace {
                workspace,
                prompt,
                exclude,
            } => {
                let targets: Vec<String> = self
                    .swarm_live_sessions(std::path::Path::new(&workspace))
                    .into_iter()
                    .filter(|s| s.state != "exited" && Some(&s.launch_id) != exclude.as_ref())
                    .map(|s| s.launch_id)
                    .collect();
                let mut woken = 0usize;
                let mut queued = 0usize;
                for launch_id in &targets {
                    let resp = self.handle_bus_control(
                        ControlRequest::WakeSession {
                            launch_id: launch_id.clone(),
                            prompt: prompt.clone(),
                        },
                        now,
                    );
                    if resp.ok {
                        if resp.detail.as_deref() == Some("queued until session is idle") {
                            queued += 1;
                        } else {
                            woken += 1;
                        }
                    }
                }
                ControlResponse {
                    ok: true,
                    launch_id: None,
                    session_id: None,
                    harness: None,
                    worktree: None,
                    branch: None,
                    detail: Some(format!(
                        "woke {woken} session(s), queued {queued} until idle"
                    )),
                    error: None,
                }
            }
            ControlRequest::WakeSession { launch_id, prompt } => {
                let Some(idx) = self.find_session_by_launch(&launch_id) else {
                    return ControlResponse::err(format!(
                        "session '{launch_id}' is not active in this agent-mux"
                    ));
                };
                let resolved_id = self.sessions[idx]
                    .trace
                    .as_ref()
                    .map(|t| t.launch_id.clone())
                    .unwrap_or_else(|| format!("session-{}", self.sessions[idx].id));
                let session_id = self.sessions[idx].id;
                match self.sessions[idx].status(now) {
                    Status::Exited(_) => {
                        ControlResponse::err(format!("session '{resolved_id}' has exited"))
                    }
                    Status::Idle if !self.wake_submit_pending(idx) => {
                        match self.inject_wake(idx, &resolved_id, &prompt, now) {
                            Ok(()) => ControlResponse {
                                ok: true,
                                launch_id: Some(resolved_id),
                                session_id: Some(session_id),
                                harness: None,
                                worktree: None,
                                branch: None,
                                detail: Some("injected into idle PTY".into()),
                                error: None,
                            },
                            Err(e) => ControlResponse::err(format!("PTY write failed: {e}")),
                        }
                    }
                    Status::Idle | Status::Working | Status::NeedsAttention => {
                        self.queue_wake(&resolved_id, prompt, now);
                        ControlResponse {
                            ok: true,
                            launch_id: Some(resolved_id),
                            session_id: Some(session_id),
                            harness: None,
                            worktree: None,
                            branch: None,
                            detail: Some("queued until session is idle".into()),
                            error: None,
                        }
                    }
                }
            }
            ControlRequest::SpawnWorker {
                parent_launch,
                workspace,
                task_id,
                title,
                instructions,
                harness,
                agent,
                isolation,
                opening_prompt,
                swarm,
            } => {
                let target_harness = match harness.as_deref() {
                    Some(h) if !h.trim().is_empty() => match h.parse::<crate::harness::Harness>() {
                        Ok(parsed) => parsed,
                        Err(e) => return ControlResponse::err(e),
                    },
                    _ => parent_launch
                        .as_deref()
                        .and_then(|p| self.find_session_by_launch(p))
                        .and_then(|idx| {
                            crate::harness::Harness::detect(&self.sessions[idx].profile.command)
                        })
                        .or_else(|| {
                            self.profiles
                                .iter()
                                .find_map(|p| crate::harness::Harness::detect(&p.command))
                        })
                        .unwrap_or(crate::harness::Harness::Claude),
                };

                let ws_path = std::path::PathBuf::from(&workspace);
                if !ws_path.is_dir() {
                    return ControlResponse::err(format!(
                        "workspace '{}' does not exist",
                        ws_path.display()
                    ));
                }
                // agy 1.4.12 runs a custom agent read-only: a worker that must
                // write would only stall asking for the tools it lacks
                if target_harness == crate::harness::Harness::Antigravity
                    && let Some(a) = agent.as_deref().filter(|a| !a.trim().is_empty())
                {
                    let catalog =
                        crate::agents::Catalog::load(&self.library_root(), Some(&ws_path));
                    if crate::bus::swarm::plan::writing_agents(&catalog)
                        .iter()
                        .any(|w| w == a)
                    {
                        return ControlResponse::err(format!(
                            "agy runs the `{a}` agent read-only (no write or shell tools): \
                             retry it on another harness, or without the agent"
                        ));
                    }
                }
                if let Some(why) = self
                    .trace_db_path
                    .as_deref()
                    .and_then(|db| crate::tracing::store::open_ro(db).ok())
                    .and_then(|c| crate::bus::store::plan_blocks(&c, &task_id))
                {
                    return ControlResponse::err(why);
                }

                let mut worktree_path: Option<String> = None;
                let mut branch_name: Option<String> = None;
                // A retried task keeps its worktree: the new worker continues
                // the work already there (`bus::store::reopen_task`).
                let existing_tree = self
                    .trace_db_path
                    .as_deref()
                    .and_then(|db| crate::tracing::store::open_ro(db).ok())
                    .and_then(|c| crate::bus::store::get_task(&c, &task_id).ok().flatten())
                    .and_then(|t| Some((t.worktree?, t.branch)))
                    .filter(|(p, _)| std::path::Path::new(p).is_dir());
                let spawn_dir = if isolation == crate::bus::TaskIsolation::Worktree
                    && let Some((path, branch)) = existing_tree
                {
                    worktree_path = Some(path.clone());
                    branch_name = branch;
                    std::path::PathBuf::from(path)
                } else if isolation == crate::bus::TaskIsolation::Worktree
                    && crate::loops::worktree::is_git_repo(&ws_path)
                {
                    let now_str = time::OffsetDateTime::now_utc()
                        .format(&time::format_description::well_known::Rfc3339)
                        .unwrap_or_default();
                    let wt_id = format!("bus-{}", crate::bus::short_id(&task_id));
                    match crate::loops::worktree::create(
                        &ws_path,
                        &self.loops.worktrees_dir,
                        &wt_id,
                        "bus",
                        &now_str,
                    ) {
                        Ok(wt) => {
                            worktree_path = Some(wt.path.to_string_lossy().into_owned());
                            branch_name = Some(wt.branch);
                            wt.path
                        }
                        Err(e) => {
                            return ControlResponse::err(format!(
                                "failed to create git worktree for delegated task: {e}"
                            ));
                        }
                    }
                } else {
                    ws_path.clone()
                };

                let task_files: Vec<String> = self
                    .trace_db_path
                    .as_deref()
                    .and_then(|db| crate::tracing::store::open_ro(db).ok())
                    .and_then(|conn| crate::bus::store::get_task(&conn, &task_id).ok().flatten())
                    .map(|t| t.files)
                    .unwrap_or_default();

                let mut profile = self
                    .profiles
                    .iter()
                    .find(|p| crate::harness::Harness::detect(&p.command) == Some(target_harness))
                    .cloned()
                    .unwrap_or_else(|| Profile {
                        name: target_harness.as_str().to_string(),
                        command: target_harness.command().to_string(),
                        args: Vec::new(),
                        default_dir: None,
                        tracing: None,
                        model: None,
                        bypass_approvals: Some(self.bypass_approvals_default),
                    });
                profile.name = format!(
                    "{} · {}",
                    target_harness.as_str(),
                    crate::bus::short_id(&task_id)
                );
                let bypass = profile
                    .bypass_approvals
                    .unwrap_or(self.bypass_approvals_default);
                let mut options = crate::harness::LaunchOptions {
                    model: profile.model.clone(),
                    bypass_approvals: bypass,
                    ..Default::default()
                };

                let agent_prep = match agent.as_deref().filter(|a| !a.trim().is_empty()) {
                    Some(name) => {
                        match self.session_agent(name, Some(target_harness), &spawn_dir) {
                            Ok(prep) => Some(prep),
                            Err(e) => return ControlResponse::err(e),
                        }
                    }
                    None => None,
                };
                if options.model.is_none() {
                    options.model = agent_prep.as_ref().and_then(|a| a.0.model.clone());
                }
                if !options.is_empty() {
                    profile.args =
                        crate::harness::compose(&profile.args, &options.render(target_harness));
                }
                if let Some((plan, _)) = &agent_prep {
                    profile.args.retain(|a| !plan.remove.contains(a));
                    profile.args.extend(plan.args.iter().cloned());
                    if let Some(e) = plan.effort.as_deref()
                        && let Some(mut a) =
                            crate::workflows::harness::effort_args(target_harness, e)
                    {
                        profile.args.append(&mut a);
                    }
                }

                let prompt = opening_prompt.unwrap_or_else(|| {
                    crate::bus::control::compose_worker_prompt(
                        &task_id,
                        &title,
                        &instructions,
                        &task_files,
                        parent_launch.as_deref(),
                    )
                });
                let opening_args = target_harness.opening_args(prompt);
                profile.args.extend(opening_args.iter().cloned());

                let id = self.next_id;
                let swarm_link = swarm.clone();
                let mut extra_env = vec![("AGENT_MUX_TASK_ID".to_string(), task_id.clone())];
                if let Some((plan, _)) = &agent_prep {
                    extra_env.extend(plan.env.iter().cloned());
                }
                let mut session = match self.spawn_traced_full(
                    id,
                    profile,
                    spawn_dir,
                    &extra_env,
                    None,
                    None,
                    None,
                    swarm,
                    &[],
                ) {
                    Ok(s) => s,
                    Err(e) => return ControlResponse::err(format!("spawn failed: {e}")),
                };
                session.agent = agent;
                session.opening_args = opening_args;
                let group_id = parent_launch
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&task_id)
                    .to_string();
                // a swarm's worker sits under its swarm's group (◆, the goal);
                // a delegated worker under its lead's bus group (⇄)
                session.group = Some(match swarm_link.as_ref() {
                    Some(sw) => crate::tree::GroupRef {
                        kind: crate::tree::GroupKind::Swarm,
                        id: sw.swarm_id.clone(),
                        title: self
                            .trace_db_path
                            .as_deref()
                            .and_then(|db| crate::tracing::store::open_ro(db).ok())
                            .and_then(|c| {
                                crate::bus::swarm::record::get_swarm(&c, &sw.swarm_id)
                                    .ok()
                                    .flatten()
                            })
                            .map(|s| crate::app::swarm_engine::swarm_group_title(&s))
                            .unwrap_or_else(|| "swarm".into()),
                        detail: crate::bus::short_id(&sw.swarm_id).to_string(),
                        label: format!("{} {}", sw.task_key.as_deref().unwrap_or(""), title)
                            .trim()
                            .to_string(),
                    },
                    None => crate::tree::GroupRef {
                        kind: crate::tree::GroupKind::Bus,
                        id: group_id,
                        title: "delegated".into(),
                        detail: crate::bus::short_id(&task_id).to_string(),
                        label: title.clone(),
                    },
                });
                let new_launch_id = session
                    .trace
                    .as_ref()
                    .map(|t| t.launch_id.clone())
                    .unwrap_or_else(|| format!("session-{id}"));
                let session_id = session.id;
                self.next_id += 1;
                self.sessions.push(session);
                let _ = self.save_active_sessions();

                // A worker can report before this row is written (a fast
                // one, or a test's fake): it is not put back to running, and
                // only its worktree and branch are recorded.
                let reported = self
                    .trace_db_path
                    .as_deref()
                    .and_then(|db| crate::tracing::store::open_aux(db).ok())
                    .and_then(|c| crate::bus::store::get_task(&c, &task_id).ok().flatten())
                    .is_some_and(|t| t.status.is_terminal());
                if reported
                    && let Some(db) = self.trace_db_path.as_deref()
                    && let Ok(conn) = crate::tracing::store::open_aux(db)
                {
                    let _ = conn.execute(
                        "UPDATE agent_tasks SET worktree = COALESCE(worktree, ?1),
                             branch = COALESCE(branch, ?2) WHERE id = ?3",
                        rusqlite::params![worktree_path, branch_name, task_id],
                    );
                    crate::tracing::store::poke_wake(db);
                } else if let Some(db) = self.trace_db_path.as_deref()
                    && let Ok(conn) = crate::tracing::store::open_aux(db)
                {
                    let now_ns = crate::tracing::store::now_ns();
                    let _ = crate::bus::store::update_task(
                        &conn,
                        Some(db),
                        &task_id,
                        &new_launch_id,
                        crate::bus::TaskStatus::Running,
                        None,
                        None,
                        worktree_path.clone(),
                        branch_name.clone(),
                        now_ns,
                    );
                    if isolation == crate::bus::TaskIsolation::Shared && !task_files.is_empty() {
                        let _ = crate::bus::store::acquire_leases(
                            &conn,
                            &workspace,
                            &new_launch_id,
                            Some(&task_id),
                            &task_files,
                            crate::bus::DEFAULT_LEASE_TTL_NS,
                            now_ns,
                        );
                    }
                }

                self.notice = Some(Notice::info(format!(
                    "delegated '{}' to {} ({})",
                    title,
                    target_harness.as_str(),
                    crate::bus::short_id(&new_launch_id)
                )));

                ControlResponse {
                    ok: true,
                    launch_id: Some(new_launch_id),
                    session_id: Some(session_id),
                    harness: Some(target_harness.as_str().to_string()),
                    worktree: worktree_path,
                    branch: branch_name,
                    detail: Some("spawned delegated worker session".into()),
                    error: None,
                }
            }
            ControlRequest::StopSwarm { workspace } => {
                let (stopped, records) = self.stop_swarm(std::path::Path::new(&workspace));
                match records {
                    Ok((cancelled, released)) => ControlResponse {
                        ok: true,
                        launch_id: None,
                        session_id: None,
                        harness: None,
                        worktree: None,
                        branch: None,
                        detail: Some(format!(
                            "stopped {stopped} session(s), cancelled {cancelled} task(s), released {released} lease(s)"
                        )),
                        error: None,
                    },
                    Err(e) => ControlResponse::err(e),
                }
            }
        }
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use crate::status::Status;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl_q() -> KeyEvent {
        KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)
    }

    fn ctx(selected: Option<Status>) -> DispatchCtx {
        DispatchCtx {
            agent_row: RowTag::Other,
            selected_status: selected,
            any_working: false,
            focus: Focus::List,
            app_cursor: false,
            sidebar_section: SidebarSection::Active,
            sidebar_hidden: false,
        }
    }

    #[test]
    fn control_navigation() {
        let c = ctx(Some(Status::Idle));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('j')), &c),
            Action::MoveDown
        ));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Down), &c),
            Action::MoveDown
        ));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('k')), &c),
            Action::MoveUp
        ));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Up), &c),
            Action::MoveUp
        ));
    }

    #[test]
    fn control_attach_and_new() {
        let c = ctx(Some(Status::Idle));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Enter), &c),
            Action::FocusPane
        ));
        // n makes a new agent: the chooser, which starts on a session here
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('n')), &c),
            Action::OpenNewAgent
        ));
        let mut hidden = ctx(Some(Status::Idle));
        hidden.sidebar_hidden = true;
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('n')), &hidden),
            Action::OpenNewSession
        ));
    }

    #[test]
    fn interactive_codex_uses_inline_scrollback_inside_the_mux() {
        let mut codex = crate::config::Config::default_profiles()
            .into_iter()
            .find(|p| p.command == "codex")
            .unwrap();
        prepare_nested_tui(&mut codex);
        assert_eq!(
            codex
                .args
                .iter()
                .filter(|a| *a == "--no-alt-screen")
                .count(),
            1
        );
        prepare_nested_tui(&mut codex);
        assert_eq!(
            codex
                .args
                .iter()
                .filter(|a| *a == "--no-alt-screen")
                .count(),
            1,
            "respawn preparation is idempotent"
        );

        codex.args = vec!["exec".into(), "say hello".into()];
        prepare_nested_tui(&mut codex);
        assert!(!codex.args.iter().any(|a| a == "--no-alt-screen"));
    }

    #[test]
    fn digits_do_not_select_sessions_and_question_mark_opens_help() {
        let c = ctx(Some(Status::Idle));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('1')), &c),
            Action::None
        ));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('9')), &c),
            Action::None
        ));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('?')), &c),
            Action::OpenHelp
        ));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::F(1)), &c),
            Action::OpenHelp
        ));
        // any close key leaves Help
        for code in [
            KeyCode::Esc,
            KeyCode::Char('q'),
            KeyCode::Char('?'),
            KeyCode::Enter,
        ] {
            assert!(matches!(
                dispatch(&Mode::Help, &key(code), &c),
                Action::BackToMain
            ));
        }
        assert!(matches!(
            dispatch(&Mode::Help, &key(KeyCode::Char('x')), &c),
            Action::None
        ));
    }

    #[test]
    fn control_toggle_tracing() {
        let c = ctx(Some(Status::Idle));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('t')), &c),
            Action::ToggleTracing
        ));
        // Shift+T is the trace strip (and, from its rows, the browser),
        // not a second toggle
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('T')), &c),
            Action::CycleTraceStrip
        ));
    }

    #[test]
    fn enter_with_no_sessions_is_noop() {
        let c = ctx(None);
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Enter), &c),
            Action::None
        ));
    }

    #[test]
    fn x_confirms_kill_when_running_removes_when_exited() {
        let running = ctx(Some(Status::Working));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('x')), &running),
            Action::EnterConfirmKill
        ));
        // x stops; there is nothing to stop in an exited session: d removes it
        let exited = ctx(Some(Status::Exited(Some(0))));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('x')), &exited),
            Action::None
        ));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('d')), &exited),
            Action::RemoveSelected
        ));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('d')), &running),
            Action::EnterConfirmKill
        ));
    }

    #[test]
    fn uppercase_q_in_the_list_asks_to_close_all_sessions() {
        for status in [Some(Status::Working), None] {
            assert!(matches!(
                dispatch(&Mode::Main, &key(KeyCode::Char('Q')), &ctx(status)),
                Action::EnterConfirmCloseAll
            ));
        }
    }

    #[test]
    fn uppercase_x_clears_all_exited_sessions_from_active() {
        let running = ctx(Some(Status::Working));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('X')), &running),
            Action::RemoveExited
        ));

        let mut hidden = ctx(Some(Status::Working));
        hidden.sidebar_hidden = true;
        hidden.sidebar_section = SidebarSection::Agents;
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('X')), &hidden),
            Action::RemoveExited
        ));

        for section in [
            SidebarSection::Agents,
            SidebarSection::Loops,
            SidebarSection::Workflows,
            SidebarSection::History,
        ] {
            let mut visible = ctx(Some(Status::Working));
            visible.sidebar_section = section;
            assert!(matches!(
                dispatch(&Mode::Main, &key(KeyCode::Char('X')), &visible),
                Action::None
            ));
        }
    }

    #[test]
    fn r_respawns_only_exited() {
        let exited = ctx(Some(Status::Exited(Some(1))));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('r')), &exited),
            Action::RespawnSelected
        ));
        let running = ctx(Some(Status::Working));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('r')), &running),
            Action::None
        ));
    }

    #[test]
    fn q_quits_directly_unless_something_is_working() {
        let quiet = ctx(Some(Status::Idle));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('q')), &quiet),
            Action::Quit
        ));
        let mut busy = ctx(Some(Status::Idle));
        busy.any_working = true;
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('q')), &busy),
            Action::EnterConfirmQuit
        ));
    }

    #[test]
    fn pane_focus_forwards_everything_including_ctrl_q() {
        let mut c = ctx(Some(Status::Working));
        c.focus = Focus::Pane;
        match dispatch(&Mode::Main, &ctrl_q(), &c) {
            Action::ForwardBytes(b) => assert_eq!(b, vec![0x11]),
            other => panic!("expected ForwardBytes, got {other:?}"),
        }
        match dispatch(&Mode::Main, &key(KeyCode::Char('a')), &c) {
            Action::ForwardBytes(b) => assert_eq!(b, b"a".to_vec()),
            other => panic!("expected ForwardBytes, got {other:?}"),
        }
        // the list's verbs are text here
        match dispatch(&Mode::Main, &key(KeyCode::Char('q')), &c) {
            Action::ForwardBytes(b) => assert_eq!(b, b"q".to_vec()),
            other => panic!("expected ForwardBytes, got {other:?}"),
        }
        // unencodable keys are swallowed, not errors
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::CapsLock), &c),
            Action::None
        ));
    }

    #[test]
    fn list_focus_esc_goes_to_the_pane_and_ctrl_q_does_nothing() {
        let c = ctx(Some(Status::Working));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Esc), &c),
            Action::FocusPane
        ));
        assert!(matches!(dispatch(&Mode::Main, &ctrl_q(), &c), Action::None));
        // nothing to type into: Esc is nothing
        let none = ctx(None);
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Esc), &none),
            Action::None
        ));
    }
}

#[cfg(test)]
mod confirm_modes {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctx(selected: Option<Status>) -> DispatchCtx {
        DispatchCtx {
            agent_row: RowTag::Other,
            selected_status: selected,
            any_working: false,
            focus: Focus::List,
            app_cursor: false,
            sidebar_section: SidebarSection::Active,
            sidebar_hidden: false,
        }
    }

    #[test]
    fn confirm_modes() {
        let c = ctx(Some(Status::Working));
        assert!(matches!(
            dispatch(&Mode::ConfirmKill, &key(KeyCode::Char('y')), &c),
            Action::KillSelected
        ));
        assert!(matches!(
            dispatch(&Mode::ConfirmKill, &key(KeyCode::Enter), &c),
            Action::None
        ));
        assert!(matches!(
            dispatch(&Mode::ConfirmKill, &key(KeyCode::Esc), &c),
            Action::BackToMain
        ));
        assert!(matches!(
            dispatch(&Mode::ConfirmKill, &key(KeyCode::Char('n')), &c),
            Action::BackToMain
        ));
        assert!(matches!(
            dispatch(&Mode::ConfirmQuit, &key(KeyCode::Char('y')), &c),
            Action::Quit
        ));
        assert!(matches!(
            dispatch(&Mode::ConfirmQuit, &key(KeyCode::Esc), &c),
            Action::BackToMain
        ));
        assert!(matches!(
            dispatch(&Mode::ConfirmRestart, &key(KeyCode::Char('y')), &c),
            Action::Restart
        ));
        assert!(matches!(
            dispatch(&Mode::ConfirmRestart, &key(KeyCode::Esc), &c),
            Action::BackToMain
        ));
        assert!(matches!(
            dispatch(&Mode::ConfirmCloseAll, &key(KeyCode::Char('y')), &c),
            Action::CloseAllSessions
        ));
        assert!(matches!(
            dispatch(&Mode::ConfirmCloseAll, &key(KeyCode::Enter), &c),
            Action::None
        ));
        assert!(matches!(
            dispatch(&Mode::ConfirmCloseAll, &key(KeyCode::Esc), &c),
            Action::BackToMain
        ));
    }

    #[test]
    fn new_session_mode_routes_to_dialog() {
        let mode = Mode::NewSession(DialogState::new(&crate::config::Config::default_profiles()));
        let c = ctx(None);
        assert!(matches!(
            dispatch(&mode, &key(KeyCode::Char('a')), &c),
            Action::DialogKey
        ));
    }
}

#[cfg(test)]
mod dialog_tests {
    use super::*;
    use crate::config::Profile;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn profiles() -> Vec<Profile> {
        vec![
            Profile {
                name: "A".into(),
                command: "a".into(),
                args: vec![],
                default_dir: Some("C:\\one".into()),
                tracing: None,
                model: None,
                bypass_approvals: None,
            },
            Profile {
                name: "B".into(),
                command: "b".into(),
                args: vec![],
                default_dir: Some("C:\\two".into()),
                tracing: None,
                model: None,
                bypass_approvals: None,
            },
        ]
    }

    #[test]
    fn new_dialog_prefills_first_profiles_default_dir() {
        let d = DialogState::new(&profiles());
        assert_eq!(d.profile_idx, 0);
        assert_eq!(d.dir, "C:\\one");
        assert!(matches!(d.field, DialogField::Profile));
    }

    #[test]
    fn cycling_profile_updates_untouched_dir() {
        let ps = profiles();
        let mut d = DialogState::new(&ps);
        d.handle_key(&key(KeyCode::Down), &ps);
        assert_eq!(d.profile_idx, 1);
        assert_eq!(d.dir, "C:\\two");
    }

    #[test]
    fn edited_dir_survives_profile_cycling() {
        let ps = profiles();
        let mut d = DialogState::new(&ps);
        d.handle_key(&key(KeyCode::Tab), &ps); // to Dir field
        d.handle_key(&key(KeyCode::Char('X')), &ps);
        d.handle_key(&key(KeyCode::Tab), &ps); // to Tracing
        d.handle_key(&key(KeyCode::Tab), &ps); // to ContentMode
        d.handle_key(&key(KeyCode::Tab), &ps); // back to Profile
        d.handle_key(&key(KeyCode::Down), &ps);
        assert_eq!(d.dir, "C:\\oneX");
    }

    #[test]
    fn dialog_tab_navigation_cycles_all_fields() {
        let ps = profiles();
        let mut d = DialogState::new(&ps);
        assert_eq!(d.field, DialogField::Profile);

        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::Dir);

        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::Tracing);

        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::Backend);

        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::ContentMode);

        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::Env);

        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::RememberEnv);

        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::Profile);

        // BackTab reverse
        d.handle_key(&key(KeyCode::BackTab), &ps);
        assert_eq!(d.field, DialogField::RememberEnv);
    }

    #[test]
    fn the_environment_field_reads_assignments_and_remember_cycles() {
        let ps = profiles();
        let mut d = DialogState::new(&ps);
        d.field = DialogField::Env;
        for c in "A=1 B='two words'".chars() {
            d.handle_key(&key(KeyCode::Char(c)), &ps);
        }
        assert_eq!(
            d.launch_env().unwrap(),
            [
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "two words".to_string())
            ]
            .into()
        );
        d.env = "AGENT_MUX_MCP=x".into();
        assert!(d.launch_env().unwrap_err().starts_with("environment:"));
        d.field = DialogField::RememberEnv;
        assert_eq!(d.remember_env, RememberEnv::No);
        for expected in [RememberEnv::All, RememberEnv::Profile, RememberEnv::No] {
            d.handle_key(&key(KeyCode::Char(' ')), &ps);
            assert_eq!(d.remember_env, expected);
        }
        d.handle_key(&key(KeyCode::Left), &ps);
        assert_eq!(d.remember_env, RememberEnv::Profile);
    }

    #[test]
    fn dialog_toggles_tracing_and_content_mode() {
        let ps = profiles();
        let mut d = DialogState::new(&ps);
        assert!(d.tracing_enabled);
        assert_eq!(d.content_mode, DialogContentMode::Full);

        // Focus Tracing field and toggle
        d.field = DialogField::Tracing;
        d.handle_key(&key(KeyCode::Char(' ')), &ps);
        assert!(!d.tracing_enabled);

        d.handle_key(&key(KeyCode::Char('t')), &ps);
        assert!(d.tracing_enabled);

        // Focus ContentMode field and toggle
        d.field = DialogField::ContentMode;
        d.handle_key(&key(KeyCode::Char(' ')), &ps);
        assert_eq!(d.content_mode, DialogContentMode::Metadata);

        d.handle_key(&key(KeyCode::Char('m')), &ps);
        assert_eq!(d.content_mode, DialogContentMode::Full);
    }

    /// Profiles that run a real CLI, so the option fields appear.
    fn harness_profiles() -> Vec<Profile> {
        vec![
            Profile {
                name: "Claude Code".into(),
                command: "claude".into(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: Some("claude-opus-5".into()),
                bypass_approvals: Some(true),
            },
            Profile {
                name: "Codex".into(),
                command: "codex".into(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
            },
            Profile {
                name: "Shell".into(),
                command: "bash".into(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
            },
        ]
    }

    #[test]
    fn launch_option_fields_appear_only_for_a_known_cli() {
        let ps = harness_profiles();
        let mut d = DialogState::new(&ps);
        assert_eq!(d.harness, Some(crate::harness::Harness::Claude));
        assert_eq!(
            d.fields(),
            vec![
                DialogField::Profile,
                DialogField::Dir,
                DialogField::Tracing,
                DialogField::Backend,
                DialogField::ContentMode,
                DialogField::Model,
                DialogField::Approvals,
                DialogField::Resume,
                DialogField::OneShot,
                // the session's environment, for every profile
                DialogField::Env,
                DialogField::RememberEnv,
                // the budget guard: Claude's PreToolUse hook can refuse a call
                DialogField::MaxCost,
                DialogField::MaxTurns,
            ]
        );
        // the profile's own defaults pre-fill the fields
        assert_eq!(d.model, "claude-opus-5");
        assert!(d.bypass_approvals);

        // Tab reaches them and wraps back round
        d.field = DialogField::ContentMode;
        for expected in [
            DialogField::Model,
            DialogField::Approvals,
            DialogField::Resume,
            DialogField::OneShot,
            DialogField::Env,
            DialogField::RememberEnv,
            DialogField::MaxCost,
            DialogField::MaxTurns,
            DialogField::Profile,
        ] {
            d.handle_key(&key(KeyCode::Tab), &ps);
            assert_eq!(d.field, expected);
        }
        d.handle_key(&key(KeyCode::BackTab), &ps);
        assert_eq!(d.field, DialogField::MaxTurns);
        // the guard fields go with tracing: off, and they are gone
        d.tracing_enabled = false;
        assert!(!d.fields().contains(&DialogField::MaxCost));
        d.tracing_enabled = true;
        // typed limits parse, or say why not
        d.max_cost = "2.5".into();
        d.max_turns = "40".into();
        assert_eq!(d.budget(), Ok((Some(2.5), Some(40))));
        d.max_turns = "lots".into();
        assert!(d.budget().unwrap_err().contains("max turns"));
        d.max_turns.clear();
        d.max_cost = "-1".into();
        assert!(d.budget().unwrap_err().contains("max cost"));
        d.max_cost = "  ".into();
        assert_eq!(d.budget(), Ok((None, None)));

        // switching profile re-reads its defaults
        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::Profile);
        d.handle_key(&key(KeyCode::Down), &ps);
        assert_eq!(d.harness, Some(crate::harness::Harness::Codex));
        assert_eq!(d.model, "", "codex profile sets no default model");
        assert!(
            d.bypass_approvals,
            "a profile that says nothing takes the configured default"
        );

        // a profile that is not a known CLI hides the four fields
        d.handle_key(&key(KeyCode::Down), &ps);
        assert_eq!(d.harness, None);
        assert_eq!(d.fields().len(), 7, "the environment is for every profile");
        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::Dir, "tab skips what is not shown");
    }

    #[test]
    fn approvals_are_bypassed_by_default_and_a_profile_may_say_otherwise() {
        let mut ps = harness_profiles();
        // the shipped default is to bypass; a profile that does not state
        // one takes it
        let d = DialogState::new(&ps).with_bypass_default(DEFAULT_BYPASS_APPROVALS, &ps);
        assert!(d.bypass_approvals);
        assert_eq!(
            d.launch_options()
                .render(crate::harness::Harness::Claude)
                .trailing,
            vec!["--model", "claude-opus-5", "--dangerously-skip-permissions"]
        );

        // a profile that opts out keeps its prompts, default or not
        ps[0].bypass_approvals = Some(false);
        let d = DialogState::new(&ps).with_bypass_default(true, &ps);
        assert!(!d.bypass_approvals);

        // and the configuration can turn the default off for everyone
        ps[0].bypass_approvals = None;
        let d = DialogState::new(&ps).with_bypass_default(false, &ps);
        assert!(!d.bypass_approvals);
        assert!(
            !d.launch_options()
                .render(crate::harness::Harness::Codex)
                .trailing
                .iter()
                .any(|a| a == "--yolo")
        );
        let d = DialogState::new(&ps).with_bypass_default(true, &ps);
        assert!(
            d.launch_options()
                .render(crate::harness::Harness::Codex)
                .trailing
                .iter()
                .any(|a| a == "--yolo"),
            "codex spells it --yolo"
        );
        assert!(
            d.launch_options()
                .render(crate::harness::Harness::Antigravity)
                .trailing
                .iter()
                .any(|a| a == "--dangerously-skip-permissions"),
            "agy spells it --dangerously-skip-permissions (agy 1.2.6 --help)"
        );
    }

    #[test]
    fn experiment_fields_appear_only_with_a_store_and_link_the_launch() {
        let ps = harness_profiles();
        // no store: the fields are not offered and Tab never lands on them
        let mut d = DialogState::new(&ps);
        assert!(!d.fields().contains(&DialogField::Experiment));
        d.experiment = "x".into();
        assert_eq!(d.experiment_link(), None, "no store, no link");

        let mut d = DialogState::new(&ps).with_experiments(true);
        let fields = d.fields();
        assert_eq!(
            &fields[fields.len() - 2..],
            &[DialogField::Experiment, DialogField::Variant]
        );
        assert_eq!(d.experiment_link(), None, "blank experiment = not linked");
        d.field = DialogField::Experiment;
        for c in "touch file".chars() {
            d.handle_key(&key(KeyCode::Char(c)), &ps);
        }
        d.handle_key(&key(KeyCode::Backspace), &ps);
        assert_eq!(d.experiment, "touch fil");
        let link = d.experiment_link().unwrap();
        assert_eq!(link.experiment, "touch fil");
        assert_eq!(link.variant, "interactive", "blank variant gets a label");
        assert_eq!(link.prompt, "", "no one-shot: a conversation");
        d.field = DialogField::Variant;
        for c in "b".chars() {
            d.handle_key(&key(KeyCode::Char(c)), &ps);
        }
        d.one_shot = " fix it ".into();
        let link = d.experiment_link().unwrap();
        assert_eq!(
            (link.variant.as_str(), link.prompt.as_str()),
            ("b", "fix it")
        );
        // tracing off for this launch: nothing to record into
        d.tracing_enabled = false;
        assert!(!d.fields().contains(&DialogField::Variant));
        assert_eq!(d.experiment_link(), None);
    }

    #[test]
    fn launch_options_leave_blank_fields_out_entirely() {
        use crate::harness::{Harness, Resume};
        let ps = harness_profiles();
        let mut d = DialogState::new(&ps);
        d.model.clear();
        d.bypass_approvals = false;
        // nothing chosen: nothing is passed
        let o = d.launch_options();
        assert!(o.is_empty());
        assert!(o.render(Harness::Claude).trailing.is_empty());

        // typing fills the two text fields
        d.field = DialogField::Model;
        for c in "gpt-5.6".chars() {
            d.handle_key(&key(KeyCode::Char(c)), &ps);
        }
        d.handle_key(&key(KeyCode::Backspace), &ps);
        assert_eq!(d.model, "gpt-5.");
        d.field = DialogField::OneShot;
        for c in "fix it".chars() {
            d.handle_key(&key(KeyCode::Char(c)), &ps);
        }
        assert_eq!(d.one_shot, "fix it", "space is text here, not a toggle");

        // and the toggles toggle
        d.field = DialogField::Approvals;
        d.handle_key(&key(KeyCode::Char(' ')), &ps);
        assert!(d.bypass_approvals);
        d.field = DialogField::Resume;
        d.handle_key(&key(KeyCode::Char(' ')), &ps);
        assert!(d.resume_last);

        let o = d.launch_options();
        assert_eq!(o.model.as_deref(), Some("gpt-5."));
        assert_eq!(o.one_shot.as_deref(), Some("fix it"));
        assert_eq!(o.resume, Resume::Last);
        assert!(o.bypass_approvals);
        // whitespace alone still counts as unset
        d.model = "   ".into();
        assert_eq!(d.launch_options().model, None);
    }

    #[test]
    fn dialog_backend_cycles_only_when_langfuse_is_available() {
        use crate::config::Backend;
        let ps = profiles();
        // no credentials: the field is inert and a profile asking for
        // Langfuse still launches local
        let mut d = DialogState::new(&ps).with_backend_options(Backend::Both, false, &ps);
        assert_eq!(d.backend, Backend::Local);
        assert!(!d.langfuse_available);
        d.field = DialogField::Backend;
        d.handle_key(&key(KeyCode::Char(' ')), &ps);
        assert_eq!(d.backend, Backend::Local);
        // with credentials: Space/b cycle forward, Left cycles back
        let mut d = DialogState::new(&ps).with_backend_options(Backend::Local, true, &ps);
        d.field = DialogField::Backend;
        d.handle_key(&key(KeyCode::Char(' ')), &ps);
        assert_eq!(d.backend, Backend::Langfuse);
        d.handle_key(&key(KeyCode::Char('b')), &ps);
        assert_eq!(d.backend, Backend::Both);
        d.handle_key(&key(KeyCode::Right), &ps);
        assert_eq!(d.backend, Backend::Local);
        d.handle_key(&key(KeyCode::Left), &ps);
        assert_eq!(d.backend, Backend::Both);
        // the profile's own default applies when it has one
        let mut with_override = ps.clone();
        with_override[0].tracing = Some(crate::config::ProfileTracing {
            backend: Some("langfuse".into()),
            ..Default::default()
        });
        let d = DialogState::new(&with_override).with_backend_options(
            Backend::Local,
            true,
            &with_override,
        );
        assert_eq!(d.backend, Backend::Langfuse);
        // Tab reaches the field between Tracing and Content Mode
        let mut d = DialogState::new(&ps);
        d.field = DialogField::Tracing;
        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::Backend);
        d.handle_key(&key(KeyCode::Tab), &ps);
        assert_eq!(d.field, DialogField::ContentMode);
        d.handle_key(&key(KeyCode::BackTab), &ps);
        assert_eq!(d.field, DialogField::Backend);
    }

    #[test]
    fn typing_and_backspace_edit_dir() {
        let ps = profiles();
        let mut d = DialogState::new(&ps);
        d.handle_key(&key(KeyCode::Tab), &ps);
        d.handle_key(&key(KeyCode::Char('Z')), &ps);
        d.handle_key(&key(KeyCode::Backspace), &ps);
        assert_eq!(d.dir, "C:\\one");
    }

    #[test]
    fn enter_submits_esc_cancels() {
        let ps = profiles();
        let mut d = DialogState::new(&ps);
        assert!(matches!(
            d.handle_key(&key(KeyCode::Enter), &ps),
            DialogResult::Submit
        ));
        assert!(matches!(
            d.handle_key(&key(KeyCode::Esc), &ps),
            DialogResult::Cancel
        ));
        assert!(matches!(
            d.handle_key(&key(KeyCode::Char('q')), &ps),
            DialogResult::Consumed
        ));
    }

    #[test]
    fn new_dialog_prefills_current_dir_when_no_default_dir() {
        let profiles = vec![Profile {
            name: "Default".into(),
            command: "claude".into(),
            args: vec![],
            default_dir: None,
            tracing: None,
            model: None,
            bypass_approvals: None,
        }];
        let d = DialogState::new(&profiles);
        assert_eq!(d.profile_idx, 0);
        let expected = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".into());
        assert_eq!(d.dir, expected);
    }

    #[test]
    fn resolve_working_dir_empty_and_tilde() {
        let cur = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        assert_eq!(resolve_working_dir(""), cur);
        assert_eq!(resolve_working_dir("   "), cur);
        assert_eq!(resolve_working_dir("."), cur);
        if let Some(home) = std::env::var_os("HOME") {
            assert_eq!(resolve_working_dir("~"), std::path::PathBuf::from(&home));
            assert_eq!(
                resolve_working_dir("~/test"),
                std::path::PathBuf::from(&home).join("test")
            );
        }
    }

    #[test]
    fn directory_navigation_and_selection() {
        let temp_dir = tempfile::tempdir().unwrap();
        let root = temp_dir.path();
        std::fs::create_dir(root.join("sub_a")).unwrap();
        std::fs::create_dir(root.join("sub_b")).unwrap();

        let profiles = vec![Profile {
            name: "Test".into(),
            command: "sh".into(),
            args: vec![],
            default_dir: Some(root.to_string_lossy().into_owned()),
            tracing: None,
            model: None,
            bypass_approvals: None,
        }];

        let mut d = DialogState::new(&profiles);
        d.handle_key(&key(KeyCode::Tab), &profiles); // switch to Dir field
        assert!(matches!(d.field, DialogField::Dir));
        assert!(d.dir_picker.rows().contains(&"sub_a".to_string()));
        assert!(d.dir_picker.rows().contains(&"sub_b".to_string()));

        // Down arrow selects first entry
        d.handle_key(&key(KeyCode::Down), &profiles);
        assert_eq!(d.dir_picker.selected, Some(0));

        // Up arrow goes back to text field
        d.handle_key(&key(KeyCode::Up), &profiles);
        assert_eq!(d.dir_picker.selected, None);

        // Find index of sub_a
        let sub_a_idx = d
            .dir_picker
            .rows()
            .iter()
            .position(|e| e == "sub_a")
            .unwrap();
        d.dir_picker.selected = Some(sub_a_idx);

        // Right arrow descends into sub_a
        d.handle_key(&key(KeyCode::Right), &profiles);
        assert_eq!(std::path::PathBuf::from(&d.dir), root.join("sub_a"));

        // Left arrow goes back up to root
        d.handle_key(&key(KeyCode::Left), &profiles);
        assert_eq!(std::path::PathBuf::from(&d.dir), root);
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctx() -> DispatchCtx {
        DispatchCtx {
            agent_row: RowTag::Other,
            selected_status: None,
            any_working: false,
            focus: Focus::List,
            app_cursor: false,
            sidebar_section: SidebarSection::Active,
            sidebar_hidden: false,
        }
    }

    #[test]
    fn l_in_control_opens_history() {
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('l')), &ctx()),
            Action::OpenSessionHistory
        ));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('L')), &ctx()),
            Action::OpenSessionHistory
        ));
    }

    /// A browser state with a known tree of observations and no store.
    fn browser_with_tree() -> TraceBrowserState {
        use crate::tracing::store::query::ObservationView;
        let obs = |id: &str, depth: usize| ObservationView {
            id: id.into(),
            trace_id: "t".into(),
            parent_id: None,
            depth,
            obs_type: "tool".into(),
            name: id.into(),
            kind: None,
            start_ns: 0,
            end_ns: Some(1_000_000),
            level: "DEFAULT".into(),
            status_message: None,
            model: None,
            model_id: None,
            input: None,
            output: None,
            thinking: None,
            usage: None,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            total_tokens: None,
            total_cost_usd: None,
            tool_id: None,
            tool_name: None,
            skill: None,
            mcp_server: None,
            path: None,
            metadata: "{}".into(),
        };
        let mut browser = TraceBrowserState::new(None, None);
        // gen, agent[grep, read], bash
        browser.observations = vec![
            obs("gen", 0),
            obs("agent", 0),
            obs("grep", 1),
            obs("read", 1),
            obs("bash", 0),
        ];
        browser.observations[2].parent_id = Some("agent".into());
        browser.observations[3].parent_id = Some("agent".into());
        browser.error = None;
        browser
    }

    #[test]
    fn v_cycles_the_detail_view_and_space_folds_only_in_the_tree() {
        let mut b = browser_with_tree();
        assert_eq!(b.detail_view, DetailView::List);
        // space does nothing outside the tree
        b.selected_observation = 1;
        b.toggle_collapsed();
        assert!(b.collapsed.is_empty(), "list view does not fold");

        b.cycle_detail_view();
        assert_eq!(b.detail_view, DetailView::Tree);
        b.toggle_collapsed();
        assert_eq!(b.collapsed.len(), 1, "the agent row folds");
        assert_eq!(b.visible_rows(), vec![0, 1, 4], "its children are hidden");
        b.toggle_collapsed();
        assert!(b.collapsed.is_empty(), "space unfolds again");

        // a leaf cannot be folded
        b.selected_observation = 2;
        b.toggle_collapsed();
        assert!(b.collapsed.is_empty(), "a leaf has no subtree");

        b.cycle_detail_view();
        assert_eq!(b.detail_view, DetailView::Timeline);
        assert_eq!(b.visible_rows().len(), 5, "the timeline hides nothing");
        b.cycle_detail_view();
        assert_eq!(b.detail_view, DetailView::Loop);
        assert_eq!(b.visible_rows().len(), 5, "nor does the loop view");
        b.cycle_detail_view();
        assert_eq!(b.detail_view, DetailView::Summary);
        assert_eq!(b.visible_rows().len(), 5, "nor does the summary");
        b.cycle_detail_view();
        assert_eq!(b.detail_view, DetailView::List);
    }

    #[test]
    fn selection_steps_over_folded_subtrees_and_never_hides() {
        let mut b = browser_with_tree();
        b.cycle_detail_view();
        b.selected_observation = 1;
        b.toggle_collapsed();
        // down from the folded agent lands on bash, not on its children
        b.step_observation(1);
        assert_eq!(b.observations[b.selected_observation].id, "bash");
        b.step_observation(-1);
        assert_eq!(b.observations[b.selected_observation].id, "agent");
        b.step_observation(-1);
        assert_eq!(b.observations[b.selected_observation].id, "gen");
        b.step_observation(-1);
        assert_eq!(b.observations[b.selected_observation].id, "gen", "clamped");

        // a selection inside a subtree folded from elsewhere is pulled
        // back to a visible row when the view is entered again
        b.collapsed.clear();
        b.selected_observation = 3; // "read", inside agent
        b.collapsed.insert("agent".to_string());
        b.detail_view = DetailView::List;
        b.cycle_detail_view(); // List → Tree, where the fold applies
        assert_eq!(b.detail_view, DetailView::Tree);
        assert!(
            b.visible_rows().contains(&b.selected_observation),
            "selection is never left on a hidden row"
        );
        assert_eq!(b.observations[b.selected_observation].id, "agent");
    }

    #[test]
    fn trace_browser_wheel_moves_the_focused_list() {
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let mut app = App::new(vec![], None, tx);
        let mut browser = browser_with_tree();
        browser.focused = BrowserPane::Detail;
        app.mode = Mode::TraceBrowser(Box::new(browser));
        let wheel = |kind| MouseEvent {
            kind,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        };

        app.handle_mouse(wheel(MouseEventKind::ScrollDown), Instant::now());
        let Mode::TraceBrowser(browser) = &app.mode else {
            panic!("expected trace browser");
        };
        assert_eq!(browser.selected_observation, 3);

        app.handle_mouse(wheel(MouseEventKind::ScrollUp), Instant::now());
        let Mode::TraceBrowser(browser) = &app.mode else {
            panic!("expected trace browser");
        };
        assert_eq!(browser.selected_observation, 0);
    }

    #[test]
    fn tree_arrows_follow_render_order_when_chronology_differs() {
        let mut b = browser_with_tree();
        let mut by_id: std::collections::HashMap<String, _> = std::mem::take(&mut b.observations)
            .into_iter()
            .map(|o| (o.id.clone(), o))
            .collect();
        // This is chronological order: a child can start before the agent
        // container is observed. The tree renderer moves both children below
        // that parent, so keyboard navigation must make the same move.
        b.observations = ["gen", "grep", "bash", "agent", "read"]
            .into_iter()
            .map(|id| by_id.remove(id).unwrap())
            .collect();
        b.detail_view = DetailView::Tree;

        let rendered: Vec<&str> = b
            .visible_rows()
            .iter()
            .map(|&i| b.observations[i].id.as_str())
            .collect();
        assert_eq!(rendered, ["gen", "bash", "agent", "grep", "read"]);

        b.selected_observation = 0;
        for expected in ["bash", "agent", "grep", "read"] {
            b.step_observation(1);
            assert_eq!(b.observations[b.selected_observation].id, expected);
        }
        for expected in ["grep", "agent", "bash", "gen"] {
            b.step_observation(-1);
            assert_eq!(b.observations[b.selected_observation].id, expected);
        }
    }

    #[test]
    fn shift_t_cycles_the_strip_then_opens_the_browser_and_t_toggles_tracing() {
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('T')), &ctx()),
            Action::CycleTraceStrip
        ));
        assert!(matches!(
            dispatch(&Mode::Main, &key(KeyCode::Char('t')), &ctx()),
            Action::ToggleTracing
        ));
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let mut app = App::new(vec![], None, tx);
        // no session under the cursor: nothing to strip, the browser opens
        // at once; tracing off: it still opens and explains itself
        app.handle_key(&key(KeyCode::Char('T')), Instant::now());
        match &app.mode {
            Mode::TraceBrowser(b) => assert!(b.error.is_some()),
            other => panic!("expected the trace browser, got {other:?}"),
        }
        assert!(matches!(
            dispatch(&app.mode, &key(KeyCode::Tab), &ctx()),
            Action::BrowserKey
        ));
        app.handle_key(&key(KeyCode::Esc), Instant::now());
        assert!(matches!(app.mode, Mode::Main));
    }

    #[test]
    fn history_mode_dispatches_history_key() {
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let mut app = App::new(vec![], None, tx);
        app.mode = Mode::SessionHistory(HistoryState::new(None));
        assert!(matches!(
            dispatch(&app.mode, &key(KeyCode::Tab), &ctx()),
            Action::HistoryKey
        ));
    }

    #[test]
    fn the_history_screen_lists_only_project_steps_on_p() {
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let mut app = App::new(vec![], None, tx);
        // no session carries a step's tag here, so the filter leaves none
        app.mode = Mode::SessionHistory(HistoryState::new(None));
        app.handle_key(&key(KeyCode::Char('p')), Instant::now());
        let Mode::SessionHistory(h) = &app.mode else {
            panic!("expected the History screen");
        };
        assert!(h.project_only);
        assert!(h.sessions.is_empty());
        app.handle_key(&key(KeyCode::Char('p')), Instant::now());
        let Mode::SessionHistory(h) = &app.mode else {
            panic!("expected the History screen");
        };
        assert!(!h.project_only);
    }

    #[test]
    fn history_navigation_and_tab() {
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let mut app = App::new(vec![], None, tx);
        let mut hist = HistoryState::new(None);
        hist.log_lines = vec![
            ratatui::text::Line::raw("line1"),
            ratatui::text::Line::raw("line2"),
        ];
        // 1-row viewport: two lines of content leave exactly one scroll step
        hist.viewport_rows.set(1);
        hist.scroll_offset = 0;
        app.mode = Mode::SessionHistory(hist);

        // Tab toggles to LogDetail
        app.handle_key(&key(KeyCode::Tab), Instant::now());
        if let Mode::SessionHistory(ref h) = app.mode {
            assert_eq!(h.focused_pane, HistoryPane::LogDetail);
        } else {
            panic!("Expected SessionHistory mode");
        }

        // Down in LogDetail scrolls
        app.handle_key(&key(KeyCode::Down), Instant::now());
        if let Mode::SessionHistory(ref h) = app.mode {
            assert_eq!(h.scroll_offset, 1);
        }

        // Esc returns to Control
        app.handle_key(&key(KeyCode::Esc), Instant::now());
        assert!(matches!(app.mode, Mode::Main));
    }

    #[test]
    fn trace_browser_refresh_if_live_updates_sessions_and_tracks_selection() {
        use crate::tracing::pricing::PriceTable;
        use crate::tracing::store::model::{LaunchRow, StoreOp, TraceRow, TraceStatus};
        use crate::tracing::store::{OpenOptions, open_rw};
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("traces.db");
        let mut store = open_rw(
            &db_path,
            OpenOptions {
                prices: PriceTable::builtin(),
                run_id: "run-1".into(),
                retention_days: 0,
                agent_mux_version: "test".into(),
            },
        )
        .unwrap();

        let make_launch = |id: &str, session_key: &str, started_ns: i64| LaunchRow {
            id: id.into(),
            run_id: "run-1".into(),
            agent_mux_session: 0,
            profile: "Claude Code".into(),
            provider: "claude".into(),
            cwd: "/proj".into(),
            project_slug: "-proj".into(),
            content_mode: "full".into(),
            correlation_plan: "deterministic".into(),
            correlation: Some("deterministic".into()),
            session_key: Some(session_key.into()),
            injected_session_id: true,
            attached: false,
            started_ns,
            ended_ns: None,
            termination: None,
            exit_code: None,
            parse_errors: None,
            dropped_ops: None,
            reported_cost_usd: None,
            reported_lines_added: None,
            reported_lines_removed: None,
            agent_mux_version: "test".into(),
            user_id: None,
            release: None,
            environment: None,
            tags: vec![],
            metadata: None,
        };

        let make_trace = |id: &str, session_key: &str, start_ns: i64| TraceRow {
            id: id.into(),
            session_key: session_key.into(),
            provider: "claude".into(),
            session_id: session_key
                .strip_prefix("claude:")
                .unwrap_or(session_key)
                .into(),
            launch_id: None,
            ordinal: 1,
            name: "turn 1".into(),
            status: TraceStatus::Closed,
            start_ns,
            end_ns: Some(start_ns + 1000),
            input: Some("hello".into()),
            output: None,
            thinking: None,
            skills: None,
            reported_duration_ms: None,
            reported_message_count: None,
            session_cost_usd: None,
            timing_approx: false,
            metadata: None,
        };

        // Insert first session
        store
            .apply(&[
                StoreOp::Launch(make_launch("l1", "claude:s1", 1_000_000)),
                StoreOp::Trace(make_trace("t1", "claude:s1", 1_000_000)),
            ])
            .unwrap();

        let mut browser = TraceBrowserState::new(Some(&db_path), None);
        assert_eq!(browser.sessions.len(), 1);
        assert_eq!(browser.sessions[0].key, "claude:s1");
        assert_eq!(browser.selected_session, 0);

        // Insert second, newer session
        store
            .apply(&[
                StoreOp::Launch(make_launch("l2", "claude:s2", 2_000_000)),
                StoreOp::Trace(make_trace("t2", "claude:s2", 2_000_000)),
            ])
            .unwrap();

        // Focused on Sessions at row 0: refresh should keep row 0, showing newer session s2
        browser.focused = BrowserPane::Sessions;
        browser.selected_session = 0;
        let t1 = Instant::now() + Duration::from_millis(600);
        browser.refresh_if_live(t1);

        assert_eq!(browser.sessions.len(), 2);
        assert_eq!(browser.selected_session, 0);
        assert_eq!(browser.sessions[0].key, "claude:s2");
        assert_eq!(browser.sessions[1].key, "claude:s1");

        // Now user navigates to row 1 (older session s1)
        browser.selected_session = 1;

        // Insert third session s3, even newer
        store
            .apply(&[
                StoreOp::Launch(make_launch("l3", "claude:s3", 3_000_000)),
                StoreOp::Trace(make_trace("t3", "claude:s3", 3_000_000)),
            ])
            .unwrap();

        let t2 = t1 + Duration::from_millis(600);
        browser.refresh_if_live(t2);

        assert_eq!(browser.sessions.len(), 3);
        // Since user was on s1 (row 1 previously), selection tracks key "claude:s1", now at index 2
        assert_eq!(browser.selected_session, 2);
        assert_eq!(browser.sessions[browser.selected_session].key, "claude:s1");

        // Nothing has been written since: the tick reads the change feed
        // and stops there, instead of re-listing sessions and turns twice
        // a second for as long as the browser is open. The cleared vec is
        // the tell — a tick that re-queried would fill it back in.
        browser.sessions.clear();
        browser.refresh_if_live(t2 + Duration::from_millis(600));
        assert!(
            browser.sessions.is_empty(),
            "a quiet store costs one MAX(seq), not a reload"
        );

        // A write moves the feed on and the next tick reloads as before.
        store
            .apply(&[
                StoreOp::Launch(make_launch("l4", "claude:s4", 4_000_000)),
                StoreOp::Trace(make_trace("t4", "claude:s4", 4_000_000)),
            ])
            .unwrap();
        browser.refresh_if_live(t2 + Duration::from_millis(1200));
        assert_eq!(browser.sessions.len(), 4);
        assert_eq!(browser.sessions[0].key, "claude:s4");
    }
}

#[cfg(test)]
mod markdown_viewer_tests {
    use super::*;
    use crate::assets::{Asset, Kind, Source};

    fn asset(path: &std::path::Path, builtin: &'static str) -> Asset {
        Asset {
            kind: Kind::Workflow,
            id: "workflows/demo".into(),
            path: path.to_path_buf(),
            builtin: Some(builtin),
            repo_path: None,
            source: Source::Builtin,
            name: "demo".into(),
            problems: Vec::new(),
        }
    }

    #[test]
    fn looks_like_markdown_spots_headings_and_fences() {
        assert!(App::looks_like_markdown("# Title\n\ntext"));
        assert!(App::looks_like_markdown("```toml\nx = 1\n```"));
        assert!(App::looks_like_markdown("text\n\n## Section\n"));
        assert!(!App::looks_like_markdown("x = 1\ny = 2"));
        assert!(!App::looks_like_markdown("   "));
    }

    #[test]
    fn config_viewer_prefers_the_file_for_markdown_and_fences_toml() {
        let dir = tempfile::TempDir::new().unwrap();
        let md = dir.path().join("notes.md");
        std::fs::write(&md, "# Hi\n").unwrap();
        let target = App::config_viewer_target(&asset(&md, "# Hi\n"));
        assert_eq!(target, Some(ViewerTarget::File(md)));

        // A TOML asset stages its effective text fenced, so the viewer
        // renders it instead of showing raw lines.
        let toml = dir.path().join("agent.toml");
        let target = App::config_viewer_target(&asset(&toml, "x = 1\n"));
        match target {
            Some(ViewerTarget::Text { stem, text }) => {
                assert!(stem.contains("demo"));
                assert!(text.starts_with("```toml"), "{text:?}");
            }
            other => panic!("{other:?}"),
        }

        // Markdown text stages as-is even when the path is not Markdown.
        let target = App::config_viewer_target(&asset(&toml, "# Title\n\nbody\n"));
        match target {
            Some(ViewerTarget::Text { text, .. }) => {
                assert!(text.starts_with("# Title"), "{text:?}")
            }
            other => panic!("{other:?}"),
        }

        // Empty text has nothing to show.
        let target = App::config_viewer_target(&asset(&toml, "  \n"));
        assert_eq!(target, None);
    }
}
