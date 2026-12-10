//! The Project screens (`Mode::Project`): a repository configured with
//! spec-wave, read from GitHub. Phase 1 of the Projects spec: Home, Board,
//! Backlog, Ready, Milestones and Health, and the item screen, with no
//! verb that writes.
//!
//! The left column holds the screens and, under them, the selected
//! screen's rows; the right pane shows the selected row. `Enter` on an
//! item opens the item screen, which is part of this view and closes back
//! to the row it came from.
//!
//! Nothing here calls GitHub on the UI thread: a read runs on a thread of
//! its own and its result is picked up on the tick. The screen opens on
//! the cached snapshot, when there is one.
//!
//! Drawing: `crate::ui::project`.

use super::{App, Mode, Notice};
use crate::factory::deliver::Tools;
use crate::project::config::{self, ProjectConfig, Role};
use crate::project::contract::*;
use crate::project::doctor::{self, Check};
use crate::project::next::{self, Decision};
use crate::project::{Item, ItemType, Snapshot, build, cli, ops, order, snapshot, stage, store};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Board,
    Backlog,
    Spec,
    Review,
    Decompose,
    Ready,
    Development,
    CodeReview,
    Bugs,
    Uat,
    Milestones,
    /// What the Project's steps cost and what is running (spec §9.3).
    Observability,
    Health,
}

impl Screen {
    pub const ALL: [Screen; 14] = [
        Screen::Home,
        Screen::Board,
        Screen::Backlog,
        Screen::Spec,
        Screen::Review,
        Screen::Decompose,
        Screen::Ready,
        Screen::Development,
        Screen::CodeReview,
        Screen::Bugs,
        Screen::Uat,
        Screen::Milestones,
        Screen::Observability,
        Screen::Health,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Screen::Home => "Home",
            Screen::Board => "Board",
            Screen::Backlog => "Backlog",
            Screen::Spec => "Specification",
            Screen::Review => "Technical review",
            Screen::Decompose => "Decomposition",
            Screen::Ready => "Ready",
            Screen::Development => "Development",
            Screen::CodeReview => "Code review",
            Screen::Bugs => "Bugs",
            Screen::Uat => "UAT and release",
            Screen::Milestones => "Milestones",
            Screen::Observability => "Observability",
            Screen::Health => "Health",
        }
    }

    fn index(self) -> usize {
        Screen::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    /// The pane's tabs for a row of this screen.
    pub fn tabs(self) -> &'static [&'static str] {
        match self {
            Screen::Ready => &["Order", "Card"],
            Screen::Milestones => &["Features", "Order", "QA trail", "Preflight", "Audit"],
            Screen::Health => &["Check"],
            Screen::Observability => &["30 days", "Ever"],
            _ => &["Card"],
        }
    }
}

/// A row of a screen's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// A group: `key` names it for collapsing.
    Heading {
        key: String,
        text: String,
        count: usize,
    },
    Item {
        number: u64,
        depth: u8,
    },
    /// An index into the snapshot's milestones; `None` is "no milestone".
    Milestone(Option<usize>),
    /// An index into the health checks.
    Check(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// The list of screens.
    Nav,
    /// The selected screen's rows.
    List,
}

/// The item screen's tabs.
pub const ITEM_TABS: [&str; 6] = [
    "Card",
    "Documents",
    "Children",
    "Pull requests",
    "Thread",
    "Trace",
];
/// The Thread tab: read from GitHub when it opens.
pub const TAB_THREAD: usize = 4;
/// The Trace tab: read from the trace store when it opens.
pub const TAB_TRACE: usize = 5;

/// The Milestones screen's tabs that are read on a thread of their own.
pub const TAB_TRAIL: usize = 2;
pub const TAB_PREFLIGHT: usize = 3;
pub const TAB_AUDIT: usize = 4;

/// One of a milestone's read tabs (QA trail, Preflight, Audit): the lines
/// the command of the same name prints. Nothing here writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MilestoneRead {
    /// The milestone's number on GitHub.
    pub milestone: u64,
    pub tab: usize,
    pub lines: Result<Vec<String>, String>,
}

/// The item screen: one work item over the list it was opened from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemScreen {
    pub number: u64,
    pub tab: usize,
    /// The cursor of the tab's list (Documents, Children, Pull requests).
    pub cursor: usize,
    pub scroll: u16,
    /// The items opened before this one, to go back to.
    pub back: Vec<u64>,
}

/// The issue's own text and comments, read when the Thread tab opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub number: u64,
    pub lines: Result<Vec<String>, String>,
}

/// The sessions the item's steps started, read from the trace store when
/// the Trace tab opens.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemTrace {
    pub number: u64,
    pub report: Result<crate::tracing::project_report::ProjectReport, String>,
    pub runs: Vec<crate::tracing::project_report::StepRun>,
    pub read_ns: i64,
}

/// What the App does after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    None,
    Close,
    /// Read the Project from GitHub again.
    Sync,
    Notice(String),
    OpenUrl(String),
    /// Open a document of the hub's checkout in the Markdown viewer.
    OpenDoc(PathBuf),
    /// Read the thread of this issue.
    LoadThread(u64),
    /// Read the sessions of this item from the trace store.
    LoadTrace(u64),
    /// Open this workflow run on the Run screen.
    OpenRun(String),
    /// Start an interactive session on this item.
    Chat(u64),
    /// Start an interactive session on this item as this agent.
    Agent(u64, String),
    /// Make this change on GitHub: the operator confirmed it.
    Run(Op),
    /// Read this issue's description and open it in the operator's editor.
    EditBody(u64),
    /// Press this key as the keyboard would: a click on a key's hint.
    Key(KeyEvent),
    /// Read the findings of this issue's last critique, for the decisions.
    LoadDecide(u64),
}

/// Where the last frame put each part of the screen, for the mouse.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Drawn {
    /// The list of screens, inside its border, and the first one drawn.
    pub nav: Rect,
    pub nav_start: usize,
    /// The rows of the selected screen, inside their border.
    pub list: Rect,
    /// The first line the list drew, and how many lines come before the
    /// first row (the line that says the filter).
    pub list_start: usize,
    pub list_lead: usize,
    /// The line of tabs of the right side.
    pub tabs: Rect,
    /// What is under the tabs, and how far it scrolls.
    pub content: Rect,
    pub max_scroll: u16,
    /// The line of the content that is the first row of the tab's list,
    /// when the tab is one (the item screen's Documents, Children, Pull
    /// requests and Trace).
    pub rows_at: Option<u16>,
}

/// Something the last frame drew that a click acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hot {
    /// A key of the footer or of a dialog's line of keys: a click presses it.
    Key(KeyEvent),
    /// An option of a picker.
    PickRow(usize),
    /// A field of the new-item or the edit form.
    Field(usize),
}

/// The key a hint names (`m`, `Esc`, `Ctrl+R`); none for a hint that
/// names several (`↑↓`, `[ ]`, `←→ 1-6`).
pub fn hint_key(name: &str) -> Option<KeyEvent> {
    let plain = |code| Some(KeyEvent::new(code, KeyModifiers::NONE));
    match name {
        "Esc" => plain(KeyCode::Esc),
        "Enter" => plain(KeyCode::Enter),
        "Tab" => plain(KeyCode::Tab),
        _ => {
            let mut chars = name.chars();
            if let Some(rest) = name.strip_prefix("Ctrl+") {
                let mut r = rest.chars();
                return match (r.next(), r.next()) {
                    (Some(c), None) => Some(KeyEvent::new(
                        KeyCode::Char(c.to_ascii_lowercase()),
                        KeyModifiers::CONTROL,
                    )),
                    _ => None,
                };
            }
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_graphic() => plain(KeyCode::Char(c)),
                _ => None,
            }
        }
    }
}

/// The tab a column of the line of tabs is on. The line is drawn as one
/// space, then each tab as ` <n> <name> ` with one space after it.
pub fn tab_at(tabs: &[&str], column: u16) -> Option<usize> {
    let mut x = 1u16;
    for (i, t) in tabs.iter().enumerate() {
        let width = format!(" {} {t} ", i + 1).chars().count() as u16;
        if (x..x + width).contains(&column) {
            return Some(i);
        }
        x += width + 1;
    }
    None
}

/// Opens a tab of the item screen. The Thread and Trace tabs are read
/// when they open.
fn set_item_tab(screen: &mut ItemScreen, to: usize) -> Option<Outcome> {
    screen.tab = to;
    screen.cursor = 0;
    screen.scroll = 0;
    match to {
        TAB_THREAD => Some(Outcome::LoadThread(screen.number)),
        TAB_TRACE => Some(Outcome::LoadTrace(screen.number)),
        _ => None,
    }
}

/// A process the screen started on an item (`r`, `f`, `Q`, …): what it
/// was, where its output goes and the end of that output, read on the
/// tick. A step the repository's Action runs is followed the same way:
/// its process prints the workflow run as it starts and ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub number: u64,
    pub what: String,
    pub log: PathBuf,
    /// The last lines of the output, oldest first.
    pub tail: Vec<String>,
}

/// The workflow runs of the open item, as GitHub last listed them
/// (spec §44.6): whoever started them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRuns {
    pub number: u64,
    pub runs: Result<Vec<crate::project::actions::Run>, String>,
}

/// Where a read of an item's workflow runs arrives.
type ActionRunsRx = Receiver<Result<Vec<crate::project::actions::Run>, String>>;

/// How often the open item's workflow runs are read again.
pub const ACTION_RUNS_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// How many lines of a process's output the card shows.
pub const STARTED_TAIL: usize = 4;

/// The last non-empty lines of a file, reading only its end.
pub fn tail_of(path: &Path, lines: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let from = len.saturating_sub(8 * 1024);
    if file.seek(SeekFrom::Start(from)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut all: Vec<&str> = text.lines().collect();
    // the read may start in the middle of a line: that one is dropped
    if from > 0 && !all.is_empty() {
        all.remove(0);
    }
    let kept: Vec<String> = all
        .into_iter()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect();
    kept[kept.len().saturating_sub(lines)..].to_vec()
}

#[derive(Debug)]
pub struct ProjectView {
    /// The folder the screen was opened on.
    pub dir: PathBuf,
    pub cfg: Option<ProjectConfig>,
    /// Why there is no Project here, when there is none.
    pub error: Option<String>,
    pub snap: Option<Snapshot>,
    /// The last read failed with this; the cached snapshot stays shown.
    pub sync_error: Option<String>,
    pub screen: Screen,
    pub focus: Focus,
    pub rows: Vec<Row>,
    /// The list cursor of each screen.
    pub cursors: [usize; Screen::ALL.len()],
    pub tab: usize,
    pub scroll: u16,
    pub filter: String,
    pub filtering: bool,
    /// Collapsed headings, by key.
    pub collapsed: BTreeSet<String>,
    pub item: Option<ItemScreen>,
    pub thread: Option<Thread>,
    pub trace: Option<ItemTrace>,
    /// Where proposals (refine, estimate) wait: the CLI's scratch folder.
    pub scratch: PathBuf,
    /// What each item's sessions add up to, its own and with what is under
    /// it, read from the trace store on the tick.
    pub totals: std::collections::HashMap<u64, crate::tracing::project_report::ItemTotals>,
    /// The Observability screen's lines: the last 30 days, and ever.
    pub activity: [Vec<String>; 2],
    activity_at: Option<Instant>,
    /// The agents a session on an item can run as (`a`): name and what
    /// each is for, read when the screen opens.
    pub agents: Vec<(String, String)>,
    /// The fleet's dispatches of this hub, read from the store on the tick.
    pub dispatches: Vec<crate::project::fleet::Dispatch>,
    /// The proposals waiting for the open item, read from `scratch`.
    pub proposals: Vec<crate::project::assist::Proposal>,
    proposals_at: Option<Instant>,
    /// The processes this screen started on an item, each followed
    /// through the end of its output (spec §43.9).
    pub started: Vec<Started>,
    /// `[project] engine = "actions"`: the repository's workflows run
    /// the document steps, so the card shows their runs.
    pub actions_engine: bool,
    pub action_runs: Option<ActionRuns>,
    action_runs_at: Option<Instant>,
    action_rx: Option<(u64, ActionRunsRx)>,
    dispatches_at: Option<Instant>,
    pub checks: Option<Vec<Check>>,
    /// The read tabs of the milestones looked at since the last sync.
    pub milestone_reads: Vec<MilestoneRead>,
    /// The reads under way: milestone number and tab.
    pub milestone_pending: Vec<(u64, usize)>,
    milestone_rx: Vec<Receiver<MilestoneRead>>,
    pub syncing_since: Option<Instant>,
    /// A dialog over the screen: a picker, a line of text, the new-item
    /// form or a confirmation.
    pub modal: Option<Modal>,
    /// A change is being made on GitHub: what it is.
    pub busy: Option<String>,
    op_rx: Option<Receiver<OpDone>>,
    sync_rx: Option<Receiver<Result<Snapshot, String>>>,
    health_rx: Option<Receiver<Vec<Check>>>,
    thread_rx: Option<Receiver<Thread>>,
    /// A description being read for the editor.
    body_rx: Option<Receiver<BodyRead>>,
    /// The findings of a critique being read for the decisions' form.
    decide_rx: Option<Receiver<Result<crate::project::decide::DecidePlan, String>>>,
    /// The description that is open in the editor.
    pub body_edit: Option<BodyEdit>,
    pub drawn: Cell<Drawn>,
    /// The keys, options and fields the last frame drew, for a click.
    pub hot: std::cell::RefCell<Vec<(Rect, Hot)>>,
}

/// An issue's description, read for the editor.
pub struct BodyRead {
    pub number: u64,
    pub body: Result<String, String>,
}

impl std::fmt::Debug for BodyRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BodyRead")
            .field("number", &self.number)
            .finish()
    }
}

/// A description open in the editor: the file, and what GitHub had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyEdit {
    pub number: u64,
    pub path: PathBuf,
    pub base: String,
}

impl ProjectView {
    pub fn new(dir: PathBuf) -> Self {
        let (cfg, error) = match config::load(&dir) {
            Ok(c) => (Some(c), None),
            Err(e) => (None, Some(e)),
        };
        let mut collapsed = BTreeSet::new();
        collapsed.insert(format!("stage:{STAGE_DONE}"));
        ProjectView {
            dir,
            cfg,
            error,
            snap: None,
            sync_error: None,
            screen: Screen::Home,
            focus: Focus::List,
            rows: Vec::new(),
            cursors: [0; Screen::ALL.len()],
            tab: 0,
            scroll: 0,
            filter: String::new(),
            filtering: false,
            collapsed,
            item: None,
            thread: None,
            trace: None,
            scratch: crate::project::run::scratch_dir(
                &crate::tracing::analysis::default_snapshot_dir(),
            ),
            totals: std::collections::HashMap::new(),
            activity: [Vec::new(), Vec::new()],
            activity_at: None,
            agents: Vec::new(),
            dispatches: Vec::new(),
            proposals: Vec::new(),
            proposals_at: None,
            started: Vec::new(),
            dispatches_at: None,
            checks: None,
            milestone_reads: Vec::new(),
            milestone_pending: Vec::new(),
            actions_engine: false,
            action_runs: None,
            action_runs_at: None,
            action_rx: None,
            milestone_rx: Vec::new(),
            syncing_since: None,
            modal: None,
            busy: None,
            op_rx: None,
            sync_rx: None,
            health_rx: None,
            thread_rx: None,
            body_rx: None,
            decide_rx: None,
            body_edit: None,
            drawn: Cell::default(),
            hot: Default::default(),
        }
    }

    pub fn hub(&self) -> String {
        self.cfg
            .as_ref()
            .map(|c| c.hub_repo().slug())
            .unwrap_or_default()
    }

    pub fn text_entry_active(&self) -> bool {
        self.filtering
            || matches!(
                self.modal,
                Some(Modal::Text { .. } | Modal::New(_) | Modal::Edit(_) | Modal::Decide(_))
            )
    }

    pub fn confirmation_active(&self) -> bool {
        matches!(self.modal, Some(Modal::Confirm { .. }))
    }

    pub fn syncing(&self) -> bool {
        self.sync_rx.is_some()
    }

    pub fn cursor(&self) -> usize {
        self.cursors[self.screen.index()]
    }

    fn set_cursor(&mut self, to: usize) {
        self.cursors[self.screen.index()] = to;
    }

    pub fn selected_row(&self) -> Option<&Row> {
        self.rows.get(self.cursor())
    }

    /// The item the list cursor is on.
    pub fn selected_item(&self) -> Option<&Item> {
        match self.selected_row()? {
            Row::Item { number, .. } => self.snap.as_ref()?.item(*number),
            _ => None,
        }
    }

    /// The milestone the Milestones screen's cursor is on.
    pub fn selected_milestone(&self) -> Option<&crate::project::Milestone> {
        if self.item.is_some() || self.screen != Screen::Milestones {
            return None;
        }
        match self.selected_row()? {
            Row::Milestone(Some(i)) => self.snap.as_ref()?.milestones.get(*i),
            _ => None,
        }
    }

    /// What was read for a milestone's tab, when it was.
    pub fn milestone_read(&self, milestone: u64, tab: usize) -> Option<&MilestoneRead> {
        self.milestone_reads
            .iter()
            .find(|r| r.milestone == milestone && r.tab == tab)
    }

    /// The read the pane is waiting for: the selected milestone's tab,
    /// when it is a read tab that was neither read nor asked for.
    pub fn milestone_due(&self) -> Option<(crate::project::Milestone, usize)> {
        let m = self.selected_milestone()?;
        let tab = self.tab;
        if !(TAB_TRAIL..=TAB_AUDIT).contains(&tab)
            || self.milestone_read(m.number, tab).is_some()
            || self.milestone_pending.contains(&(m.number, tab))
        {
            return None;
        }
        Some((m.clone(), tab))
    }

    /// The item the item screen shows.
    pub fn open_item(&self) -> Option<&Item> {
        self.snap.as_ref()?.item(self.item.as_ref()?.number)
    }

    /// The hub's checkout on this machine, when there is one: this
    /// repository, or the hub's folder beside a code repository.
    pub fn hub_root(&self) -> Option<PathBuf> {
        let cfg = self.cfg.as_ref()?;
        match cfg.role {
            Role::Hub => Some(cfg.root().to_path_buf()),
            Role::Code => {
                let beside = cfg.root().parent()?.join(&cfg.hub_repo().repo);
                beside.join(config::CONFIG_FILE).is_file().then_some(beside)
            }
        }
    }

    /// How many items wait on the operator.
    pub fn needs_you(&self) -> usize {
        self.snap.as_ref().map_or(0, |s| needs_you(s).len())
    }

    /// The count shown beside a screen in the navigation.
    pub fn screen_count(&self, screen: Screen) -> Option<usize> {
        let s = self.snap.as_ref()?;
        Some(match screen {
            Screen::Home => needs_you(s).len(),
            Screen::Board => s.items.iter().filter(|i| i.open).count(),
            Screen::Backlog => backlog_features(s).len(),
            Screen::Spec => spec_groups(s).iter().map(|(_, _, v)| v.len()).sum(),
            Screen::Review => review_groups(s).iter().map(|(_, _, v)| v.len()).sum(),
            Screen::Decompose => decompose_groups(s).iter().map(|(_, _, v)| v.len()).sum(),
            Screen::Development => development_groups(s).iter().map(|(_, _, v)| v.len()).sum(),
            Screen::CodeReview => code_review_groups(s).iter().map(|(_, _, v)| v.len()).sum(),
            Screen::Ready => s
                .items
                .iter()
                .filter(|i| {
                    i.open
                        && matches!(i.item_type, Some(ItemType::Story | ItemType::Bug))
                        && stage::shown(i).stage == STAGE_READY
                })
                .count(),
            Screen::Bugs => s
                .items
                .iter()
                .filter(|i| {
                    i.open
                        && i.item_type == Some(ItemType::Bug)
                        && stage::shown(i).stage == STAGE_TRIAGE
                })
                .count(),
            Screen::Uat => s
                .items
                .iter()
                .filter(|i| {
                    i.open && matches!(stage::shown(i).stage.as_str(), STAGE_UAT | STAGE_DEPLOY)
                })
                .count(),
            Screen::Milestones => s.milestones.iter().filter(|m| m.open).count(),
            Screen::Observability => return None,
            Screen::Health => {
                return self.checks.as_ref().map(|c| {
                    c.iter()
                        .filter(|x| matches!(x.status, doctor::Status::Fail | doctor::Status::Warn))
                        .count()
                });
            }
        })
    }

    /// Builds the rows of the current screen again, keeping the cursor on
    /// its row when it is still there.
    pub fn rebuild(&mut self) {
        let keep = self.selected_row().cloned();
        self.rows = match &self.snap {
            Some(s) => rows_for(
                self.screen,
                s,
                &self.filter,
                &self.collapsed,
                self.checks.as_deref(),
            ),
            None => Vec::new(),
        };
        if self.screen == Screen::Development {
            self.rows = kanban_rows(
                std::mem::take(&mut self.rows),
                &self.dispatches,
                self.snap.as_ref(),
                &self.filter,
                &self.collapsed,
            );
        }
        let at = keep
            .and_then(|k| self.rows.iter().position(|r| same_row(r, &k)))
            .unwrap_or_else(|| self.cursor().min(self.rows.len().saturating_sub(1)));
        self.set_cursor(at);
        self.tab = self.tab.min(self.screen.tabs().len().saturating_sub(1));
    }

    fn step(&mut self, by: isize) {
        if self.rows.is_empty() {
            return;
        }
        let max = self.rows.len() as isize - 1;
        let to = (self.cursor() as isize + by).clamp(0, max) as usize;
        self.set_cursor(to);
        self.scroll = 0;
    }

    fn set_screen(&mut self, screen: Screen) {
        self.screen = screen;
        self.tab = 0;
        self.scroll = 0;
        self.rebuild();
    }

    fn step_screen(&mut self, by: isize) {
        let n = Screen::ALL.len() as isize;
        let to = (self.screen.index() as isize + by).rem_euclid(n) as usize;
        self.set_screen(Screen::ALL[to]);
    }

    fn open_item_screen(&mut self, number: u64) {
        let mut back = self.item.take().map_or(Vec::new(), |it| {
            let mut b = it.back;
            b.push(it.number);
            b
        });
        back.retain(|n| *n != number);
        self.item = Some(ItemScreen {
            number,
            tab: 0,
            cursor: 0,
            scroll: 0,
            back,
        });
        self.reload_proposals(true);
    }

    /// Remembers a process started on an item: one per item, the last
    /// eight.
    pub fn note_started(&mut self, number: u64, what: &str, log: &Path) {
        if number == 0 {
            return;
        }
        self.started.retain(|x| x.number != number);
        self.started.push(Started {
            number,
            what: what.to_string(),
            log: log.to_path_buf(),
            tail: Vec::new(),
        });
        let over = self.started.len().saturating_sub(8);
        self.started.drain(..over);
    }

    /// The item whose workflow runs are to be read now: the open one,
    /// with the Actions engine, when they were never read for it or the
    /// last read is old.
    pub fn actions_due(&self) -> Option<(u64, String)> {
        if !self.actions_engine || self.action_rx.is_some() {
            return None;
        }
        let item = self.open_item()?;
        let fresh = self
            .action_runs
            .as_ref()
            .is_some_and(|r| r.number == item.number)
            && self
                .action_runs_at
                .is_some_and(|t| t.elapsed() < ACTION_RUNS_EVERY);
        (!fresh).then(|| (item.number, item.title.clone()))
    }

    /// Reads the end of the output of the open item's process.
    fn reload_started(&mut self) {
        let Some(number) = self.item.as_ref().map(|i| i.number) else {
            return;
        };
        if let Some(x) = self.started.iter_mut().find(|x| x.number == number) {
            x.tail = tail_of(&x.log, STARTED_TAIL);
        }
    }

    /// Reads the proposals waiting for the open item, at most every two
    /// seconds unless `now` is asked for: a step that finished elsewhere
    /// shows up without a reload.
    pub fn reload_proposals(&mut self, now: bool) {
        let due = now
            || self
                .proposals_at
                .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2));
        if !due {
            return;
        }
        self.proposals_at = Some(Instant::now());
        self.reload_started();
        self.proposals = match &self.item {
            Some(screen) => {
                crate::project::assist::waiting(&self.scratch, &self.hub(), screen.number)
            }
            None => Vec::new(),
        };
    }

    #[cfg(test)]
    pub(crate) fn set_cursor_for_test(&mut self, at: usize) {
        self.focus = Focus::List;
        self.set_cursor(at);
    }

    /// How many rows the item screen's current tab lists.
    fn item_tab_len(&self) -> usize {
        let (Some(it), Some(screen), Some(s)) = (self.open_item(), &self.item, &self.snap) else {
            return 0;
        };
        match screen.tab {
            1 => it.docs.len(),
            2 => s.children_of(it.number).len(),
            3 => it.pulls.len(),
            TAB_TRACE => self
                .trace
                .as_ref()
                .filter(|t| t.number == it.number)
                .map_or(0, |t| t.runs.len()),
            _ => 0,
        }
    }

    pub fn handle_key(&mut self, key: &KeyEvent) -> Outcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if self.modal.is_some() {
            return self.modal_key(key);
        }
        if !self.filtering
            && !ctrl
            && let KeyCode::Char(c) = key.code
            && let Some(outcome) = self.verb_key(c)
        {
            return outcome;
        }
        if self.filtering {
            match key.code {
                KeyCode::Esc => {
                    self.filtering = false;
                    self.filter.clear();
                }
                KeyCode::Enter => self.filtering = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) if !ctrl => self.filter.push(c),
                _ => return Outcome::None,
            }
            self.rebuild();
            return Outcome::None;
        }
        if self.item.is_some() {
            return self.item_key(key);
        }
        match key.code {
            KeyCode::Char('r') if ctrl => return Outcome::Sync,
            KeyCode::Char('d') if ctrl => self.scroll = self.scroll.saturating_add(10),
            KeyCode::Char('u') if ctrl => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(10),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.rebuild();
            }
            KeyCode::Esc | KeyCode::Char('q') => return Outcome::Close,
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Nav => Focus::List,
                    Focus::List => Focus::Nav,
                };
            }
            KeyCode::Char(']') => self.step_screen(1),
            KeyCode::Char('[') => self.step_screen(-1),
            KeyCode::Down | KeyCode::Char('j') => match self.focus {
                Focus::Nav => self.step_screen(1),
                Focus::List => self.step(1),
            },
            KeyCode::Up | KeyCode::Char('k') => match self.focus {
                Focus::Nav => self.step_screen(-1),
                Focus::List => self.step(-1),
            },
            KeyCode::Home | KeyCode::Char('g') if self.focus == Focus::List => {
                self.set_cursor(0);
                self.scroll = 0;
            }
            KeyCode::End | KeyCode::Char('G') if self.focus == Focus::List => {
                self.set_cursor(self.rows.len().saturating_sub(1));
                self.scroll = 0;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.tab = (self.tab + 1) % self.screen.tabs().len();
                self.scroll = 0;
            }
            KeyCode::Left | KeyCode::Char('h') => {
                let n = self.screen.tabs().len();
                self.tab = (self.tab + n - 1) % n;
                self.scroll = 0;
            }
            KeyCode::Char(c @ '1'..='9') => {
                let at = c as usize - '1' as usize;
                if at < self.screen.tabs().len() {
                    self.tab = at;
                    self.scroll = 0;
                }
            }
            KeyCode::Char('/') => {
                self.filtering = true;
                self.focus = Focus::List;
            }
            KeyCode::Enter | KeyCode::Char(' ') if self.focus == Focus::Nav => {
                self.focus = Focus::List;
            }
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Char('i') => {
                match self.selected_row().cloned() {
                    Some(Row::Heading { key: group, .. }) if key.code != KeyCode::Char('i') => {
                        if !self.collapsed.remove(&group) {
                            self.collapsed.insert(group);
                        }
                        self.rebuild();
                    }
                    Some(Row::Item { number, .. }) => self.open_item_screen(number),
                    _ => {}
                }
            }
            KeyCode::Char('o') => {
                if let Some(it) = self.selected_item() {
                    return Outcome::OpenUrl(issue_url(&self.hub(), it.number));
                }
            }
            _ => {}
        }
        Outcome::None
    }

    /// The mouse (spec §41): a click chooses a screen, a row or a tab, a
    /// click on the row that is already chosen is `Enter`, and the wheel
    /// moves what it is over. A dialog takes no click: what it asks is
    /// answered on the keyboard.
    pub fn handle_mouse(&mut self, ev: &MouseEvent) -> Outcome {
        let d = self.drawn.get();
        let at = Position::new(ev.column, ev.row);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        if ev.kind == MouseEventKind::Down(MouseButton::Left) {
            // what is drawn last is on top
            let hit = self
                .hot
                .borrow()
                .iter()
                .rev()
                .find(|(r, _)| r.contains(at))
                .map(|(_, h)| h.clone());
            match (hit, self.modal.as_mut()) {
                (Some(Hot::Key(key)), _) => return Outcome::Key(key),
                (Some(Hot::PickRow(to)), Some(Modal::Pick { cursor, .. })) => {
                    if *cursor == to {
                        return self.modal_key(&enter);
                    }
                    *cursor = to;
                    return Outcome::None;
                }
                (Some(Hot::Field(to)), Some(Modal::New(form))) => {
                    form.field = to;
                    return Outcome::None;
                }
                (Some(Hot::Field(to)), Some(Modal::Edit(form))) => {
                    form.field = to;
                    return Outcome::None;
                }
                (Some(Hot::Field(to)), Some(Modal::Decide(form))) => {
                    // a click on the chosen finding turns its decision
                    if form.cursor == to && to < form.choices.len() {
                        form.choices[to] = (form.choices[to] + 1) % 3;
                    }
                    form.cursor = to;
                    return Outcome::None;
                }
                _ => {}
            }
        }
        if let Some(modal) = self.modal.as_mut() {
            // a dialog keeps the mouse: the wheel moves a picker, and a
            // click outside what it drew does nothing
            if let Modal::Pick {
                cursor, options, ..
            } = modal
            {
                match ev.kind {
                    MouseEventKind::ScrollUp => *cursor = cursor.saturating_sub(1),
                    MouseEventKind::ScrollDown => {
                        *cursor = (*cursor + 1).min(options.len().saturating_sub(1))
                    }
                    _ => {}
                }
            }
            return Outcome::None;
        }
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) if d.nav.contains(at) => {
                let to = d.nav_start + usize::from(ev.row - d.nav.y);
                if let Some(screen) = Screen::ALL.get(to) {
                    self.filtering = false;
                    self.item = None;
                    self.focus = Focus::Nav;
                    if *screen != self.screen {
                        self.set_screen(*screen);
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) if d.list.contains(at) => {
                let line = d.list_start + usize::from(ev.row - d.list.y);
                let Some(to) = line
                    .checked_sub(d.list_lead)
                    .filter(|i| *i < self.rows.len())
                else {
                    return Outcome::None;
                };
                self.filtering = false;
                self.focus = Focus::List;
                // a click on a row closes the item screen over the list
                let again = self.item.take().is_none() && to == self.cursor();
                self.set_cursor(to);
                self.scroll = 0;
                if again || matches!(self.rows[to], Row::Heading { .. }) {
                    return self.handle_key(&enter);
                }
            }
            MouseEventKind::Down(MouseButton::Left) if d.tabs.contains(at) => {
                let column = ev.column - d.tabs.x;
                if let Some(screen) = self.item.as_mut() {
                    if let Some(to) = tab_at(&ITEM_TABS, column)
                        && to != screen.tab
                        && let Some(load) = set_item_tab(screen, to)
                    {
                        return load;
                    }
                } else if let Some(to) = tab_at(self.screen.tabs(), column) {
                    self.tab = to;
                    self.scroll = 0;
                }
            }
            MouseEventKind::Down(MouseButton::Left) if d.content.contains(at) => {
                let len = self.item_tab_len();
                let (Some(first), Some(screen)) = (d.rows_at, self.item.as_mut()) else {
                    return Outcome::None;
                };
                let Some(to) = (ev.row - d.content.y)
                    .checked_sub(first)
                    .map(usize::from)
                    .filter(|i| *i < len)
                else {
                    return Outcome::None;
                };
                let again = to == screen.cursor;
                screen.cursor = to;
                if again {
                    return self.item_key(&enter);
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = matches!(ev.kind, MouseEventKind::ScrollUp);
                let by: isize = if up { -1 } else { 1 };
                let scrolled = |from: u16| {
                    if up {
                        from.saturating_sub(3)
                    } else {
                        from.saturating_add(3).min(d.max_scroll)
                    }
                };
                if d.content.contains(at) || d.tabs.contains(at) {
                    let len = self.item_tab_len();
                    match self.item.as_mut() {
                        Some(screen) if d.rows_at.is_some() => {
                            screen.cursor = (screen.cursor as isize + by)
                                .clamp(0, len.saturating_sub(1) as isize)
                                as usize;
                        }
                        Some(screen) => screen.scroll = scrolled(screen.scroll),
                        None => self.scroll = scrolled(self.scroll),
                    }
                } else if self.item.is_some() {
                    // the lists stay where they are under an open item
                } else if d.list.contains(at) {
                    self.step(by);
                } else if d.nav.contains(at) {
                    let to = (self.screen.index() as isize + by)
                        .clamp(0, Screen::ALL.len() as isize - 1)
                        as usize;
                    if Screen::ALL[to] != self.screen {
                        self.set_screen(Screen::ALL[to]);
                    }
                }
            }
            _ => {}
        }
        Outcome::None
    }

    fn item_key(&mut self, key: &KeyEvent) -> Outcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let len = self.item_tab_len();
        let hub = self.hub();
        let hub_root = self.hub_root();
        if !ctrl
            && let KeyCode::Char(c) = key.code
            && matches!(
                c,
                'm' | 'M' | 't' | 'R' | 'D' | 'r' | 'E' | 'W' | 'c' | 'a' | 'Q' | 'e' | 'V'
            )
        {
            return self.verb_key(c).unwrap_or(Outcome::None);
        }
        let Some(screen) = self.item.as_mut() else {
            return Outcome::None;
        };
        let lists = matches!(screen.tab, 1..=3) || screen.tab == TAB_TRACE;
        match key.code {
            KeyCode::Char('r') if ctrl => return Outcome::Sync,
            KeyCode::Char('d') if ctrl => screen.scroll = screen.scroll.saturating_add(10),
            KeyCode::Char('u') if ctrl => screen.scroll = screen.scroll.saturating_sub(10),
            KeyCode::PageDown => screen.scroll = screen.scroll.saturating_add(10),
            KeyCode::PageUp => screen.scroll = screen.scroll.saturating_sub(10),
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Backspace => match screen.back.pop() {
                Some(prev) => {
                    screen.number = prev;
                    screen.tab = 0;
                    screen.cursor = 0;
                    screen.scroll = 0;
                }
                None => self.item = None,
            },
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => {
                let to = (screen.tab + 1) % ITEM_TABS.len();
                if let Some(load) = set_item_tab(screen, to) {
                    return load;
                }
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => {
                let to = (screen.tab + ITEM_TABS.len() - 1) % ITEM_TABS.len();
                if let Some(load) = set_item_tab(screen, to) {
                    return load;
                }
            }
            KeyCode::Char(c @ '1'..='6') => {
                if let Some(load) = set_item_tab(screen, c as usize - '1' as usize) {
                    return load;
                }
            }
            KeyCode::Down | KeyCode::Char('j') if lists => {
                screen.cursor = (screen.cursor + 1).min(len.saturating_sub(1));
            }
            KeyCode::Up | KeyCode::Char('k') if lists => {
                screen.cursor = screen.cursor.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => screen.scroll = screen.scroll.saturating_add(1),
            KeyCode::Up | KeyCode::Char('k') => screen.scroll = screen.scroll.saturating_sub(1),
            KeyCode::Char('o') => return Outcome::OpenUrl(issue_url(&hub, screen.number)),
            KeyCode::Enter => {
                let (tab, cursor, number) = (screen.tab, screen.cursor, screen.number);
                if tab == TAB_TRACE {
                    let run = self
                        .trace
                        .as_ref()
                        .filter(|t| t.number == number)
                        .and_then(|t| t.runs.get(cursor))
                        .map(|r| r.run.clone());
                    return match run {
                        Some(run) if !run.is_empty() => Outcome::OpenRun(run),
                        Some(_) => Outcome::Notice("this session recorded no run".into()),
                        None => Outcome::None,
                    };
                }
                let Some(snap) = &self.snap else {
                    return Outcome::None;
                };
                let Some(it) = snap.item(number) else {
                    return Outcome::None;
                };
                match tab {
                    1 => {
                        let Some(doc) = it.docs.values().nth(cursor) else {
                            return Outcome::None;
                        };
                        if let Some(pr) = doc.pr {
                            return Outcome::OpenUrl(format!("https://github.com/{hub}/pull/{pr}"));
                        }
                        return match (doc.state, hub_root) {
                            (crate::project::DocState::Base, Some(root))
                                if root.join(&doc.path).is_file() =>
                            {
                                Outcome::OpenDoc(root.join(&doc.path))
                            }
                            (crate::project::DocState::Base, Some(_)) => Outcome::Notice(format!(
                                "{} is on the default branch but not in the local checkout: pull it",
                                doc.path
                            )),
                            (crate::project::DocState::Base, None) => Outcome::OpenUrl(format!(
                                "https://github.com/{hub}/blob/HEAD/{}",
                                doc.path
                            )),
                            (state, _) => Outcome::Notice(format!(
                                "{} is {}: nothing to open",
                                doc.path,
                                state.as_str()
                            )),
                        };
                    }
                    2 => {
                        if let Some(child) = snap.children_of(number).get(cursor) {
                            let n = child.number;
                            self.open_item_screen(n);
                        }
                    }
                    3 => {
                        if let Some(p) = it.pulls.get(cursor) {
                            return Outcome::OpenUrl(p.url.clone());
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Outcome::None
    }
}

/// The Development kanban (spec §8.1): the fleet's WIP, Blocked and
/// Review columns over the screen's own rows, which are the Backlog. An
/// item with a card is listed once, in its column.
pub fn kanban_rows(
    backlog: Vec<Row>,
    dispatches: &[crate::project::fleet::Dispatch],
    snap: Option<&Snapshot>,
    filter: &str,
    collapsed: &BTreeSet<String>,
) -> Vec<Row> {
    use crate::project::fleet::Column;
    let Some(snap) = snap else { return backlog };
    let mut rows = Vec::new();
    let mut carded: Vec<u64> = Vec::new();
    for (column, key) in [
        (Column::Wip, "fleet:wip"),
        (Column::Blocked, "fleet:blocked"),
        (Column::Review, "fleet:review"),
    ] {
        let items: Vec<u64> = dispatches
            .iter()
            .filter(|d| d.column() == column)
            .filter(|d| snap.item(d.item).is_some_and(|i| matches_filter(i, filter)))
            .map(|d| d.item)
            .collect();
        if items.is_empty() {
            continue;
        }
        carded.extend(&items);
        rows.push(Row::Heading {
            key: key.to_string(),
            text: format!("fleet · {}", column.label()),
            count: items.len(),
        });
        if !collapsed.contains(key) {
            rows.extend(
                items
                    .into_iter()
                    .map(|number| Row::Item { number, depth: 0 }),
            );
        }
    }
    if rows.is_empty() {
        return backlog;
    }
    rows.extend(
        backlog
            .into_iter()
            .filter(|r| !matches!(r, Row::Item { number, .. } if carded.contains(number))),
    );
    rows
}

/// The skill of an interactive session on a work item.
pub const PROJECT_SKILL: &str = "project";

/// The opening message of a chat on an item: the skill's invocation, the
/// item, and where it stands, from the cache.
pub fn chat_opening(invocation: &str, item: &Item, snap: &Snapshot) -> String {
    let mut l = vec![
        format!("{invocation} #{}", item.number),
        String::new(),
        format!(
            "I want to talk about work item #{} of {}. This is what agent-mux has cached about it; read it again with `agent-mux project show {}` before you rely on it.",
            item.number, snap.hub, item.number
        ),
        String::new(),
    ];
    l.extend(cli::card_lines(item, snap));
    l.push(String::new());
    l.push("Start by telling me in a few lines where it stands and what its next step is. Run nothing that writes before I say yes.".to_string());
    l.join("\n")
}

/// The opening message of a session one of the operator's agents runs on
/// an item: the item and where it stands, and no skill. What the agent
/// does with it is its own instructions'.
pub fn agent_opening(agent: &str, item: &Item, snap: &Snapshot) -> String {
    let mut l = vec![
        format!(
            "Work item #{} of {} is yours to look at, as the agent `{agent}`. This is what agent-mux has cached about it; `agent-mux project show {}` reads it again.",
            item.number, snap.hub, item.number
        ),
        String::new(),
    ];
    l.extend(cli::card_lines(item, snap));
    l.push(String::new());
    l.push("Do for this item what your instructions say you do. Change nothing on GitHub (issues, labels, the board, pull requests) before I say yes: `agent-mux project next` shows the step the flow expects.".to_string());
    l.join("\n")
}

/// The editor request of an issue's description (`EditorRequest.asset_id`).
pub const BODY_EDITOR: &str = "project:body";

/// A change on GitHub, as the operator asked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    New(ops::NewItem),
    Move {
        number: u64,
        stage: String,
    },
    Repair {
        number: u64,
        stage: String,
        reason: String,
    },
    Triage {
        action: &'static str,
        number: u64,
        severity: Option<String>,
        reason: Option<String>,
        of: Option<u64>,
    },
    /// The board moves the pull requests already justify.
    Advance(Vec<ops::AutoMove>),
    /// Run the item's next document step, as `agent-mux project run`.
    RunStep {
        number: u64,
        /// Create the issues of the reviewed draft: the operator's approval.
        apply: bool,
    },
    /// Another `agent-mux project …` command for an item, as a process of
    /// its own: a fix-pr step, a merge.
    Process {
        number: u64,
        /// The command line after `project`, without `--dir`.
        args: Vec<String>,
        /// A few words: "the fix-pr step", "the merge".
        what: String,
    },
    /// The title, priority, milestone or description of an issue.
    Edit {
        number: u64,
        edit: crate::project::edit::Edit,
    },
    /// A person's decisions on the findings of a critique: one comment.
    Decide {
        number: u64,
        ask: crate::project::decide::Ask,
    },
}

impl Op {
    /// A few words for the status line while it runs.
    pub fn label(&self) -> String {
        match self {
            Op::New(n) => format!(
                "creating the {}",
                n.item_type.map_or("item", ItemType::as_str)
            ),
            Op::Move { number, .. } => format!("moving #{number}"),
            Op::Repair { number, .. } => format!("repairing the stage of #{number}"),
            Op::Triage { number, .. } => format!("triaging #{number}"),
            Op::Advance(m) => format!("making {} board move(s)", m.len()),
            Op::RunStep { number, .. } => format!("starting the next step of #{number}"),
            Op::Process { number, what, .. } => format!("starting {what} of #{number}"),
            Op::Edit { number, .. } => format!("editing #{number}"),
            Op::Decide { number, .. } => format!("recording the decisions on #{number}"),
        }
    }
}

/// What a picker's choice is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    MoveTo(u64),
    RepairTo(u64),
    /// The severity a Bug is accepted with; the first option keeps its own.
    Severity(u64),
    /// Which of the operator's agents works on the item.
    Agent(u64),
    /// Which reading of the Project is asked for, or shown again.
    Insights,
}

/// What a typed line is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextFor {
    RepairReason {
        number: u64,
        stage: String,
    },
    RejectReason(u64),
    DuplicateOf(u64),
    /// The login of the developer an item is dispatched to.
    DispatchTo(u64),
}

/// The new-item form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewForm {
    /// An index into [`ItemType::ALL`].
    pub item_type: usize,
    pub title: String,
    /// The parent's number, as typed.
    pub parent: String,
    /// 0 is none; then an index into the priorities, plus one.
    pub priority: usize,
    /// The field with the keyboard: type, title, parent, priority.
    pub field: usize,
}

/// The edit form: an item's title, priority and milestone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditForm {
    pub number: u64,
    /// The title without its `[TYPE]` tag, which an edit never changes.
    pub title: String,
    /// 0 is none; then an index into the priorities, plus one.
    pub priority: usize,
    /// "none", then the milestones the item may be put in.
    pub milestones: Vec<String>,
    pub milestone: usize,
    /// The field with the keyboard, one of [`EditForm::FIELDS`].
    pub field: usize,
    /// What the item had when the form opened: title, priority, milestone.
    pub was: (String, usize, usize),
    /// The item's own type, and the choice: 0 keeps it, then an index
    /// into [`ItemType::ALL`], plus one.
    pub own_type: Option<ItemType>,
    pub item_type: usize,
    /// 0 is none; then an index into the areas, plus one.
    pub area: usize,
    pub was_area: usize,
    /// The title of a milestone to create, used when the milestone
    /// chosen is the last one, [`EditForm::NEW_MILESTONE`].
    pub new_milestone: String,
    /// The logins, with commas.
    pub assignees: String,
    pub was_assignees: String,
    /// Labels to add, and with a `-` before the name to remove.
    pub labels: String,
}

impl EditForm {
    /// The form of an item, from the snapshot: its own milestone, then
    /// the open ones.
    pub fn of(item: &Item, snap: &Snapshot) -> Self {
        let mut milestones = vec![crate::project::edit::NONE.to_string()];
        milestones.extend(
            snap.milestones
                .iter()
                .filter(|m| m.open || Some(&m.title) == item.milestone.as_ref())
                .map(|m| m.title.clone()),
        );
        if let Some(own) = &item.milestone
            && !milestones[1..].contains(own)
        {
            milestones.push(own.clone());
        }
        let milestone = item
            .milestone
            .as_ref()
            .and_then(|own| milestones[1..].iter().position(|m| m == own))
            .map_or(0, |i| i + 1);
        let priority = item
            .priority
            .as_ref()
            .and_then(|p| PRIORITIES.iter().position(|x| x == p))
            .map_or(0, |i| i + 1);
        milestones.push(Self::NEW_MILESTONE.to_string());
        let title = item.name().to_string();
        let area = item
            .fields
            .get(FIELD_AREA)
            .and_then(|a| AREAS.iter().position(|x| x == a))
            .map_or(0, |i| i + 1);
        let assignees = item.assignees.join(", ");
        EditForm {
            number: item.number,
            was: (title.clone(), priority, milestone),
            title,
            priority,
            milestones,
            milestone,
            field: 0,
            own_type: item.item_type,
            item_type: 0,
            area,
            was_area: area,
            new_milestone: String::new(),
            was_assignees: assignees.clone(),
            assignees,
            labels: String::new(),
        }
    }

    /// The fields, in order.
    pub const FIELDS: [&'static str; 8] = [
        "title",
        "type",
        "priority",
        "area",
        "milestone",
        "new name",
        "assignees",
        "labels ±",
    ];
    /// The last milestone of the list: one that is created.
    pub const NEW_MILESTONE: &'static str = "+ a new milestone";

    /// The type the form shows: the one chosen, or the item's own.
    pub fn type_name(&self) -> String {
        match self
            .item_type
            .checked_sub(1)
            .and_then(|i| ItemType::ALL.get(i))
        {
            Some(t) => t.as_str().to_string(),
            None => format!(
                "{} (as it is)",
                self.own_type.map_or("none", ItemType::as_str)
            ),
        }
    }

    pub fn area_name(i: usize) -> &'static str {
        i.checked_sub(1)
            .and_then(|i| AREAS.get(i))
            .copied()
            .unwrap_or(crate::project::edit::NONE)
    }

    fn creates_milestone(&self) -> bool {
        self.milestones.get(self.milestone).map(String::as_str) == Some(Self::NEW_MILESTONE)
    }

    fn priority_name(i: usize) -> &'static str {
        i.checked_sub(1)
            .and_then(|i| PRIORITIES.get(i))
            .copied()
            .unwrap_or(crate::project::edit::NONE)
    }

    /// What the operator changed, and a line for each change.
    pub fn changes(&self) -> (crate::project::edit::Edit, Vec<String>) {
        let mut edit = crate::project::edit::Edit::default();
        let mut lines = Vec::new();
        let title = self.title.trim();
        if title != self.was.0 {
            lines.push(format!(
                "title: «{}» → «{title}» (its [TYPE] tag stays)",
                self.was.0
            ));
            edit.title = Some(title.to_string());
        }
        if self.priority != self.was.1 {
            let to = Self::priority_name(self.priority);
            lines.push(format!(
                "priority: {} → {to} (the label and the board's field)",
                Self::priority_name(self.was.1)
            ));
            edit.priority = Some(self.priority.checked_sub(1).map(|_| to.to_string()));
        }
        if self.creates_milestone() {
            let name = self.new_milestone.trim();
            lines.push(format!(
                "milestone: a new one, \"{name}\", is created and the item put in it"
            ));
            edit.milestone = Some(Some(name.to_string()));
            edit.create_milestone = true;
        } else if self.milestone != self.was.2 {
            let name = |i: usize| self.milestones.get(i).map_or("none", String::as_str);
            lines.push(format!(
                "milestone: {} → {}",
                name(self.was.2),
                name(self.milestone)
            ));
            edit.milestone = Some(
                self.milestone
                    .checked_sub(1)
                    .and_then(|_| self.milestones.get(self.milestone).cloned()),
            );
        }
        if let Some(to) = self
            .item_type
            .checked_sub(1)
            .and_then(|i| ItemType::ALL.get(i))
            && Some(*to) != self.own_type
        {
            lines.push(format!(
                "type: {} → {} (the title's tag, the label and the board's field; its stage stays)",
                self.own_type.map_or("none", ItemType::as_str),
                to.as_str()
            ));
            edit.item_type = Some(*to);
        }
        if self.area != self.was_area {
            let to = Self::area_name(self.area);
            lines.push(format!(
                "area: {} → {to} (the board's field, and the description's line when it has one)",
                Self::area_name(self.was_area)
            ));
            edit.area = Some(self.area.checked_sub(1).map(|_| to.to_string()));
        }
        let people = crate::project::edit::Edit::list(&self.assignees);
        if people != crate::project::edit::Edit::list(&self.was_assignees) {
            lines.push(format!(
                "assignees: {} → {}",
                if self.was_assignees.is_empty() {
                    "none"
                } else {
                    self.was_assignees.as_str()
                },
                if people.is_empty() {
                    "none".to_string()
                } else {
                    people.join(", ")
                }
            ));
            edit.assignees = Some(people);
        }
        for name in crate::project::edit::Edit::list(&self.labels) {
            match name.strip_prefix('-') {
                Some(gone) if !gone.trim().is_empty() => {
                    edit.remove_labels.push(gone.trim().to_string())
                }
                Some(_) => {}
                None => edit.add_labels.push(name),
            }
        }
        if !edit.add_labels.is_empty() || !edit.remove_labels.is_empty() {
            let mut parts = Vec::new();
            if !edit.add_labels.is_empty() {
                parts.push(format!("+ {}", edit.add_labels.join(", ")));
            }
            if !edit.remove_labels.is_empty() {
                parts.push(format!("− {}", edit.remove_labels.join(", ")));
            }
            lines.push(format!("labels: {}", parts.join("  ")));
        }
        (edit, lines)
    }
}

/// The decisions' form: the findings of the last critique, each with a
/// choice, then an instruction for the next critique and a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecideForm {
    pub number: u64,
    pub kind: crate::project::critique::Kind,
    pub findings: Vec<crate::project::critique::Listed>,
    /// Per finding: 0 no decision, 1 accepted as a risk, 2 the document
    /// is right.
    pub choices: Vec<usize>,
    pub was: Vec<usize>,
    pub guidance: String,
    pub was_guidance: String,
    /// Why, for the decisions made now.
    pub note: String,
    /// A finding, then the instruction, then the note.
    pub cursor: usize,
}

impl DecideForm {
    pub const CHOICES: [&'static str; 3] = ["no decision", "accept the risk", "document is right"];

    pub fn of(plan: &crate::project::decide::DecidePlan) -> Self {
        use crate::project::critique::{DISPOSITION_ACCEPT, DISPOSITION_CORRECT};
        let choices: Vec<usize> = plan
            .findings
            .iter()
            .map(|f| {
                match plan
                    .standing
                    .get(&f.fingerprint)
                    .map(|d| d.disposition.as_str())
                {
                    Some(DISPOSITION_ACCEPT) => 1,
                    Some(DISPOSITION_CORRECT) => 2,
                    _ => 0,
                }
            })
            .collect();
        let guidance = plan.standing.guidance.clone().unwrap_or_default();
        DecideForm {
            number: plan.number,
            kind: plan.kind,
            findings: plan.findings.clone(),
            was: choices.clone(),
            choices,
            was_guidance: guidance.clone(),
            guidance,
            note: String::new(),
            cursor: 0,
        }
    }

    /// What the operator changed, and a line for each change.
    pub fn changes(&self) -> (crate::project::decide::Ask, Vec<String>) {
        let mut ask = crate::project::decide::Ask {
            kind: Some(self.kind),
            ..Default::default()
        };
        let mut lines = Vec::new();
        for (i, f) in self.findings.iter().enumerate() {
            if self.choices[i] == self.was[i] {
                continue;
            }
            match self.choices[i] {
                1 => ask.accept.push(f.fingerprint.clone()),
                2 => ask.correct.push(f.fingerprint.clone()),
                _ => ask.clear.push(f.fingerprint.clone()),
            }
            let text: String = f.text.chars().take(70).collect();
            lines.push(format!(
                "{}: {} → {}",
                text,
                Self::CHOICES[self.was[i]],
                Self::CHOICES[self.choices[i]]
            ));
        }
        let guidance = self.guidance.trim();
        if guidance != self.was_guidance.trim() {
            lines.push(format!(
                "instruction for the next critique: {}",
                if guidance.is_empty() {
                    "none"
                } else {
                    guidance
                }
            ));
            ask.guidance = Some((!guidance.is_empty()).then(|| guidance.to_string()));
        }
        let note = self.note.trim();
        if !note.is_empty() && !(ask.accept.is_empty() && ask.correct.is_empty()) {
            lines.push(format!("why: {note}"));
            ask.note = Some(note.to_string());
        }
        (ask, lines)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Modal {
    Pick {
        what: Pick,
        title: String,
        options: Vec<String>,
        cursor: usize,
    },
    Text {
        what: TextFor,
        label: String,
        text: String,
    },
    New(NewForm),
    Edit(EditForm),
    /// A person's decisions on the findings of a critique.
    Decide(DecideForm),
    /// What will be written, and the operator's yes.
    Confirm {
        lines: Vec<String>,
        op: Op,
    },
}

/// What a finished change left: its report, and the snapshot with the
/// changed issues read again.
pub struct OpDone {
    pub result: Result<ops::Report, String>,
    pub snap: Option<Snapshot>,
}

impl std::fmt::Debug for OpDone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpDone")
            .field("result", &self.result)
            .finish()
    }
}

/// The type a new item under `parent` most likely is.
fn child_type(parent: Option<ItemType>) -> ItemType {
    match parent {
        Some(ItemType::Initiative) => ItemType::Epic,
        Some(ItemType::Epic) => ItemType::Feature,
        Some(ItemType::Feature) => ItemType::Story,
        Some(ItemType::Story) => ItemType::Task,
        _ => ItemType::Feature,
    }
}

impl ProjectView {
    /// A verb on a row of the Milestones screen: `r` reads the tab again,
    /// `Q` starts the QA trail's next command, `C` the set critique.
    fn milestone_key(&mut self, c: char, m: &crate::project::Milestone) -> Outcome {
        use crate::project::trail;
        let Some(snap) = &self.snap else {
            return Outcome::None;
        };
        let reference = m.number.to_string();
        match c {
            'r' => {
                let tab = self.tab;
                if !(TAB_TRAIL..=TAB_AUDIT).contains(&tab) {
                    return Outcome::Notice(
                        "[Ctrl+R] reads the Project again; [r] reads the QA trail, Preflight and Audit tabs again".into(),
                    );
                }
                if self.milestone_pending.contains(&(m.number, tab)) {
                    return Outcome::Notice("it is being read".into());
                }
                // the tick sees a tab with nothing read and reads it
                self.milestone_reads
                    .retain(|r| !(r.milestone == m.number && r.tab == tab));
                Outcome::None
            }
            'Q' => {
                let features = trail_features(snap, &m.title);
                let in_qa = features
                    .iter()
                    .filter(|f| f.scope == trail::Scope::InCycle)
                    .count();
                if in_qa == 0 {
                    return Outcome::Notice(format!(
                        "\"{}\": no Feature is in QA, so a cycle has nothing to test",
                        m.title
                    ));
                }
                let waiting = trail::run_gate(&features);
                let list = |n: &[u64]| {
                    n.iter()
                        .map(|n| format!("#{n}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                self.modal = Some(if waiting.is_empty() {
                    Modal::Confirm {
                        lines: vec![
                            format!("Run a QA cycle of milestone \"{}\"?", m.title),
                            format!("{in_qa} Feature(s) in QA. Each is tested by `agent-mux project qa` in a worktree of its own; a later cycle tests only what changed since the last."),
                            "Each run writes what a QA run writes: the report on the issue, `qa-approved` and the board move when green, one Bug per failed scenario when red.".into(),
                            "The cycle's report is published by pull request and summarized in the milestone's description.".into(),
                        ],
                        op: Op::Process {
                            number: 0,
                            args: vec!["qa-trail".into(), "run".into(), reference],
                            what: "the QA cycle".into(),
                        },
                    }
                } else {
                    Modal::Confirm {
                        lines: vec![
                            format!("Write the QA plans milestone \"{}\" lacks?", m.title),
                            format!("A cycle starts only with every Feature in QA released, and {} is not.", list(&waiting)),
                            "For each Feature with a merged spec and plan, a read-only session writes qa-plan.md and a second one audits it; a clean audit adds `spec-wave:qa-ready`. A plan that is already there is audited as it is.".into(),
                            "Each plan is published by pull request; nothing is written to your checkout.".into(),
                        ],
                        op: Op::Process {
                            number: 0,
                            args: vec!["qa-trail".into(), "plan".into(), reference],
                            what: "the QA plans".into(),
                        },
                    }
                });
                Outcome::None
            }
            'S' => {
                let features = milestone_features(snap, Some(&m.title));
                let inventory = crate::project::audit::inspect_milestone(&features);
                if inventory.gerar.is_empty() {
                    return Outcome::Notice(format!(
                        "\"{}\": no Feature lacks its spec (one waiting for its merge is not one to write)",
                        m.title
                    ));
                }
                let list = inventory
                    .gerar
                    .iter()
                    .map(|f| format!("#{}", f.number))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.modal = Some(Modal::Confirm {
                    lines: vec![
                        format!("Write the specs milestone \"{}\" lacks?", m.title),
                        format!("The preflight is read again; with no block, the next step of {list} runs, one Feature at a time: a read-only session writes spec.md."),
                        "Each spec is published by pull request on its own branch; nothing is written to your checkout and nothing is merged.".into(),
                    ],
                    op: Op::Process {
                        number: 0,
                        args: vec![
                            "preflight".into(),
                            "--milestone".into(),
                            reference,
                            "--generate".into(),
                        ],
                        what: "the milestone's specs".into(),
                    },
                });
                Outcome::None
            }
            _ => {
                let open = milestone_features(snap, Some(&m.title)).len();
                if open < 2 {
                    return Outcome::Notice(format!(
                        "\"{}\": the set critique reads the specs against each other, and there {} open Feature",
                        m.title,
                        if open == 0 {
                            "is no".to_string()
                        } else {
                            "is one".to_string()
                        }
                    ));
                }
                self.modal = Some(Modal::Confirm {
                    lines: vec![
                        format!("Run the set critique of milestone \"{}\"?", m.title),
                        format!("The audit is read again, then one read-only session on Claude Code reads the specs of the {open} open Features against each other."),
                        "Its findings are written to the command's output as a comment ready for the issues. Nothing is posted and no file changes.".into(),
                    ],
                    op: Op::Process {
                        number: 0,
                        args: vec![
                            "audit".into(),
                            "--milestone".into(),
                            reference,
                            "--critique".into(),
                        ],
                        what: "the set critique".into(),
                    },
                });
                Outcome::None
            }
        }
    }

    /// The item a verb acts on: the item screen's, else the row's.
    pub fn target(&self) -> Option<&Item> {
        if self.item.is_some() {
            self.open_item()
        } else {
            self.selected_item()
        }
    }

    /// A verb's key. `None`: the key is not a verb here.
    fn verb_key(&mut self, c: char) -> Option<Outcome> {
        // the fleet's keys are the Development screen's alone
        let fleet_key = matches!(c, 'd' | 'x' | 'b' | 'T') && self.screen == Screen::Development;
        if !fleet_key
            && !matches!(
                c,
                'n' | 'm'
                    | 'M'
                    | 't'
                    | 'R'
                    | 'D'
                    | 'A'
                    | 'r'
                    | 'f'
                    | 'P'
                    | 'E'
                    | 'W'
                    | 'c'
                    | 'a'
                    | 'I'
                    | 'Q'
                    | 'e'
                    | 'V'
            )
            && !(matches!(c, 'C' | 'S') && self.selected_milestone().is_some())
        {
            return None;
        }
        if self.snap.is_none() {
            return Some(Outcome::Notice("the Project is not read yet".into()));
        }
        if let Some(what) = &self.busy {
            return Some(Outcome::Notice(format!("wait: {what}")));
        }
        if let Some(m) = self.selected_milestone().cloned()
            && matches!(c, 'r' | 'Q' | 'C' | 'S')
        {
            return Some(self.milestone_key(c, &m));
        }
        let target = self.target().cloned();
        let need = |what: &str| Some(Outcome::Notice(format!("select an item to {what}")));
        match c {
            'T' if fleet_key => {
                use crate::project::fleet::State;
                let Some(it) = target else {
                    return need("dispatch to a developer");
                };
                let n = it.number;
                if let Some(d) = self
                    .dispatches
                    .iter()
                    .find(|d| d.item == n && d.state != State::Blocked)
                {
                    return Some(Outcome::Notice(format!(
                        "#{n} is already dispatched: {}",
                        d.line(crate::project::now_ns())
                    )));
                }
                self.modal = Some(Modal::Text {
                    what: TextFor::DispatchTo(n),
                    label: format!("Dispatch #{n} to which developer? (their GitHub login)"),
                    text: String::new(),
                });
            }
            'd' | 'x' | 'b' if fleet_key => {
                use crate::project::fleet::State;
                let Some(it) = target else {
                    return need(if c == 'd' { "dispatch" } else { "take back" });
                };
                let n = it.number;
                let card = self.dispatches.iter().find(|d| d.item == n);
                let now = crate::project::now_ns();
                if c == 'd' {
                    if let Some(d) = card.filter(|d| d.state != State::Blocked) {
                        return Some(Outcome::Notice(format!(
                            "#{n} is already dispatched: {}",
                            d.line(now)
                        )));
                    }
                    self.modal = Some(Modal::Confirm {
                        lines: vec![
                            format!("Dispatch #{n} to the fleet?"),
                            "Its card goes to WIP. When a slot is free, a run takes the item's lease on the hub's remote and does what `r` does: a Story's build, a Feature's stack or a Bug's fix, each reviewed before it is delivered.".into(),
                            "A run that fails is tried again, up to three times; then the card is Blocked with the reason. `x` takes it back.".into(),
                            "This starts the fleet's runner on this machine if none is going. Nothing is merged.".into(),
                        ],
                        op: Op::Process {
                            number: n,
                            args: vec![
                                "fleet".into(),
                                "run".into(),
                                "--once".into(),
                                "--dispatch".into(),
                                n.to_string(),
                            ],
                            what: "the fleet's run".into(),
                        },
                    });
                    return Some(Outcome::None);
                }
                let Some(d) = card else {
                    return Some(Outcome::Notice(format!(
                        "#{n} was not dispatched: it is in Backlog"
                    )));
                };
                self.modal = Some(Modal::Confirm {
                    lines: vec![
                        format!("Take #{n} back to Backlog?"),
                        format!("Now: {}", d.line(now)),
                        if d.state == State::Running {
                            "Its run is stopped and its lease released. What it already pushed stays.".into()
                        } else {
                            "No run is going for it: only the card moves.".to_string()
                        },
                    ],
                    op: Op::Process {
                        number: n,
                        args: vec!["cancel".into(), n.to_string()],
                        what: "the cancellation".into(),
                    },
                });
            }
            'V' => {
                let Some(it) = target else {
                    return need("decide on the findings of");
                };
                return Some(Outcome::LoadDecide(it.number));
            }
            'c' => {
                let Some(it) = target else {
                    return need("talk about");
                };
                return Some(Outcome::Chat(it.number));
            }
            'Q' => {
                use crate::project::qa::{self, Gate};
                let Some(it) = target else {
                    return need("run QA on");
                };
                let Some(snap) = &self.snap else {
                    return Some(Outcome::None);
                };
                // a Feature whose plan is not released: the step that writes
                // it, or audits the one that is there
                if it.item_type == Some(ItemType::Feature)
                    && !it.has_label(crate::project::contract::LABEL_QA_READY)
                {
                    let n = it.number;
                    self.modal = Some(Modal::Confirm {
                        lines: vec![
                            format!("Write the QA plan of #{n}?"),
                            "A read-only session writes qa-plan.md from the merged spec and plan, with scenarios for each Story. agent-mux validates it and opens its pull request; nothing is written to your checkout.".into(),
                            "A plan that is already there (merged, or on its pull request) is not written again: it is validated and audited as it is, so your edits stay.".into(),
                            "A second session audits the plan. Clean: `spec-wave:qa-ready` is added, and `Q` then runs the scenarios. Grave findings: `spec-wave:critique-failed`, and nothing runs until the plan is corrected.".into(),
                        ],
                        op: Op::Process {
                            number: n,
                            args: vec![
                                "run".into(),
                                n.to_string(),
                                "--step".into(),
                                "qa-plan".into(),
                            ],
                            what: "the QA plan".into(),
                        },
                    });
                    return Some(Outcome::None);
                }
                // the gate, from the cache; the command decides on what GitHub says
                let feature = snap
                    .ancestor(it.number, ItemType::Feature)
                    .map(|f| f.labels.clone());
                let gate = qa::gate(
                    it.item_type,
                    &it.labels,
                    if it.item_type == Some(ItemType::Bug) {
                        None
                    } else {
                        Some(feature.as_deref().unwrap_or(&[]))
                    },
                    it.stage.as_deref(),
                );
                match gate {
                    Gate::Refused { message, .. } | Gate::Nothing(message) => {
                        return Some(Outcome::Notice(format!("#{}: {message}", it.number)));
                    }
                    Gate::Run => {}
                }
                let n = it.number;
                self.modal = Some(Modal::Confirm {
                    lines: vec![
                        format!("Run QA on #{n}?"),
                        "A session on Claude Code executes the scenarios of the QA plan (a Bug's regression test) in a temporary worktree at the default branch. It fixes nothing.".into(),
                        "Green: `spec-wave:qa-approved`, and the item moves to Homologação (a Bug to Deploy); the Feature follows when every Story passed.".into(),
                        "Red: one Bug per failed scenario is created under the Story, with its bug.md on a pull request, and the item stays in QA.".into(),
                        "Blocked with no failure: only the report is posted. It takes minutes.".into(),
                    ],
                    op: Op::Process {
                        number: n,
                        args: vec!["qa".into(), n.to_string()],
                        what: "QA".into(),
                    },
                });
            }
            'I' => {
                use crate::project::insights::{self, Scope};
                // a reading that was kept is offered first, then the four to ask for
                let mut options: Vec<String> = insights::saved(&self.scratch, &self.hub())
                    .into_iter()
                    .map(|(s, _)| format!("show the last {}", s.as_str()))
                    .collect();
                options.extend(Scope::ALL.iter().map(|s| format!("ask: {}", s.label())));
                self.modal = Some(Modal::Pick {
                    what: Pick::Insights,
                    title: "Insights: a read-only session reads the Project; nothing is written"
                        .into(),
                    options,
                    cursor: 0,
                });
            }
            'a' => {
                let Some(it) = target else {
                    return need("run an agent on");
                };
                if self.agents.is_empty() {
                    return Some(Outcome::Notice(
                        "no agent to run: write one with `agent-mux agent new <name>` (docs/agents.md)"
                            .into(),
                    ));
                }
                self.modal = Some(Modal::Pick {
                    what: Pick::Agent(it.number),
                    title: format!("Run an agent on #{} (an interactive session)", it.number),
                    options: self
                        .agents
                        .iter()
                        .map(|(name, what)| {
                            if what.is_empty() {
                                name.clone()
                            } else {
                                format!("{name} — {what}")
                            }
                        })
                        .collect(),
                    cursor: 0,
                });
            }
            'e' => {
                let Some(it) = target else {
                    return need("edit");
                };
                let form = self.snap.as_ref().map(|s| EditForm::of(&it, s));
                self.modal = form.map(Modal::Edit);
            }
            'E' | 'W' => {
                use crate::project::assist::{self, Kind};
                let Some(it) = target else {
                    return need(if c == 'E' { "estimate" } else { "refine" });
                };
                let kind = if c == 'E' {
                    Kind::Estimate
                } else {
                    Kind::Refine
                };
                let what = kind.as_str();
                let n = it.number;
                // a proposal that waits is written; with none, one is asked for
                self.modal = Some(match assist::load(&self.scratch, &self.hub(), n, kind) {
                    Some(p) => {
                        let mut lines = vec![format!("Write the proposed {what} of #{n}?")];
                        lines.extend(assist::lines(&p, false));
                        lines.push(match kind {
                            Kind::Estimate => format!(
                                "It sets `{}` on the board. `agent-mux project estimate {n} --discard` drops the proposal instead.",
                                assist::FIELD_STORY_POINTS
                            ),
                            Kind::Refine => format!(
                                "It replaces the issue's description, unless it changed since. Read the whole text first: `agent-mux project refine {n} --yes` prints it, and `--discard` drops it."
                            ),
                        });
                        Modal::Confirm {
                            lines,
                            op: Op::Process {
                                number: n,
                                args: vec![what.into(), n.to_string(), "--yes".into()],
                                what: format!("writing the proposed {what}"),
                            },
                        }
                    }
                    None => Modal::Confirm {
                        lines: vec![
                            match kind {
                                Kind::Estimate => format!("Estimate #{n} in story points?"),
                                Kind::Refine => format!("Propose a clearer description of #{n}?"),
                            },
                            "A read-only session on Claude Code reads the item, what is under it and its documents.".into(),
                            match kind {
                                Kind::Estimate => "It answers a number of the board's scale, why, and what could change it.".into(),
                                Kind::Refine => "It answers the new description, what changed, and the questions only a person can answer. What is asked does not change.".into(),
                            },
                            format!("Nothing is written: the proposal waits on the item's card, and `{c}` again writes it after you read it."),
                        ],
                        op: Op::Process {
                            number: n,
                            args: vec![what.into(), n.to_string()],
                            what: format!("the {what}"),
                        },
                    },
                });
            }
            'f' => {
                let Some(it) = target else {
                    return need("fix its pull request");
                };
                let open: Vec<&crate::project::Pull> =
                    it.pulls.iter().filter(|p| p.open()).collect();
                let [pull] = open.as_slice() else {
                    return Some(Outcome::Notice(format!(
                        "#{}: fix-pr needs one open pull request, and it has {}",
                        it.number,
                        open.len()
                    )));
                };
                if !matches!(it.item_type, Some(ItemType::Story | ItemType::Bug)) {
                    return Some(Outcome::Notice(format!(
                        "#{}: fix-pr works on the pull request of a Story or a Bug",
                        it.number
                    )));
                }
                self.modal = Some(Modal::Confirm {
                    lines: vec![
                        format!(
                            "Fix what the review of pull request #{} asked for (#{})",
                            pull.number, it.number
                        ),
                        "It reads the review threads that are not resolved. With none, it stops and writes nothing.".into(),
                        format!("A session on Claude Code commits one fix per comment in a worktree on `{}`.", pull.head),
                        "A second session reviews the fixes; the work goes back to the first at most twice.".into(),
                        "If the review approves, agent-mux pushes to that branch, answers each comment with its commit and leaves a summary.".into(),
                    ],
                    op: Op::Process {
                        number: it.number,
                        args: vec![
                            "run".into(),
                            it.number.to_string(),
                            "--step".into(),
                            "fix-pr".into(),
                        ],
                        what: "the fix-pr step".into(),
                    },
                });
            }
            'P' => {
                let Some(it) = target else {
                    return need("merge");
                };
                let Some(snap) = &self.snap else {
                    return Some(Outcome::None);
                };
                // the plan as the cache has it; the command reads GitHub
                // again before it merges anything
                let sorted = match crate::project::merge::scope(snap, it.number) {
                    Ok(s) => s,
                    Err(e) => return Some(Outcome::Notice(e)),
                };
                let plan = crate::project::merge::plan(&sorted, snap, &Default::default());
                if let Some(block) = plan.blocks.first() {
                    return Some(Outcome::Notice(format!("#{}: {block}", it.number)));
                }
                if plan.queue.is_empty() {
                    return Some(Outcome::Notice(format!(
                        "#{}: {}",
                        it.number,
                        if plan.done.is_empty() {
                            "no open pull request to merge"
                        } else {
                            "everything is merged already"
                        }
                    )));
                }
                let mut lines = vec![format!("Merge #{}", it.number)];
                lines.extend(crate::project::merge::plan_lines(&plan, &snap.hub));
                lines.push("Each one is merged with a merge commit and its item moves to QA; the branches are deleted at the end.".into());
                lines.push("GitHub is read again first: a draft, or a merge GitHub refuses, stops the queue there.".into());
                self.modal = Some(Modal::Confirm {
                    lines,
                    op: Op::Process {
                        number: it.number,
                        args: vec!["merge".into(), it.number.to_string(), "--yes".into()],
                        what: "the merge".into(),
                    },
                });
            }
            'r' => {
                let Some(it) = target else {
                    return need("run its next step");
                };
                let Some(snap) = &self.snap else {
                    return Some(Outcome::None);
                };
                // development: a Story, or a Bug past its triage
                if let Some(d) = build::decision(&it, snap, false) {
                    let line = cli::decision_lines(&d).join(" · ");
                    if !d.runnable() {
                        return Some(Outcome::Notice(format!("#{}: {line}", it.number)));
                    }
                    let (what, lines): (&str, Vec<String>) = match it.item_type {
                        Some(ItemType::Feature) => (
                            "Build Feature",
                            vec![
                                "Each pending Story is built by a session on Claude Code in a worktree, forked from the pull request of the Story before it in the same repository, and reviewed by a second session.".into(),
                                "After each approval agent-mux pushes the branch, opens a draft pull request and moves the Story to Code Review. A Story that is not approved stops the stack; running the Feature again resumes.".into(),
                                "When the last Story is delivered, the Feature's pull requests are marked ready for review together and the Feature moves to Code Review.".into(),
                                "It takes minutes per Story; nothing is merged.".into(),
                            ],
                        ),
                        Some(ItemType::Task) => (
                            "Build Task",
                            vec![
                                "A session on Claude Code writes this Task alone in a worktree of the code repository, forked from its default branch, and commits it.".into(),
                                "A second session reviews the committed diff; the work goes back to the first at most twice.".into(),
                                "If the review approves, agent-mux pushes the branch, opens a draft pull request for the Task and moves it to Done.".into(),
                                "It takes minutes; nothing is merged.".into(),
                            ],
                        ),
                        t => (
                            if t == Some(ItemType::Bug) { "Fix Bug" } else { "Build Story" },
                            vec![
                                "A session on Claude Code writes the code in a worktree of the code repository, forked from its default branch or from the pull request of the Story it is stacked on, and commits it. A Story that changes several repositories is built one repository at a time.".into(),
                                "A second session reviews the committed diff; the work goes back to the first at most twice.".into(),
                                "If the review approves, agent-mux pushes the branch, opens a draft pull request and moves the board to Code Review. The last Story of a Feature marks the Feature's pull requests ready for review.".into(),
                                "The board moves to Desenvolvimento as soon as it starts. It takes minutes; nothing is merged.".into(),
                            ],
                        ),
                    };
                    let mut all = vec![format!("{what} #{}: {line}", it.number)];
                    all.extend(lines);
                    self.modal = Some(Modal::Confirm {
                        lines: all,
                        op: Op::RunStep {
                            number: it.number,
                            apply: false,
                        },
                    });
                    return Some(Outcome::None);
                }
                let d = next::next_step(&it);
                let line = cli::decision_lines(&d).join(" · ");
                use next::Action::*;
                let runs = matches!(
                    d.action,
                    GenerateSpec
                        | GeneratePlan
                        | GenerateBug
                        | Validate
                        | Decompose
                        | DecomposeApply
                ) && d.blocked.is_none();
                if !runs {
                    let said = cli::decision_lines(&next::describe(&it, snap)).join(" · ");
                    return Some(Outcome::Notice(format!("#{}: {said}", it.number)));
                }
                let mut lines = vec![format!("Run the next step of #{}: {line}", it.number)];
                if d.action == Validate {
                    lines.push("It checks the merged documents and, if they pass, adds the approval label.".into());
                    lines.push("It comments on the issue either way.".into());
                } else if d.action == DecomposeApply {
                    lines.push("It creates the Story and Task issues of the reviewed draft, in Ready, linked and labelled.".into());
                    lines.push(
                        "Applying is your approval of the draft: it cannot be applied twice."
                            .into(),
                    );
                } else if d.action == Decompose {
                    lines.push("A read-only session on Claude Code drafts the Stories and Tasks, or the merged draft is audited as it is.".into());
                    lines.push("agent-mux publishes the draft as decomposition.md on a pull request. No issue is created.".into());
                    lines.push("A second session audits it; a grave finding adds `spec-wave:critique-failed`.".into());
                } else {
                    lines.push("A read-only session on Claude Code writes the document.".into());
                    lines.push(
                        "agent-mux then publishes it on a pull request and comments on the issue."
                            .into(),
                    );
                    if d.action != GenerateSpec {
                        lines.push("A second session audits it; a grave finding adds `spec-wave:critique-failed`.".into());
                    }
                }
                self.modal = Some(Modal::Confirm {
                    lines,
                    op: Op::RunStep {
                        number: it.number,
                        apply: d.action == DecomposeApply,
                    },
                });
            }
            'n' => {
                let parent = target.as_ref().filter(|t| {
                    matches!(
                        t.item_type,
                        Some(
                            ItemType::Initiative
                                | ItemType::Epic
                                | ItemType::Feature
                                | ItemType::Story
                        )
                    )
                });
                let t = child_type(parent.and_then(|p| p.item_type));
                self.modal = Some(Modal::New(NewForm {
                    item_type: ItemType::ALL.iter().position(|x| *x == t).unwrap_or(2),
                    title: String::new(),
                    parent: parent.map(|p| p.number.to_string()).unwrap_or_default(),
                    priority: 0,
                    field: 1,
                }));
            }
            'm' | 'M' => {
                let Some(it) = target else {
                    return need("move");
                };
                if it.item_type == Some(ItemType::Spike) {
                    return Some(Outcome::Notice(
                        "a Spike's stage is moved by hand on the board".into(),
                    ));
                }
                let repair = c == 'M';
                let options: Vec<String> = STAGE_ORDER
                    .iter()
                    .filter(|s| repair || stage::plan_move(it.stage.as_deref(), s).advance)
                    .filter(|s| it.stage.as_deref() != Some(**s))
                    .map(|s| s.to_string())
                    .collect();
                if options.is_empty() {
                    let why = match it.stage.as_deref().map(stage::kind) {
                        Some(stage::Kind::Canonical) => "it is at the last stage",
                        _ => "its column is not a stage of the flow: [M] repairs it",
                    };
                    return Some(Outcome::Notice(format!(
                        "#{} cannot advance: {why}",
                        it.number
                    )));
                }
                self.modal = Some(Modal::Pick {
                    title: if repair {
                        format!(
                            "Repair the stage of #{} (may go back; leaves a note)",
                            it.number
                        )
                    } else {
                        format!("Move #{} to", it.number)
                    },
                    what: if repair {
                        Pick::RepairTo(it.number)
                    } else {
                        Pick::MoveTo(it.number)
                    },
                    options,
                    cursor: 0,
                });
            }
            't' | 'R' | 'D' => {
                let Some(it) = target.filter(|t| t.item_type == Some(ItemType::Bug)) else {
                    return Some(Outcome::Notice("triage is for a Bug: select one".into()));
                };
                self.modal = Some(match c {
                    't' => {
                        let mut options = vec![match &it.priority {
                            Some(p) => format!("keep {p}"),
                            None => "no severity".to_string(),
                        }];
                        options.extend(PRIORITIES.iter().map(|p| p.to_string()));
                        Modal::Pick {
                            what: Pick::Severity(it.number),
                            title: format!("Accept Bug #{} with severity", it.number),
                            options,
                            cursor: 0,
                        }
                    }
                    'R' => Modal::Text {
                        what: TextFor::RejectReason(it.number),
                        label: format!("Reject Bug #{}: why", it.number),
                        text: String::new(),
                    },
                    _ => Modal::Text {
                        what: TextFor::DuplicateOf(it.number),
                        label: format!("Bug #{} is a duplicate of issue", it.number),
                        text: String::new(),
                    },
                });
            }
            _ => {
                let moves = self.snap.as_ref().map(ops::auto_moves).unwrap_or_default();
                if moves.is_empty() {
                    return Some(Outcome::Notice(
                        "the board is up to date with the pull requests".into(),
                    ));
                }
                let mut lines = vec!["The pull requests already justify these moves:".to_string()];
                lines.extend(
                    moves
                        .iter()
                        .map(|m| format!("#{}: {} → {} ({})", m.number, m.from, m.to, m.why)),
                );
                self.modal = Some(Modal::Confirm {
                    lines,
                    op: Op::Advance(moves),
                });
            }
        }
        Some(Outcome::None)
    }

    fn confirm(&mut self, lines: Vec<String>, op: Op) {
        self.modal = Some(Modal::Confirm { lines, op });
    }

    fn modal_key(&mut self, key: &KeyEvent) -> Outcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(modal) = self.modal.take() else {
            return Outcome::None;
        };
        if key.code == KeyCode::Esc {
            return Outcome::None;
        }
        match modal {
            Modal::Confirm { lines, op } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    return Outcome::Run(op);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {}
                _ => self.modal = Some(Modal::Confirm { lines, op }),
            },
            Modal::Pick {
                what,
                title,
                options,
                mut cursor,
            } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    cursor = (cursor + 1).min(options.len().saturating_sub(1));
                    self.modal = Some(Modal::Pick {
                        what,
                        title,
                        options,
                        cursor,
                    });
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    cursor = cursor.saturating_sub(1);
                    self.modal = Some(Modal::Pick {
                        what,
                        title,
                        options,
                        cursor,
                    });
                }
                KeyCode::Enter => {
                    let choice = options.get(cursor).cloned().unwrap_or_default();
                    match what {
                        Pick::Insights => {
                            use crate::project::insights::{self, Scope};
                            if let Some(name) = choice.strip_prefix("show the last ") {
                                return match Scope::parse(name) {
                                    Some(s) => Outcome::OpenDoc(insights::path(
                                        &self.scratch,
                                        &self.hub(),
                                        s,
                                    )),
                                    None => Outcome::None,
                                };
                            }
                            let asked = choice
                                .strip_prefix("ask: ")
                                .and_then(|l| l.split_whitespace().next())
                                .and_then(Scope::parse);
                            return match asked {
                                Some(s) => Outcome::Run(Op::Process {
                                    number: 0,
                                    args: vec![
                                        "insights".into(),
                                        "--scope".into(),
                                        s.as_str().into(),
                                    ],
                                    what: format!("the {} reading", s.as_str()),
                                }),
                                None => Outcome::None,
                            };
                        }
                        Pick::Agent(number) => {
                            // the option is `name — what it is for`
                            let name = self
                                .agents
                                .get(cursor)
                                .map(|(n, _)| n.clone())
                                .unwrap_or(choice);
                            return Outcome::Agent(number, name);
                        }
                        Pick::MoveTo(number) => {
                            let mut lines = vec![
                                format!("Move #{number} to {choice}, with status Todo."),
                                "This writes the board's Etapa and Status fields.".into(),
                            ];
                            // an item whose code is in another repository
                            // is closed here: no pull request can
                            if choice == STAGE_DONE
                                && let (Some(cfg), Some(it)) =
                                    (&self.cfg, self.snap.as_ref().and_then(|s| s.item(number)))
                                && let Some(repos) = ops::closes_at_done(it, cfg)
                            {
                                lines.push(format!(
                                    "It also closes the issue as completed, with a comment: its code is in {}, and a pull request there closes no issue of the hub.",
                                    repos.join(", ")
                                ));
                            }
                            self.confirm(
                                lines,
                                Op::Move {
                                    number,
                                    stage: choice,
                                },
                            )
                        }
                        Pick::RepairTo(number) => {
                            self.modal = Some(Modal::Text {
                                what: TextFor::RepairReason {
                                    number,
                                    stage: choice.clone(),
                                },
                                label: format!("Repair #{number} to {choice}: why"),
                                text: String::new(),
                            });
                        }
                        Pick::Severity(number) => {
                            let severity = (cursor > 0).then(|| choice.clone());
                            let mut lines =
                                vec![format!("Accept Bug #{number} for the technical queue.")];
                            if let Some(s) = &severity {
                                lines.push(format!("Its severity label becomes {s}."));
                            }
                            lines.push(
                                "This adds `spec-wave:triaged`, comments on the issue and moves it to Ready.".into(),
                            );
                            self.confirm(
                                lines,
                                Op::Triage {
                                    action: "accept",
                                    number,
                                    severity,
                                    reason: None,
                                    of: None,
                                },
                            );
                        }
                    }
                }
                _ => {
                    self.modal = Some(Modal::Pick {
                        what,
                        title,
                        options,
                        cursor,
                    })
                }
            },
            Modal::Text {
                what,
                label,
                mut text,
            } => {
                match key.code {
                    KeyCode::Backspace => {
                        text.pop();
                        self.modal = Some(Modal::Text { what, label, text });
                    }
                    KeyCode::Char(c) if !ctrl => {
                        text.push(c);
                        self.modal = Some(Modal::Text { what, label, text });
                    }
                    KeyCode::Enter => {
                        let typed = text.trim().to_string();
                        if typed.is_empty() {
                            self.modal = Some(Modal::Text { what, label, text });
                            return Outcome::Notice("it cannot be empty".into());
                        }
                        match what {
                        TextFor::RepairReason { number, stage } => self.confirm(
                            vec![
                                format!("Repair #{number}: put it at {stage}, whatever the order says."),
                                format!("Reason, left as a comment on the issue: {typed}"),
                            ],
                            Op::Repair { number, stage, reason: typed },
                        ),
                        TextFor::RejectReason(number) => self.confirm(
                            vec![
                                format!("Reject Bug #{number} and close it as not planned."),
                                format!("Reason, left as a comment on the issue: {typed}"),
                                "This adds `spec-wave:wont-fix` and `spec-wave:triaged`.".into(),
                            ],
                            Op::Triage {
                                action: "reject",
                                number,
                                severity: None,
                                reason: Some(typed),
                                of: None,
                            },
                        ),
                        TextFor::DispatchTo(number) => {
                            let login = typed.trim_start_matches('@').to_string();
                            if login.is_empty()
                                || !login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                            {
                                self.modal = Some(Modal::Text {
                                    what: TextFor::DispatchTo(number),
                                    label,
                                    text,
                                });
                                return Outcome::Notice(format!("\"{login}\" is not a login"));
                            }
                            self.confirm(
                                vec![
                                    format!("Dispatch #{number} to @{login}?"),
                                    "This writes a comment on the issue that asks for it. Nothing runs on this machine.".into(),
                                    format!("It starts when @{login}'s `agent-mux project fleet run` next reads the hub's comments, and only if you may triage the repository."),
                                ],
                                Op::Process {
                                    number,
                                    args: vec![
                                        "dispatch".into(),
                                        number.to_string(),
                                        "--to".into(),
                                        login,
                                    ],
                                    what: "the request".into(),
                                },
                            )
                        }
                        TextFor::DuplicateOf(number) => {
                            match typed.trim_start_matches('#').parse::<u64>() {
                                Ok(original) if original != number => self.confirm(
                                    vec![
                                        format!("Close Bug #{number} as a duplicate of #{original}."),
                                        "This comments on both issues and adds `spec-wave:duplicate` and `spec-wave:triaged`.".into(),
                                    ],
                                    Op::Triage {
                                        action: "duplicate",
                                        number,
                                        severity: None,
                                        reason: None,
                                        of: Some(original),
                                    },
                                ),
                                _ => {
                                    self.modal = Some(Modal::Text { what: TextFor::DuplicateOf(number), label, text });
                                    return Outcome::Notice(
                                        "type the number of the original issue".into(),
                                    );
                                }
                            }
                        }
                    }
                    }
                    _ => self.modal = Some(Modal::Text { what, label, text }),
                }
            }
            Modal::New(mut form) => {
                match key.code {
                    KeyCode::Tab | KeyCode::Down => form.field = (form.field + 1) % 4,
                    KeyCode::BackTab | KeyCode::Up => form.field = (form.field + 3) % 4,
                    KeyCode::Left | KeyCode::Right if form.field == 0 => {
                        let n = ItemType::ALL.len();
                        form.item_type = if key.code == KeyCode::Right {
                            (form.item_type + 1) % n
                        } else {
                            (form.item_type + n - 1) % n
                        };
                    }
                    KeyCode::Left | KeyCode::Right if form.field == 3 => {
                        let n = PRIORITIES.len() + 1;
                        form.priority = if key.code == KeyCode::Right {
                            (form.priority + 1) % n
                        } else {
                            (form.priority + n - 1) % n
                        };
                    }
                    KeyCode::Backspace if form.field == 1 => {
                        form.title.pop();
                    }
                    KeyCode::Backspace if form.field == 2 => {
                        form.parent.pop();
                    }
                    KeyCode::Char(c) if !ctrl && form.field == 1 => form.title.push(c),
                    KeyCode::Char(c) if !ctrl && form.field == 2 && c.is_ascii_digit() => {
                        form.parent.push(c);
                    }
                    KeyCode::Enter => {
                        let t = ItemType::ALL[form.item_type.min(ItemType::ALL.len() - 1)];
                        let title = form.title.trim().to_string();
                        if title.is_empty() {
                            form.field = 1;
                            self.modal = Some(Modal::New(form));
                            return Outcome::Notice("a title is needed".into());
                        }
                        let parent = form.parent.trim().parse::<u64>().ok();
                        let priority = form
                            .priority
                            .checked_sub(1)
                            .and_then(|i| PRIORITIES.get(i))
                            .map(|p| p.to_string());
                        let stage = initial_stage(t, priority.as_deref());
                        let mut lines = vec![format!("Create {} «{title}»", t.as_str())];
                        if let Some(p) = parent {
                            lines.push(format!("as a sub-issue of #{p}"));
                        }
                        lines.push(format!("and put it on the board in {stage}."));
                        self.confirm(
                            lines,
                            Op::New(ops::NewItem {
                                item_type: Some(t),
                                title,
                                parent,
                                priority,
                                area: None,
                                body: String::new(),
                            }),
                        );
                        return Outcome::None;
                    }
                    _ => {}
                }
                self.modal = Some(Modal::New(form));
            }
            Modal::Decide(mut form) => {
                let rows = form.findings.len();
                match key.code {
                    KeyCode::Tab | KeyCode::Down => form.cursor = (form.cursor + 1) % (rows + 2),
                    KeyCode::BackTab | KeyCode::Up => {
                        form.cursor = (form.cursor + rows + 1) % (rows + 2)
                    }
                    KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if form.cursor < rows => {
                        let at = &mut form.choices[form.cursor];
                        *at = if key.code == KeyCode::Left {
                            (*at + 2) % 3
                        } else {
                            (*at + 1) % 3
                        };
                    }
                    KeyCode::Backspace if form.cursor == rows => {
                        form.guidance.pop();
                    }
                    KeyCode::Backspace if form.cursor == rows + 1 => {
                        form.note.pop();
                    }
                    KeyCode::Char(c) if !ctrl && form.cursor == rows => form.guidance.push(c),
                    KeyCode::Char(c) if !ctrl && form.cursor == rows + 1 => form.note.push(c),
                    KeyCode::Enter => {
                        let (ask, changes) = form.changes();
                        if ask.is_empty() {
                            self.modal = Some(Modal::Decide(form));
                            return Outcome::Notice(
                                "nothing was decided: [Esc] closes the form".into(),
                            );
                        }
                        let mut lines = vec![format!(
                            "Record these decisions on the critique of {} of #{}:",
                            form.kind.document(),
                            form.number
                        )];
                        lines.extend(changes);
                        lines.push("One comment is written on the issue; no label changes. The next critique reads it: a decided finding no longer blocks, and an accepted risk is then marked `spec-wave:risk-accepted`.".into());
                        self.confirm(
                            lines,
                            Op::Decide {
                                number: form.number,
                                ask,
                            },
                        );
                        return Outcome::None;
                    }
                    _ => {}
                }
                self.modal = Some(Modal::Decide(form));
            }
            Modal::Edit(mut form) => {
                match key.code {
                    // the description is edited as a file, not in this form
                    KeyCode::Char('o') if ctrl => return Outcome::EditBody(form.number),
                    KeyCode::Tab | KeyCode::Down => {
                        form.field = (form.field + 1) % EditForm::FIELDS.len()
                    }
                    KeyCode::BackTab | KeyCode::Up => {
                        let n = EditForm::FIELDS.len();
                        form.field = (form.field + n - 1) % n
                    }
                    KeyCode::Left | KeyCode::Right if (1..=4).contains(&form.field) => {
                        let right = key.code == KeyCode::Right;
                        let turn = |at: usize, n: usize| {
                            let n = n.max(1);
                            if right {
                                (at + 1) % n
                            } else {
                                (at + n - 1) % n
                            }
                        };
                        match form.field {
                            1 => form.item_type = turn(form.item_type, ItemType::ALL.len() + 1),
                            2 => form.priority = turn(form.priority, PRIORITIES.len() + 1),
                            3 => form.area = turn(form.area, AREAS.len() + 1),
                            _ => form.milestone = turn(form.milestone, form.milestones.len()),
                        }
                    }
                    KeyCode::Backspace => {
                        match form.field {
                            0 => form.title.pop(),
                            5 => form.new_milestone.pop(),
                            6 => form.assignees.pop(),
                            7 => form.labels.pop(),
                            _ => None,
                        };
                    }
                    KeyCode::Char(c) if !ctrl => match form.field {
                        0 => form.title.push(c),
                        5 => {
                            // a name typed here is a milestone to create
                            form.new_milestone.push(c);
                            form.milestone = form.milestones.len().saturating_sub(1);
                        }
                        6 => form.assignees.push(c),
                        7 => form.labels.push(c),
                        _ => {}
                    },
                    KeyCode::Enter => {
                        if form.title.trim().is_empty() {
                            form.field = 0;
                            self.modal = Some(Modal::Edit(form));
                            return Outcome::Notice("a title is needed".into());
                        }
                        if form.creates_milestone() && form.new_milestone.trim().is_empty() {
                            form.field = 5;
                            self.modal = Some(Modal::Edit(form));
                            return Outcome::Notice(
                                "type the new milestone's name, or choose another milestone".into(),
                            );
                        }
                        let (edit, changes) = form.changes();
                        if changes.is_empty() {
                            self.modal = Some(Modal::Edit(form));
                            return Outcome::Notice(
                                "nothing was changed: [Esc] closes the form".into(),
                            );
                        }
                        let mut lines = vec![format!("Change #{}:", form.number)];
                        lines.extend(changes);
                        self.confirm(
                            lines,
                            Op::Edit {
                                number: form.number,
                                edit,
                            },
                        );
                        return Outcome::None;
                    }
                    _ => {}
                }
                self.modal = Some(Modal::Edit(form));
            }
        }
        Outcome::None
    }
}

/// A work item that waits on the operator, as the inbox lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub hub: String,
    /// The folder the Project was read from.
    pub root: String,
    pub number: u64,
    pub title: String,
    /// `Feature`, `Bug`, `RFC`.
    pub kind: String,
    pub stage: String,
    /// What it waits on: a block's code, or the step a person gives.
    pub code: String,
    pub reason: String,
    pub unblock: String,
}

impl Need {
    /// The few words that say what the item wants.
    pub fn word(&self) -> &'static str {
        match self.code.as_str() {
            "pr-pending" => "document to merge",
            "critique-failed" => "critique failed",
            "needs-human" => "needs a person",
            "inconsistent-state" => "labels and files disagree",
            "validate" => "plan to validate",
            "decompose-apply" => "draft to apply",
            "triage" => "bug to triage",
            _ => "waits on you",
        }
    }
}

/// The needs of one snapshot.
pub fn needs_of(s: &Snapshot) -> Vec<Need> {
    needs_you(s)
        .into_iter()
        .map(|(it, d)| Need {
            hub: s.hub.clone(),
            root: s.root.clone().unwrap_or_default(),
            number: it.number,
            title: it.name().to_string(),
            kind: it.item_type.map_or("item", ItemType::as_str).to_string(),
            stage: stage::shown(it).stage,
            code: match &d.blocked {
                Some(b) if b.code != "manual" => b.code.to_string(),
                _ => d.action.as_str().to_string(),
            },
            reason: d.reason.clone(),
            unblock: d
                .blocked
                .as_ref()
                .map(|b| b.unblock.clone())
                .unwrap_or_default(),
        })
        .collect()
}

fn same_row(a: &Row, b: &Row) -> bool {
    match (a, b) {
        (Row::Heading { key: x, .. }, Row::Heading { key: y, .. }) => x == y,
        (Row::Item { number: x, .. }, Row::Item { number: y, .. }) => x == y,
        _ => a == b,
    }
}

pub fn issue_url(hub: &str, number: u64) -> String {
    format!("https://github.com/{hub}/issues/{number}")
}

/// A type that is worked on: it has a pull request at the end.
fn is_work(i: &Item) -> bool {
    matches!(
        i.item_type,
        Some(ItemType::Story | ItemType::Task | ItemType::Bug)
    )
}

/// Open items that wait on the operator, with what they wait on.
pub fn needs_you(s: &Snapshot) -> Vec<(&Item, Decision)> {
    s.items
        .iter()
        .filter(|i| {
            i.open
                && matches!(
                    i.item_type,
                    Some(ItemType::Feature | ItemType::Bug | ItemType::Rfc)
                )
        })
        .map(|i| (i, next::describe(i, s)))
        .filter(|(_, d)| d.needs_operator() && !matches!(d.action, next::Action::Implement))
        .collect()
}

/// Open Features, RFCs and Spikes still before Spec.
fn backlog_features(s: &Snapshot) -> Vec<&Item> {
    s.items
        .iter()
        .filter(|i| {
            i.open
                && matches!(
                    i.item_type,
                    Some(ItemType::Feature | ItemType::Rfc | ItemType::Spike)
                )
                && matches!(
                    stage::shown(i).stage.as_str(),
                    STAGE_BACKLOG | STAGE_PRIORITIZED
                )
        })
        .collect()
}

fn matches_filter(i: &Item, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    let f = filter.to_lowercase();
    let f = f.trim_start_matches('#');
    i.title.to_lowercase().contains(f) || i.number.to_string().contains(f)
}

fn by_priority(a: &&Item, b: &&Item) -> std::cmp::Ordering {
    let p = |i: &Item| i.priority.clone().unwrap_or_else(|| "P9".to_string());
    p(a).cmp(&p(b)).then(a.number.cmp(&b.number))
}

/// The rows of a screen. Pure over the snapshot.
pub fn rows_for(
    screen: Screen,
    s: &Snapshot,
    filter: &str,
    collapsed: &BTreeSet<String>,
    checks: Option<&[Check]>,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let group = |rows: &mut Vec<Row>, key: String, text: String, items: Vec<&Item>, depth: u8| {
        let items: Vec<&Item> = items
            .into_iter()
            .filter(|i| matches_filter(i, filter))
            .collect();
        if items.is_empty() && !filter.is_empty() {
            return;
        }
        let closed = collapsed.contains(&key);
        rows.push(Row::Heading {
            key,
            text,
            count: items.len(),
        });
        if !closed {
            rows.extend(items.iter().map(|i| Row::Item {
                number: i.number,
                depth,
            }));
        }
    };
    match screen {
        Screen::Home => {
            let needs: Vec<&Item> = needs_you(s).into_iter().map(|(i, _)| i).collect();
            group(&mut rows, "home:needs".into(), "needs you".into(), needs, 0);
            let can_run: Vec<&Item> = s
                .items
                .iter()
                .filter(|i| i.open && next::describe(i, s).runnable())
                .collect();
            group(
                &mut rows,
                "home:next".into(),
                "a step can run".into(),
                can_run,
                0,
            );
            for (key, text, st) in [
                ("home:dev", "in development", STAGE_DEVELOPMENT),
                ("home:review", "in code review", STAGE_CODE_REVIEW),
                ("home:qa", "in QA", STAGE_QA),
            ] {
                let mut items: Vec<&Item> = s
                    .items
                    .iter()
                    .filter(|i| {
                        i.open
                            && stage::shown(i).stage == st
                            && matches!(
                                i.item_type,
                                Some(ItemType::Feature | ItemType::Story | ItemType::Bug)
                            )
                    })
                    .collect();
                items.sort_by(by_priority);
                group(&mut rows, key.into(), text.into(), items, 0);
            }
        }
        Screen::Board => {
            let mut stages: Vec<String> = if s.board_stages.is_empty() {
                STAGE_ORDER.iter().map(|x| x.to_string()).collect()
            } else {
                s.board_stages.clone()
            };
            // a column made by hand, or a retired one, after the flow's own
            stages.sort_by_key(|st| stage::kind(st) != stage::Kind::Canonical);
            for st in stages {
                let mut items: Vec<&Item> = s
                    .items
                    .iter()
                    .filter(|i| i.item_type.is_some() && stage::shown(i).stage == st)
                    .filter(|i| i.open || st == STAGE_DONE)
                    .collect();
                if items.is_empty() && stage::kind(&st) != stage::Kind::Canonical {
                    continue;
                }
                items.sort_by(by_priority);
                let mark = match stage::kind(&st) {
                    stage::Kind::Canonical => "",
                    stage::Kind::Retired => "  (retired)",
                    stage::Kind::Unknown => "  (not in the flow)",
                };
                group(
                    &mut rows,
                    format!("stage:{st}"),
                    format!("{st}{mark}"),
                    items,
                    0,
                );
            }
        }
        Screen::Backlog => {
            // Initiative → Epic → Feature, for what is still before Spec
            let features = backlog_features(s);
            let mut shown: BTreeSet<u64> = features.iter().map(|i| i.number).collect();
            for f in &features {
                let mut cur = f.parent;
                for _ in 0..8 {
                    let Some(p) = cur.and_then(|n| s.item(n)) else {
                        break;
                    };
                    shown.insert(p.number);
                    cur = p.parent;
                }
            }
            // a grouping item with nothing under it yet is backlog too
            for i in &s.items {
                if i.open
                    && matches!(i.item_type, Some(ItemType::Initiative | ItemType::Epic))
                    && s.children_of(i.number).is_empty()
                {
                    shown.insert(i.number);
                }
            }
            fn walk(
                s: &Snapshot,
                n: u64,
                depth: u8,
                shown: &BTreeSet<u64>,
                filter: &str,
                out: &mut Vec<Row>,
            ) {
                let Some(it) = s.item(n) else { return };
                let kids: Vec<u64> = s
                    .children_of(n)
                    .iter()
                    .filter(|k| shown.contains(&k.number))
                    .map(|k| k.number)
                    .collect();
                let mut below = Vec::new();
                for k in kids {
                    walk(s, k, depth + 1, shown, filter, &mut below);
                }
                if matches_filter(it, filter) || !below.is_empty() {
                    out.push(Row::Item { number: n, depth });
                    out.extend(below);
                }
            }
            let roots: Vec<u64> = s
                .items
                .iter()
                .filter(|i| {
                    shown.contains(&i.number) && i.parent.is_none_or(|p| !shown.contains(&p))
                })
                .map(|i| i.number)
                .collect();
            for r in roots {
                walk(s, r, 0, &shown, filter, &mut rows);
            }
        }
        Screen::Ready => {
            // Stories in Ready under their Feature, in execution order
            let mut features: Vec<&Item> = s
                .items
                .iter()
                .filter(|i| {
                    i.open && matches!(i.item_type, Some(ItemType::Feature | ItemType::Rfc))
                })
                .collect();
            features.sort_by(|a, b| {
                a.milestone
                    .is_none()
                    .cmp(&b.milestone.is_none())
                    .then(a.milestone.cmp(&b.milestone))
                    .then(a.number.cmp(&b.number))
            });
            let mut placed: BTreeSet<u64> = BTreeSet::new();
            for f in features {
                let Ok(o) = order::feature_order(s, f.number) else {
                    continue;
                };
                let mut numbers: Vec<u64> = o.rows.iter().map(|r| r.number).collect();
                numbers.extend(o.cycle.iter().copied());
                let items: Vec<&Item> = numbers
                    .iter()
                    .filter_map(|n| s.item(*n))
                    .filter(|i| i.open && stage::shown(i).stage == STAGE_READY)
                    .collect();
                if items.is_empty() {
                    continue;
                }
                placed.extend(items.iter().map(|i| i.number));
                let text = format!(
                    "#{} {}{}",
                    f.number,
                    f.name(),
                    f.milestone
                        .as_deref()
                        .map(|m| format!("  [{m}]"))
                        .unwrap_or_default()
                );
                group(&mut rows, format!("feature:{}", f.number), text, items, 1);
            }
            let mut rest: Vec<&Item> = s
                .items
                .iter()
                .filter(|i| {
                    i.open
                        && is_work(i)
                        && stage::shown(i).stage == STAGE_READY
                        && !placed.contains(&i.number)
                        && i.item_type != Some(ItemType::Task)
                })
                .collect();
            rest.sort_by(by_priority);
            if !rest.is_empty() {
                group(
                    &mut rows,
                    "ready:other".into(),
                    "bugs, and stories with no open Feature".into(),
                    rest,
                    1,
                );
            }
        }
        Screen::Milestones => {
            let mut order: Vec<usize> = (0..s.milestones.len())
                .filter(|i| s.milestones[*i].open)
                .collect();
            order.sort_by(|a, b| {
                let (x, y) = (&s.milestones[*a], &s.milestones[*b]);
                x.due
                    .is_none()
                    .cmp(&y.due.is_none())
                    .then(x.due.cmp(&y.due))
            });
            rows.extend(order.into_iter().map(|i| Row::Milestone(Some(i))));
            if s.items
                .iter()
                .any(|i| i.open && i.item_type == Some(ItemType::Feature) && i.milestone.is_none())
            {
                rows.push(Row::Milestone(None));
            }
        }
        Screen::Spec => {
            for (key, text, items) in spec_groups(s) {
                group(&mut rows, key.into(), text.into(), items, 0);
            }
        }
        Screen::Review => {
            for (key, text, items) in review_groups(s) {
                group(&mut rows, key.into(), text.into(), items, 0);
            }
        }
        Screen::Decompose => {
            for (key, text, items) in decompose_groups(s) {
                group(&mut rows, key.into(), text.into(), items, 0);
            }
        }
        Screen::Development => {
            for (key, text, items) in development_groups(s) {
                group(&mut rows, key.into(), text.into(), items, 0);
            }
        }
        Screen::CodeReview => {
            for (key, text, items) in code_review_groups(s) {
                group(&mut rows, key.into(), text.into(), items, 0);
            }
        }
        Screen::Bugs => {
            // triage first, then the flow's order
            let stages: Vec<&str> = track(ItemType::Bug).unwrap_or_default();
            for st in stages {
                if st == STAGE_DONE {
                    continue;
                }
                let mut items: Vec<&Item> = s
                    .items
                    .iter()
                    .filter(|i| {
                        i.open && i.item_type == Some(ItemType::Bug) && stage::shown(i).stage == st
                    })
                    .collect();
                items.sort_by(by_priority);
                let text = if st == STAGE_TRIAGE {
                    "to triage".to_string()
                } else {
                    stage_plain(st).to_string()
                };
                if !items.is_empty() || st == STAGE_TRIAGE {
                    group(&mut rows, format!("bugs:{st}"), text, items, 0);
                }
            }
        }
        Screen::Uat => {
            for (key, text, st) in [
                ("uat:uat", "in acceptance (Homologação)", STAGE_UAT),
                ("uat:deploy", "waiting for deploy", STAGE_DEPLOY),
            ] {
                let mut items: Vec<&Item> = s
                    .items
                    .iter()
                    .filter(|i| i.open && i.item_type.is_some() && stage::shown(i).stage == st)
                    .collect();
                items.sort_by(|a, b| {
                    a.milestone
                        .is_none()
                        .cmp(&b.milestone.is_none())
                        .then(a.milestone.cmp(&b.milestone))
                        .then(a.number.cmp(&b.number))
                });
                group(&mut rows, key.into(), text.into(), items, 0);
            }
        }
        Screen::Health => {
            if let Some(c) = checks {
                rows.extend((0..c.len()).map(Row::Check));
            }
        }
        // no rows: the pane is the screen
        Screen::Observability => {}
    }
    rows
}

type Groups<'a> = Vec<(&'static str, &'static str, Vec<&'a Item>)>;

fn open_features(s: &Snapshot) -> Vec<&Item> {
    let mut out: Vec<&Item> = s
        .items
        .iter()
        .filter(|i| i.open && i.item_type == Some(ItemType::Feature))
        .collect();
    out.sort_by(by_priority);
    out
}

/// Specification: Features prioritized or in Spec, by where their
/// spec.md is.
pub fn spec_groups(s: &Snapshot) -> Groups<'_> {
    use crate::project::DocState::*;
    let at = |i: &Item| {
        matches!(
            stage::shown(i).stage.as_str(),
            STAGE_PRIORITIZED | STAGE_SPEC
        ) && i.doc_state("plan") == Missing
    };
    let of = |want: fn(crate::project::DocState) -> bool| -> Vec<&Item> {
        open_features(s)
            .into_iter()
            .filter(|i| at(i) && want(i.doc_state("spec")))
            .collect()
    };
    vec![
        (
            "spec:write",
            "spec to write",
            of(|d| matches!(d, Missing | Unknown)),
        ),
        (
            "spec:review",
            "spec in review (merge its pull request)",
            of(|d| matches!(d, Pr | Branch)),
        ),
        (
            "spec:merged",
            "spec merged: the plan is next",
            of(|d| d == Base),
        ),
    ]
}

/// Technical review: Features whose plan is being written, audited or
/// waits for its validation.
pub fn review_groups(s: &Snapshot) -> Groups<'_> {
    use crate::project::DocState::*;
    let mut failed = Vec::new();
    let mut in_review = Vec::new();
    let mut validate = Vec::new();
    for i in open_features(s) {
        if i.has_label(LABEL_PLAN_APPROVED) || i.has_label(LABEL_DECOMPOSED) {
            continue;
        }
        let plan = i.doc_state("plan");
        let in_plan = stage::shown(i).stage == STAGE_PLAN;
        if i.has_label(LABEL_CRITIQUE_FAILED) || i.has_label(LABEL_NEEDS_HUMAN) {
            failed.push(i);
        } else if matches!(plan, Pr | Branch) {
            in_review.push(i);
        } else if plan == Base {
            validate.push(i);
        } else if in_plan {
            // in the Plan column with no plan yet
            in_review.push(i);
        }
    }
    vec![
        (
            "review:failed",
            "the critique failed: correct the plan",
            failed,
        ),
        ("review:plan", "plan being written or in review", in_review),
        (
            "review:validate",
            "plan merged: validate to approve",
            validate,
        ),
    ]
}

/// Development: the Stories and Bugs whose code is to be written, by what
/// a build of each would meet. An item with an open pull request is the
/// Code review screen's.
pub fn development_groups(s: &Snapshot) -> Groups<'_> {
    let mut items: Vec<&Item> = s
        .items
        .iter()
        .filter(|i| i.open && matches!(i.item_type, Some(ItemType::Story | ItemType::Bug)))
        .collect();
    items.sort_by(by_priority);
    let (mut going, mut ready, mut waiting) = (Vec::new(), Vec::new(), Vec::new());
    for i in items {
        let Some(d) = build::decision(i, s, false) else {
            continue;
        };
        let code = d.blocked.as_ref().map(|b| b.code);
        if d.action != next::Action::Implement || code == Some("pr-pending") {
            continue;
        }
        if code == Some("dependency-pending") {
            waiting.push(i);
        } else if stage::shown(i).stage == STAGE_DEVELOPMENT {
            going.push(i);
        } else if d.runnable() {
            ready.push(i);
        }
    }
    vec![
        (
            "development:going",
            "in development (r builds again from the default branch)",
            going,
        ),
        ("development:ready", "ready to build", ready),
        (
            "development:waiting",
            "waiting on a dependency that is not merged",
            waiting,
        ),
    ]
}

/// Code review: every item with an open pull request for its code, by
/// what the pull request waits on, and the items the board says are in
/// review with none.
pub fn code_review_groups(s: &Snapshot) -> Groups<'_> {
    let mut items: Vec<&Item> = s
        .items
        .iter()
        .filter(|i| {
            i.open
                && i.item_type.is_some()
                && (i.pulls.iter().any(|p| p.open()) || stage::shown(i).stage == STAGE_CODE_REVIEW)
        })
        .collect();
    items.sort_by(by_priority);
    let (mut changes, mut approved, mut waiting, mut draft, mut none) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for i in items {
        let open: Vec<&crate::project::Pull> = i.pulls.iter().filter(|p| p.open()).collect();
        if open.is_empty() {
            // a Feature follows its Stories: it has no pull request of its own
            if !matches!(i.item_type, Some(ItemType::Feature | ItemType::Rfc)) {
                none.push(i);
            }
        } else if open.iter().any(|p| p.review == "CHANGES_REQUESTED") {
            changes.push(i);
        } else if open.iter().all(|p| p.draft) {
            draft.push(i);
        } else if open.iter().all(|p| p.review == "APPROVED") {
            approved.push(i);
        } else {
            waiting.push(i);
        }
    }
    vec![
        ("review:changes", "changes requested", changes),
        ("review:approved", "approved: merge it", approved),
        ("review:waiting", "waiting for a person's review", waiting),
        (
            "review:draft",
            "draft pull requests (review, then mark ready)",
            draft,
        ),
        (
            "review:none",
            "in review on the board, with no open pull request",
            none,
        ),
    ]
}

/// Decomposition: approved Features and RFCs on their way to Stories and
/// Tasks, by where their draft is.
pub fn decompose_groups(s: &Snapshot) -> Groups<'_> {
    use crate::project::DocState::*;
    let mut items: Vec<&Item> = s
        .items
        .iter()
        .filter(|i| {
            i.open
                && !i.has_label(LABEL_DECOMPOSED)
                && match i.item_type {
                    Some(ItemType::Feature) => i.has_label(LABEL_PLAN_APPROVED),
                    Some(ItemType::Rfc) => true,
                    _ => false,
                }
        })
        .collect();
    items.sort_by(by_priority);
    let (mut draft, mut review, mut failed, mut audit, mut apply) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for i in items {
        let doc = i.doc_state("decomposition");
        if i.has_label(LABEL_CRITIQUE_FAILED) || i.has_label(LABEL_NEEDS_HUMAN) {
            failed.push(i);
        } else if matches!(doc, Pr | Branch) {
            review.push(i);
        } else if doc == Base && i.has_label(LABEL_DECOMPOSE_READY) {
            apply.push(i);
        } else if doc == Base {
            audit.push(i);
        } else {
            draft.push(i);
        }
    }
    vec![
        (
            "decompose:apply",
            "draft reviewed: apply to create the issues",
            apply,
        ),
        (
            "decompose:review",
            "draft in review (merge its pull request)",
            review,
        ),
        (
            "decompose:failed",
            "the critique failed: correct the draft",
            failed,
        ),
        ("decompose:audit", "draft merged: audit it", audit),
        ("decompose:draft", "to draft", draft),
    ]
}

/// A milestone's Features as the QA trail's gate needs them.
pub fn trail_features(s: &Snapshot, title: &str) -> Vec<crate::project::trail::TrailFeature> {
    use crate::project::trail;
    let mut out: Vec<trail::TrailFeature> = s
        .items
        .iter()
        .filter(|i| i.item_type == Some(ItemType::Feature) && i.milestone.as_deref() == Some(title))
        .map(|i| trail::TrailFeature {
            number: i.number,
            title: i.title.clone(),
            labels: i.labels.clone(),
            scope: trail::classify_scope(i.stage.as_deref()),
        })
        .collect();
    out.sort_by_key(|f| f.number);
    out
}

/// The QA trail tab: where each Feature of the milestone stands for a
/// cycle, what `Q` would start, and the last cycle's report.
pub fn trail_lines(
    s: &Snapshot,
    m: &crate::project::Milestone,
    cycles: &std::collections::BTreeMap<u32, crate::project::trail::Report>,
) -> Vec<String> {
    use crate::project::{DocState, trail};
    let features = trail_features(s, &m.title);
    let mut out = vec![format!("QA trail of \"{}\"", m.title)];
    if features.is_empty() {
        out.push("  no Feature".to_string());
    }
    for f in &features {
        let has_docs = s.item(f.number).is_some_and(|i| {
            i.doc_state("spec") == DocState::Base && i.doc_state("plan") == DocState::Base
        });
        out.push(format!(
            "  #{:<5} {:<10} {}  {}",
            f.number,
            match f.scope {
                trail::Scope::Outside => "before QA",
                trail::Scope::InCycle => "in QA",
                trail::Scope::Approved => "past QA",
            },
            trail::classify_for_plan(&f.labels, has_docs).label(),
            crate::project::contract::strip_tag(&f.title)
        ));
    }
    let in_qa = features
        .iter()
        .filter(|f| f.scope == trail::Scope::InCycle)
        .count();
    let waiting = trail::run_gate(&features);
    out.push(String::new());
    out.push(if in_qa == 0 {
        "No Feature is in QA: a cycle has nothing to test.".to_string()
    } else if waiting.is_empty() {
        format!("{in_qa} Feature(s) in QA, every plan released: [Q] runs a cycle.")
    } else {
        format!(
            "A cycle waits on the QA plan of {}: [Q] writes and audits the plans.",
            waiting
                .iter()
                .map(|n| format!("#{n}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    });
    out.push(String::new());
    match cycles.values().next_back() {
        None => out.push("No cycle has run.".to_string()),
        Some(last) => {
            out.push(format!(
                "Cycles: {}",
                cycles
                    .values()
                    .map(|r| format!("{} ({})", r.cycle, r.verdict))
                    .collect::<Vec<_>>()
                    .join(" · ")
            ));
            out.push(String::new());
            out.extend(trail::render_md(last).lines().map(str::to_string));
        }
    }
    out
}

/// The open Features of a milestone (`None`: of no milestone).
pub fn milestone_features<'a>(s: &'a Snapshot, title: Option<&str>) -> Vec<&'a Item> {
    let mut out: Vec<&Item> = s
        .items
        .iter()
        .filter(|i| i.item_type == Some(ItemType::Feature) && i.milestone.as_deref() == title)
        .filter(|i| i.open || title.is_some())
        .collect();
    out.sort_by_key(|i| i.number);
    out
}

impl App {
    /// The folder a Project is opened on: the selected session's, else
    /// where agent-mux was started.
    fn project_dir(&self) -> Option<PathBuf> {
        self.sessions
            .get(self.selected)
            .map(|s| s.dir.clone())
            .or_else(|| std::env::current_dir().ok())
    }

    fn project_tools(&self) -> Tools {
        match &self.project_gh {
            Some(gh) => Tools { gh: gh.clone() },
            None => Tools::default(),
        }
    }

    pub fn open_project(&mut self) {
        let dir = self
            .project_dir_override
            .clone()
            .or_else(|| self.project_dir())
            .unwrap_or_else(|| PathBuf::from("."));
        self.open_project_in(&dir);
    }

    pub fn open_project_in(&mut self, dir: &Path) {
        let mut view = ProjectView::new(dir.to_path_buf());
        // a stand-in `gh` is a test: the operator's settings are not its
        view.actions_engine = self.project_gh.is_none()
            && crate::config::load()
                .ok()
                .and_then(|c| c.project)
                .and_then(|p| p.engine)
                .and_then(|raw| crate::project::actions::Engine::parse(&raw).ok())
                .is_some_and(|e| e == crate::project::actions::Engine::Actions);
        let mut stale = true;
        if let (Some(cfg), Some(db)) = (&view.cfg, self.trace_db_path.as_deref())
            && let Ok(conn) = crate::tracing::store::open_ro(db)
            && let Ok(Some(snap)) = store::load(&conn, &cfg.hub_repo().slug())
        {
            let age = (crate::project::now_ns() - snap.synced_ns) / 1_000_000_000;
            stale = age < 0 || age >= cli::ttl_secs(cfg);
            view.snap = Some(snap);
        }
        // personas only: an agent with a task of its own runs that task
        view.agents = crate::agents::Catalog::load(&self.library_root(), Some(dir))
            .entries
            .iter()
            .filter_map(|e| e.spec.as_ref())
            .filter(|s| s.task.is_none())
            .map(|s| (s.name.clone(), s.description.clone()))
            .collect();
        view.rebuild();
        self.mode = Mode::Project(Box::new(view));
        if stale {
            self.project_sync();
        }
    }

    /// Starts `agent-mux project <args>` as its own process and answers
    /// the file its output goes to.
    fn start_project_process(&self, name: &str, args: &[String]) -> Result<PathBuf, String> {
        let exe = match &self.project_exe {
            Some(p) => p.clone(),
            None => std::env::current_exe().map_err(|e| e.to_string())?,
        };
        crate::factory::intake::spawn_cli_as(
            &exe,
            "project",
            &self.workflows_runtime_dir(),
            self.trace_db_path.as_deref(),
            name,
            args,
        )
    }

    /// The Project of `need`, on its item's screen.
    pub fn open_project_on(&mut self, need: &Need) {
        if need.root.is_empty() {
            self.notice = Some(Notice::info(
                "this Project was read before agent-mux kept its folder: open it from a session there",
            ));
            return;
        }
        self.open_project_in(Path::new(&need.root));
        if let Mode::Project(view) = &mut self.mode
            && view
                .snap
                .as_ref()
                .is_some_and(|s| s.item(need.number).is_some())
        {
            view.open_item_screen(need.number);
        }
    }

    /// Items of every Project read on this machine that wait on the
    /// operator, from the cache. Nothing is read from GitHub for this.
    pub fn project_inbox_items(&self) -> Vec<super::inbox::InboxItem> {
        let Some(conn) = self
            .trace_db_path
            .as_deref()
            .filter(|p| p.is_file())
            .and_then(|p| crate::tracing::store::open_ro(p).ok())
        else {
            return Vec::new();
        };
        let mut out: Vec<super::inbox::InboxItem> = store::hubs(&conn)
            .into_iter()
            .filter_map(|hub| store::load(&conn, &hub).ok().flatten())
            .flat_map(|s| needs_of(&s))
            .map(super::inbox::InboxItem::Project)
            .collect();
        out.retain(|i| !self.inbox_dismissed.contains(&i.key()));
        out
    }

    /// Reads the Project from GitHub on a thread of its own; the tick
    /// takes the result.
    pub fn project_sync(&mut self) {
        let tools = self.project_tools();
        let db = self.trace_db_path.clone();
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        let Some(cfg) = view.cfg.clone() else { return };
        if view.sync_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let (htx, hrx) = channel();
        view.sync_rx = Some(rx);
        view.health_rx = Some(hrx);
        view.syncing_since = Some(Instant::now());
        std::thread::spawn(move || {
            let read = snapshot::load(&tools, &cfg);
            if let (Ok(snap), Some(db)) = (&read, &db)
                && let Ok(conn) = cli::open_store(db)
            {
                let _ = store::save(&conn, snap);
            }
            let _ = tx.send(read.clone());
            let probe = doctor::probe(&tools, &cfg);
            let _ = htx.send(doctor::checks(&cfg, &read, &probe));
        });
    }

    /// Reads the open item's workflow runs on a thread of its own (spec
    /// §44.6): one `gh run list`, only with the Actions engine, again
    /// every [`ACTION_RUNS_EVERY`] while the item stays open.
    fn project_load_actions(&mut self) {
        let tools = self.project_tools();
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        if let Some((number, rx)) = &view.action_rx
            && let Ok(runs) = rx.try_recv()
        {
            view.action_runs = Some(ActionRuns {
                number: *number,
                runs,
            });
            view.action_runs_at = Some(Instant::now());
            view.action_rx = None;
        }
        let Some((number, title)) = view.actions_due() else {
            return;
        };
        let Some(cfg) = view.cfg.clone() else {
            return;
        };
        let (tx, rx) = channel();
        view.action_rx = Some((number, rx));
        std::thread::spawn(move || {
            let _ = tx.send(
                crate::project::actions::runs(&tools, &cfg)
                    .map(|all| crate::project::actions::runs_of(&all, &title)),
            );
        });
    }

    /// Reads the selected milestone's tab (QA trail, Preflight, Audit) on a
    /// thread of its own, once: the tick takes the lines. Only reads.
    fn project_load_milestone(&mut self) {
        let tools = self.project_tools();
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        let Some((milestone, tab)) = view.milestone_due() else {
            return;
        };
        let (Some(cfg), Some(snap)) = (view.cfg.clone(), view.snap.clone()) else {
            return;
        };
        let scratch = view.scratch.clone();
        let (tx, rx) = channel();
        view.milestone_pending.push((milestone.number, tab));
        view.milestone_rx.push(rx);
        std::thread::spawn(move || {
            let lines = match tab {
                TAB_TRAIL => {
                    use crate::project::trail;
                    // with no checkout of the hub, the cycles kept here
                    let cycles = match crate::project::run::hub_root(&cfg) {
                        Ok(root) => trail::cycles(&scratch, &snap.hub, &root, &milestone.title),
                        Err(_) => trail::kept(&scratch, &snap.hub, &milestone.title),
                    };
                    Ok(trail_lines(&snap, &milestone, &cycles))
                }
                TAB_PREFLIGHT => {
                    let read = cli::preflight_read(
                        &tools,
                        &cfg,
                        &snap,
                        &milestone,
                        crate::harness::Harness::Claude,
                    );
                    Ok(cli::preflight_lines(&snap, &milestone, &read))
                }
                _ => cli::audit_read(&tools, &cfg, &snap, &milestone).map(|a| {
                    let mut out = vec![cli::audit_head(&snap, &milestone, a.features.len())];
                    out.extend(cli::audit_lines(&a.result, &a.verdict));
                    out.push(String::new());
                    out.push(cli::audit_tail(&a.verdict));
                    // the last set critique that ran here, with its findings
                    match crate::project::audit::kept_critique(
                        &scratch,
                        &snap.hub,
                        milestone.number,
                    ) {
                        Some(kept) => out.extend(crate::project::audit::kept_critique_lines(&kept)),
                        None => {
                            out.push(String::new());
                            out.push("No set critique has run here: [C] runs one.".into());
                        }
                    }
                    out
                }),
            };
            let _ = tx.send(MilestoneRead {
                milestone: milestone.number,
                tab,
                lines,
            });
        });
    }

    fn project_load_thread(&mut self, number: u64) {
        let tools = self.project_tools();
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        if view.thread.as_ref().is_some_and(|t| t.number == number) {
            return;
        }
        let Some(cfg) = view.cfg.clone() else { return };
        let (tx, rx) = channel();
        view.thread = None;
        view.thread_rx = Some(rx);
        std::thread::spawn(move || {
            let lines = crate::project::github::issue_thread(&tools, &cfg, number);
            let _ = tx.send(Thread { number, lines });
        });
    }

    /// Starts an interactive session on a work item: on Claude Code when a
    /// profile runs it, else the first traced harness that has one, in the
    /// hub's folder, with the `/project` skill installed and the item as
    /// its opening message. The session is tagged with the item, so it is
    /// part of the item's trace.
    pub fn project_chat(&mut self, number: u64) -> Result<(), String> {
        self.project_session(number, None)
    }

    /// `project_chat` as one of the operator's agents (`a` on an item):
    /// the agent's own instructions, tools and model, with the item as the
    /// first message in place of the `/project` skill.
    pub fn project_agent(&mut self, number: u64, agent: &str) -> Result<(), String> {
        self.project_session(number, Some(agent))
    }

    fn project_session(&mut self, number: u64, agent: Option<&str>) -> Result<(), String> {
        use crate::harness::Harness;
        let Mode::Project(view) = &self.mode else {
            return Err("no Project is open".into());
        };
        let snap = view.snap.as_ref().ok_or("the Project is not read yet")?;
        let item = snap
            .item(number)
            .ok_or_else(|| format!("#{number} is not in the Project"))?;
        let dir = view
            .hub_root()
            .or_else(|| view.cfg.as_ref().map(|c| c.root().to_path_buf()))
            .ok_or("no .spec-wave.json here")?;
        let harness = cli::HARNESSES
            .into_iter()
            .find(|h| {
                self.profiles
                    .iter()
                    .any(|p| Harness::detect(&p.command) == Some(*h))
            })
            .ok_or("no profile runs a harness agent-mux traces")?;
        let mut profile = self
            .profiles
            .iter()
            .find(|p| Harness::detect(&p.command) == Some(harness))
            .cloned()
            .ok_or("no profile runs it")?;
        let message = match agent {
            Some(name) => agent_opening(name, item, snap),
            None => chat_opening(
                &crate::skill::render::invocation(PROJECT_SKILL, harness),
                item,
                snap,
            ),
        };
        let tag = crate::project::ProjectLaunch {
            hub: snap.hub.clone(),
            item: number,
            item_type: item.item_type.map(|t| t.as_str().to_string()),
            feature: snap
                .ancestor(number, ItemType::Feature)
                .map(|f| f.number)
                .filter(|f| *f != number),
            milestone: item.milestone.clone(),
            step: match agent {
                Some(name) => format!("agent:{name}"),
                None => "chat".into(),
            },
            attempt: 1,
            role: if agent.is_some() { "agent" } else { "chat" }.into(),
            executor: "operator".into(),
            ..Default::default()
        };
        let mut env = Vec::new();
        let message = match agent {
            Some(name) => {
                // the agent's own command-line changes, as the New session
                // dialog applies them
                let (plan, _) = self.session_agent(name, Some(harness), &dir)?;
                profile.args.retain(|a| !plan.remove.contains(a));
                profile.args.extend(plan.args.iter().cloned());
                if let Some(e) = plan.effort.as_deref()
                    && let Some(mut a) = crate::workflows::harness::effort_args(harness, e)
                {
                    profile.args.append(&mut a);
                }
                env = plan.env.clone();
                plan.with_preamble(&message)
            }
            None => {
                let def = self
                    .find_skill(PROJECT_SKILL)
                    .ok_or("the project skill is not available")?;
                crate::skill::install::install(def, harness, &self.skill_home(), false).map_err(
                    |e| format!("installing the project skill for {}: {e}", harness.as_str()),
                )?;
                message
            }
        };
        let agent_name = agent.map(str::to_string);
        let opening = harness.opening_args(message);
        profile.args.extend(opening.iter().cloned());
        self.launch_project = Some(tag);
        let started = self.finish_dialog_launch(super::DialogLaunch {
            profile,
            dir,
            opening_args: opening,
            continued_from: Some(format!("work item #{number}")),
            agent: agent_name,
            link: None,
            attach: None,
            env,
            launch_env: Default::default(),
        });
        self.launch_project = None;
        started
    }

    /// Reads the item's sessions from the trace store: a local read, made
    /// on the spot each time the Trace tab opens.
    fn project_load_trace(&mut self, number: u64) {
        use crate::tracing::project_report;
        let db = self.trace_db_path.clone();
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        let hub = view.hub();
        let report = match db.as_deref().filter(|p| p.is_file()) {
            None => Err("there is no trace store yet".to_string()),
            Some(p) => crate::tracing::store::open_ro(p)
                .map_err(|e| e.to_string())
                .and_then(|conn| {
                    project_report::report(&conn, &hub, number, view.snap.as_ref())
                        .map_err(|e| e.to_string())
                }),
        };
        let runs = report
            .as_ref()
            .map(project_report::runs)
            .unwrap_or_default();
        if let Some(screen) = view.item.as_mut() {
            screen.cursor = screen.cursor.min(runs.len().saturating_sub(1));
        }
        view.trace = Some(ItemTrace {
            number,
            report,
            runs,
            read_ns: crate::project::now_ns(),
        });
    }

    /// The Project screen a run was opened from, back as it was.
    pub(crate) fn return_to_project(&mut self) {
        if let Some(view) = self.project_return.take() {
            let number = view
                .item
                .as_ref()
                .filter(|i| i.tab == TAB_TRACE)
                .map(|i| i.number);
            self.mode = Mode::Project(view);
            if let Some(n) = number {
                self.project_load_trace(n);
            }
        }
    }

    /// On the tick: results of reads that finished.
    pub fn project_tick(&mut self) {
        self.project_load_milestone();
        self.project_load_actions();
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        let mut notice = None;
        let mut read = Vec::new();
        view.milestone_rx.retain(|rx| match rx.try_recv() {
            Ok(r) => {
                read.push(r);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        for r in read {
            view.milestone_pending
                .retain(|p| *p != (r.milestone, r.tab));
            view.milestone_reads
                .retain(|x| !(x.milestone == r.milestone && x.tab == r.tab));
            view.milestone_reads.push(r);
        }
        if let Some(rx) = &view.sync_rx
            && let Ok(result) = rx.try_recv()
        {
            view.sync_rx = None;
            view.syncing_since = None;
            match result {
                Ok(snap) => {
                    view.snap = Some(snap);
                    view.sync_error = None;
                    // what was read of a milestone was read of the old one
                    view.milestone_reads.clear();
                }
                Err(e) => {
                    notice = Some(Notice::error(format!("project: {e}")));
                    view.sync_error = Some(e);
                }
            }
            view.rebuild();
        }
        if let Some(rx) = &view.health_rx
            && let Ok(checks) = rx.try_recv()
        {
            view.health_rx = None;
            view.checks = Some(checks);
            view.rebuild();
        }
        view.reload_proposals(false);
        // what the steps cost: a local read, at most every ten seconds
        if view
            .activity_at
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(10))
        {
            use crate::tracing::project_report as pr;
            view.activity_at = Some(Instant::now());
            let hub = view.hub();
            let all = self
                .trace_db_path
                .as_deref()
                .filter(|p| p.is_file())
                .and_then(|p| crate::tracing::store::open_ro(p).ok())
                .and_then(|conn| {
                    let all = pr::hub_launches(&conn, &hub, 0).ok()?;
                    let extra = pr::extra(&conn, &hub, &all);
                    Some((all, extra))
                });
            if let Some((all, extra)) = all {
                let now = crate::project::now_ns();
                let month = now - 30 * 86_400 * 1_000_000_000;
                let recent: Vec<pr::StepLaunch> = all
                    .iter()
                    .filter(|l| l.started_ns >= month)
                    .cloned()
                    .collect();
                view.totals = pr::item_totals(&all, view.snap.as_ref(), now);
                view.activity = [
                    pr::observability_lines(
                        &recent,
                        view.snap.as_ref(),
                        &extra,
                        "the last 30 days",
                        now,
                    ),
                    pr::observability_lines(&all, view.snap.as_ref(), &extra, "ever", now),
                ];
            }
        }
        // the fleet's cards follow the store, at the proposals' pace
        if view
            .dispatches_at
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2))
        {
            view.dispatches_at = Some(Instant::now());
            let fresh = self
                .trace_db_path
                .as_deref()
                .filter(|p| p.is_file())
                .and_then(|p| crate::tracing::store::open_ro(p).ok())
                .and_then(|conn| crate::project::fleet::list(&conn, &view.hub()).ok())
                .unwrap_or_default();
            if fresh != view.dispatches {
                view.dispatches = fresh;
                view.rebuild();
            }
        }
        if let Some(rx) = &view.thread_rx
            && let Ok(thread) = rx.try_recv()
        {
            view.thread_rx = None;
            view.thread = Some(thread);
        }
        if let Some(rx) = &view.decide_rx
            && let Ok(read) = rx.try_recv()
        {
            view.decide_rx = None;
            match read {
                Ok(plan) if plan.findings.is_empty() => {
                    notice = Some(Notice::info(format!(
                        "the last critique of {} of #{} found nothing: there is nothing to decide",
                        plan.kind.document(),
                        plan.number
                    )));
                }
                // a dialog that opened meanwhile is not replaced
                Ok(plan) if view.modal.is_none() => {
                    view.modal = Some(Modal::Decide(DecideForm::of(&plan)));
                }
                Ok(_) => {}
                Err(e) => notice = Some(Notice::info(format!("project: {e}"))),
            }
        }
        let mut open_body = None;
        if let Some(rx) = &view.body_rx
            && let Ok(read) = rx.try_recv()
        {
            view.body_rx = None;
            match read.body {
                Ok(body) => {
                    let dir = view.scratch.join("project-edit");
                    let path = dir.join(format!("issue-{}-description.md", read.number));
                    match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &body)) {
                        Ok(()) => {
                            view.body_edit = Some(BodyEdit {
                                number: read.number,
                                path: path.clone(),
                                base: body,
                            });
                            open_body = Some(path);
                        }
                        Err(e) => {
                            notice = Some(Notice::error(format!("{}: {e}", path.display())));
                        }
                    }
                }
                Err(e) => notice = Some(Notice::error(format!("project: {e}"))),
            }
        }
        if let Some(rx) = &view.op_rx
            && let Ok(done) = rx.try_recv()
        {
            view.op_rx = None;
            view.busy = None;
            if let Some(snap) = done.snap {
                view.snap = Some(snap);
            }
            notice = Some(match done.result {
                Ok(report) => {
                    let text = report.lines.join(" · ");
                    if report.lines.iter().any(|l| l.starts_with('!')) {
                        Notice::warn(text)
                    } else {
                        Notice::info(text)
                    }
                }
                Err(e) => Notice::error(format!("project: {e}")),
            });
            view.rebuild();
        }
        if notice.is_some() {
            self.notice = notice;
        }
        if let Some(path) = open_body {
            self.editor_request = Some(super::EditorRequest {
                path,
                asset_id: BODY_EDITOR.to_string(),
                command: crate::assets::editor_command(self.editor.as_deref()),
            });
        }
    }

    /// `Ctrl+O` on the edit form: reads the issue's description from
    /// GitHub on a thread; the tick writes it to a file and opens the
    /// operator's editor on it.
    pub fn project_edit_body(&mut self, number: u64) {
        let tools = self.project_tools();
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        let Some(cfg) = view.cfg.clone() else { return };
        if view.body_rx.is_some() {
            self.notice = Some(Notice::info("a description is being read"));
            return;
        }
        let (tx, rx) = channel();
        view.body_rx = Some(rx);
        self.notice = Some(Notice::info(format!(
            "reading the description of #{number} for your editor"
        )));
        std::thread::spawn(move || {
            let body = crate::project::github::issue_detail(&tools, &cfg, number).map(|d| d.body);
            let _ = tx.send(BodyRead { number, body });
        });
    }

    /// Reads the findings of the issue's last critique on a thread of its
    /// own; the tick opens the decisions' form on them. Only reads.
    pub fn project_load_decide(&mut self, number: u64) {
        let tools = self.project_tools();
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        let Some(cfg) = view.cfg.clone() else { return };
        if view.decide_rx.is_some() {
            self.notice = Some(Notice::info("the findings are being read"));
            return;
        }
        let (tx, rx) = channel();
        view.decide_rx = Some(rx);
        self.notice = Some(Notice::info(format!(
            "reading the last critique of #{number}"
        )));
        std::thread::spawn(move || {
            let ops = ops::Ops {
                tools: &tools,
                cfg: &cfg,
                seen_board: None,
            };
            let _ = tx.send(ops.decide_plan(number, &Default::default()));
        });
    }

    /// The editor closed on a description: a text that changed asks for
    /// the operator's yes, and nothing is written before it.
    pub fn project_body_edited(&mut self, path: &Path) {
        let Mode::Project(view) = &mut self.mode else {
            let _ = std::fs::remove_file(path);
            return;
        };
        let Some(open) = view.body_edit.take().filter(|b| b.path == path) else {
            return;
        };
        let text = std::fs::read_to_string(path);
        let _ = std::fs::remove_file(path);
        let n = open.number;
        let text = match text {
            Ok(t) => t,
            Err(e) => {
                self.notice = Some(Notice::error(format!("{}: {e}", path.display())));
                return;
            }
        };
        if text.trim() == open.base.trim() {
            self.notice = Some(Notice::info(format!(
                "the description of #{n} was not changed"
            )));
            return;
        }
        if text.trim().is_empty() {
            self.notice = Some(Notice::warn(format!(
                "the description of #{n} was left empty: nothing is written (an issue is emptied on GitHub)"
            )));
            return;
        }
        let mut lines = vec![format!(
            "Replace the description of #{n} ({} → {} characters)?",
            open.base.trim().chars().count(),
            text.trim().chars().count()
        )];
        lines.extend(
            crate::project::edit::body_warnings(&open.base, &text)
                .into_iter()
                .map(|w| format!("! {w}")),
        );
        view.modal = Some(Modal::Confirm {
            lines,
            op: Op::Edit {
                number: n,
                edit: crate::project::edit::Edit {
                    body: Some(text),
                    body_base: Some(crate::project::assist::hash(&open.base)),
                    ..Default::default()
                },
            },
        });
    }

    /// Makes a change the operator confirmed, on a thread of its own. The
    /// tick takes its report and the issues it changed, read again.
    pub fn project_run(&mut self, op: Op) {
        let tools = self.project_tools();
        let db = self.trace_db_path.clone();
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        let Some(cfg) = view.cfg.clone() else { return };
        if let Op::RunStep { number, apply } = &op {
            // a step takes minutes and runs a harness: it is a process of
            // its own, as the factory's are, and the runs view follows it
            let mut args = vec![
                "run".to_string(),
                number.to_string(),
                "--dir".to_string(),
                cfg.root().to_string_lossy().into_owned(),
            ];
            if *apply {
                args.push("--apply".to_string());
            }
            let name = format!("project-run-{number}-{}", crate::project::now_ns());
            let started = self.start_project_process(&name, &args);
            if let (Ok(log), Mode::Project(view)) = (&started, &mut self.mode) {
                view.note_started(*number, "the next step", log);
            }
            self.notice = Some(match started {
                Ok(log) => Notice::info(format!(
                    "started the next step of #{number}; its output is in {}. [Ctrl+R] reads the result",
                    log.display()
                )),
                Err(e) => Notice::error(format!("project: {e}")),
            });
            return;
        }
        if let Op::Process { number, args, what } = &op {
            let mut args = args.clone();
            args.push("--dir".to_string());
            args.push(cfg.root().to_string_lossy().into_owned());
            let name = format!("project-{}-{number}-{}", args[0], crate::project::now_ns());
            let started = self.start_project_process(&name, &args);
            if let (Ok(log), Mode::Project(view)) = (&started, &mut self.mode) {
                view.note_started(*number, what, log);
            }
            self.notice = Some(match started {
                Ok(log) => Notice::info(format!(
                    "started {what}{}; its output is in {}. [Ctrl+R] reads the result",
                    if *number == 0 {
                        String::new()
                    } else {
                        format!(" of #{number}")
                    },
                    log.display()
                )),
                Err(e) => Notice::error(format!("project: {e}")),
            });
            return;
        }
        if view.op_rx.is_some() {
            return;
        }
        let mut snap = view.snap.clone();
        let (tx, rx) = channel();
        view.op_rx = Some(rx);
        view.busy = Some(op.label());
        std::thread::spawn(move || {
            let run = ops::Ops {
                tools: &tools,
                cfg: &cfg,
                seen_board: snap.as_ref().and_then(|s| s.board_id.clone()),
            };
            let result = match &op {
                Op::New(new) => run.new_item(new),
                Op::Move { number, stage } => run.move_item(*number, stage, None),
                Op::Repair {
                    number,
                    stage,
                    reason,
                } => run.repair_stage(&[*number], stage, None, true, reason),
                Op::Triage {
                    action,
                    number,
                    severity,
                    reason,
                    of,
                } => run.triage(action, *number, severity.as_deref(), reason.as_deref(), *of),
                Op::Advance(moves) => run.apply_moves(moves),
                Op::Edit { number, edit } => run
                    .edit_plan(*number, edit)
                    .and_then(|plan| run.edit_write(&plan)),
                Op::Decide { number, ask } => run
                    .decide_plan(*number, ask)
                    .and_then(|plan| run.decide_write(&plan)),
                Op::RunStep { .. } | Op::Process { .. } => {
                    Err("a step is started as its own process".to_string())
                }
            };
            // what changed is read again, into the screen and the cache
            let mut fresh = None;
            if let (Ok(report), Some(s)) = (&result, snap.as_mut())
                && !report.touched.is_empty()
                && let Ok(nodes) =
                    crate::project::github::issue_nodes(&tools, &cfg, &report.touched)
            {
                snapshot::merge(s, &nodes, &cfg);
                if let Some(db) = &db
                    && let Ok(conn) = cli::open_store(db)
                {
                    let _ = store::save(&conn, s);
                }
                fresh = snap;
            }
            let _ = tx.send(OpDone {
                result,
                snap: fresh,
            });
        });
    }

    pub fn handle_project_key(&mut self, key: &KeyEvent) {
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        let outcome = view.handle_key(key);
        self.project_outcome(outcome);
    }

    /// The mouse on the Project screens: what `ProjectView::handle_mouse`
    /// answers is acted on as a key's outcome is.
    pub fn project_mouse(&mut self, ev: &MouseEvent) {
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        let outcome = view.handle_mouse(ev);
        self.project_outcome(outcome);
    }

    fn project_outcome(&mut self, outcome: Outcome) {
        let Mode::Project(view) = &mut self.mode else {
            return;
        };
        match outcome {
            Outcome::None => {}
            Outcome::Key(key) => self.handle_key(&key, Instant::now()),
            Outcome::LoadDecide(n) => self.project_load_decide(n),
            Outcome::Close => self.mode = Mode::Main,
            Outcome::Sync => {
                if view.cfg.is_none() {
                    self.notice = Some(Notice::info("no .spec-wave.json here: nothing to read"));
                } else if view.syncing() {
                    self.notice = Some(Notice::info("the Project is being read"));
                } else {
                    let trace = view
                        .item
                        .as_ref()
                        .filter(|i| i.tab == TAB_TRACE)
                        .map(|i| i.number);
                    self.project_sync();
                    if let Some(n) = trace {
                        self.project_load_trace(n);
                    }
                }
            }
            Outcome::Notice(text) => self.notice = Some(Notice::info(text)),
            Outcome::OpenUrl(url) => self.open_url(&url),
            Outcome::OpenDoc(path) => self.open_markdown(&path),
            Outcome::LoadThread(n) => self.project_load_thread(n),
            Outcome::EditBody(n) => self.project_edit_body(n),
            Outcome::LoadTrace(n) => self.project_load_trace(n),
            Outcome::Chat(n) => {
                if let Err(e) = self.project_chat(n) {
                    self.notice = Some(Notice::error(format!("project: {e}")));
                }
            }
            Outcome::Agent(n, name) => {
                if let Err(e) = self.project_agent(n, &name) {
                    self.notice = Some(Notice::error(format!("project: {e}")));
                }
            }
            Outcome::OpenRun(run) => {
                let view = match std::mem::replace(&mut self.mode, Mode::Main) {
                    Mode::Project(v) => v,
                    other => {
                        self.mode = other;
                        return;
                    }
                };
                if self.open_run_screen(&run, super::run_screen::Origin::Project) {
                    self.project_return = Some(view);
                } else {
                    self.mode = Mode::Project(view);
                }
            }
            Outcome::Run(op) => self.project_run(op),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::snapshot::tests as fixture;

    fn view() -> ProjectView {
        let dir = tempfile::tempdir().unwrap();
        let mut v = ProjectView::new(dir.path().to_path_buf());
        assert!(
            v.error
                .as_deref()
                .unwrap()
                .contains("not a spec-wave repository")
        );
        v.cfg = Some(fixture::cfg());
        v.error = None;
        v.snap = Some(snapshot::build(&fixture::raw(), &fixture::cfg(), 1));
        v.rebuild();
        v
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn items(rows: &[Row]) -> Vec<u64> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Item { number, .. } => Some(*number),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_screen_builds_rows_from_the_fixture() {
        let s = snapshot::build(&fixture::raw(), &fixture::cfg(), 1);
        let none = BTreeSet::new();
        // Home: the Feature's decomposition waits for a merge, the Bug's document too
        let home = rows_for(Screen::Home, &s, "", &none, None);
        assert!(matches!(&home[0], Row::Heading { key, count: 2, .. } if key == "home:needs"));
        // Board: one heading per stage, the Feature under Ready, the Story under development
        let board = rows_for(Screen::Board, &s, "", &none, None);
        let at = |stage: &str| {
            board
                .iter()
                .position(
                    |r| matches!(r, Row::Heading { key, .. } if key == &format!("stage:{stage}")),
                )
                .unwrap()
        };
        assert_eq!(
            board[at(STAGE_READY) + 1],
            Row::Item {
                number: 1,
                depth: 0
            }
        );
        assert_eq!(
            board[at(STAGE_DEVELOPMENT) + 1],
            Row::Item {
                number: 2,
                depth: 0
            }
        );
        // not on the board: shown at its derived stage
        assert_eq!(
            board[at(STAGE_TRIAGE) + 1],
            Row::Item {
                number: 4,
                depth: 0
            }
        );
        // Ready: Story #3 is derived Ready, under its Feature
        let ready = rows_for(Screen::Ready, &s, "", &none, None);
        assert!(matches!(&ready[0], Row::Heading { key, .. } if key == "feature:1"));
        assert_eq!(items(&ready), vec![3]);
        // Milestones: the open one; no Feature is without a milestone
        assert_eq!(
            rows_for(Screen::Milestones, &s, "", &none, None),
            vec![Row::Milestone(Some(0))]
        );
        assert_eq!(milestone_features(&s, Some("v1")).len(), 1);
        // a filter keeps what matches
        let filtered = rows_for(Screen::Board, &s, "pix", &none, None);
        assert_eq!(items(&filtered), vec![4]);
        // a collapsed heading keeps its count and hides its rows
        let mut c = BTreeSet::new();
        c.insert(format!("stage:{STAGE_READY}"));
        let collapsed = rows_for(Screen::Board, &s, "", &c, None);
        assert!(!items(&collapsed).contains(&1));
    }

    #[test]
    fn the_backlog_is_a_tree_of_what_is_before_spec() {
        let mut raw = fixture::raw();
        raw.issues.push(serde_json::json!({
            "number": 20, "title": "[EPIC] Vendas", "state": "OPEN", "body": "",
            "labels": {"nodes": []}, "subIssues": {"nodes": [{"number": 21}]}}));
        raw.issues.push(serde_json::json!({
            "number": 21, "title": "[FEATURE] Cupom", "state": "OPEN", "body": "",
            "labels": {"nodes": []}, "parent": {"number": 20}}));
        let s = snapshot::build(&raw, &fixture::cfg(), 1);
        let rows = rows_for(Screen::Backlog, &s, "", &BTreeSet::new(), None);
        assert_eq!(
            rows,
            vec![
                Row::Item {
                    number: 20,
                    depth: 0
                },
                Row::Item {
                    number: 21,
                    depth: 1
                }
            ]
        );
        // a filter that matches the child keeps its parent
        let rows = rows_for(Screen::Backlog, &s, "cupom", &BTreeSet::new(), None);
        assert_eq!(items(&rows), vec![20, 21]);
    }

    #[test]
    fn keys_move_between_screens_rows_and_the_item_screen() {
        let mut v = view();
        assert_eq!(v.screen, Screen::Home);
        v.handle_key(&key(KeyCode::Char(']')));
        assert_eq!(v.screen, Screen::Board);
        v.handle_key(&key(KeyCode::Tab));
        assert_eq!(v.focus, Focus::Nav);
        v.handle_key(&key(KeyCode::Down));
        assert_eq!(v.screen, Screen::Backlog);
        v.handle_key(&key(KeyCode::Enter));
        assert_eq!(v.focus, Focus::List);
        v.handle_key(&key(KeyCode::Char('[')));
        assert_eq!(v.screen, Screen::Board);

        // onto the Feature's row, then into its item screen
        let at = v
            .rows
            .iter()
            .position(|r| matches!(r, Row::Item { number: 1, .. }))
            .unwrap();
        v.cursors[Screen::Board.index()] = at;
        assert_eq!(v.selected_item().unwrap().number, 1);
        assert_eq!(v.handle_key(&key(KeyCode::Enter)), Outcome::None);
        assert_eq!(v.item.as_ref().unwrap().number, 1);
        // Children, onto the second, into it, and back
        v.handle_key(&key(KeyCode::Char('3')));
        v.handle_key(&key(KeyCode::Down));
        v.handle_key(&key(KeyCode::Enter));
        assert_eq!(v.item.as_ref().unwrap().number, 3);
        assert_eq!(v.item.as_ref().unwrap().back, vec![1]);
        // the Thread tab asks for the issue's comments
        assert_eq!(
            v.handle_key(&key(KeyCode::Char('5'))),
            Outcome::LoadThread(3)
        );
        // the Trace tab asks for the item's sessions; a run opens from it
        assert_eq!(
            v.handle_key(&key(KeyCode::Char('6'))),
            Outcome::LoadTrace(3)
        );
        assert_eq!(v.handle_key(&key(KeyCode::Enter)), Outcome::None);
        let run = |id: &str| crate::tracing::project_report::StepRun {
            item: 3,
            step: "build".into(),
            attempt: 1,
            run: id.into(),
            started_ns: 0,
            ended_ns: Some(1),
            sessions: vec![],
            tokens: None,
            cost_usd: None,
            unpriced: false,
        };
        v.trace = Some(ItemTrace {
            number: 3,
            report: Err("not read".into()),
            runs: vec![run("run-a"), run("run-b")],
            read_ns: 0,
        });
        v.handle_key(&key(KeyCode::Down));
        assert_eq!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::OpenRun("run-b".into())
        );
        // a chat is asked of the App, on the open item
        assert_eq!(v.handle_key(&key(KeyCode::Char('c'))), Outcome::Chat(3));
        v.handle_key(&key(KeyCode::Esc));
        assert_eq!(v.item.as_ref().unwrap().number, 1);
        v.handle_key(&key(KeyCode::Esc));
        assert!(v.item.is_none());
        assert_eq!(v.handle_key(&key(KeyCode::Esc)), Outcome::Close);
    }

    #[test]
    fn an_estimate_is_asked_for_then_written_only_after_it_was_read() {
        use crate::project::assist::{self, Kind, Proposal};
        let scratch = tempfile::tempdir().unwrap();
        let mut v = view();
        v.scratch = scratch.path().to_path_buf();
        v.item = Some(ItemScreen {
            number: 2,
            tab: 0,
            cursor: 0,
            scroll: 0,
            back: vec![],
        });
        // nothing waits: the key asks for a proposal, and says nothing is written
        assert_eq!(v.handle_key(&key(KeyCode::Char('E'))), Outcome::None);
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert!(lines[0].contains("Estimate #2"), "{lines:?}");
        assert!(
            lines.iter().any(|l| l.contains("Nothing is written")),
            "{lines:?}"
        );
        assert_eq!(
            op,
            &Op::Process {
                number: 2,
                args: vec!["estimate".into(), "2".into()],
                what: "the estimate".into(),
            }
        );
        v.modal = None;

        // a proposal waits: it is on the card, and the key writes that one
        let p = Proposal {
            kind: Kind::Estimate,
            hub: "acme/hub".into(),
            number: 2,
            title: "[STORY] ver pedidos".into(),
            created_ns: 0,
            harness: "claude".into(),
            body: None,
            base_hash: None,
            changes: vec![],
            questions: vec![],
            points: Some("5".into()),
            answered: Some(5.0),
            rationale: "duas telas".into(),
            risks: vec![],
        };
        assist::save(scratch.path(), &p).unwrap();
        v.reload_proposals(true);
        assert_eq!(v.proposals, vec![p]);
        v.handle_key(&key(KeyCode::Char('E')));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert!(
            lines[0].contains("Write the proposed estimate of #2"),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("5 story point(s)")),
            "{lines:?}"
        );
        assert_eq!(
            op,
            &Op::Process {
                number: 2,
                args: vec!["estimate".into(), "2".into(), "--yes".into()],
                what: "writing the proposed estimate".into(),
            }
        );
        v.modal = None;
        // a refine is its own proposal: none waits for it
        v.handle_key(&key(KeyCode::Char('W')));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert!(lines[0].contains("clearer description of #2"), "{lines:?}");
        assert!(matches!(op, Op::Process { args, .. } if args == &["refine", "2"]));

        // the chat's opening message names the skill and the item
        let snap = v.snap.as_ref().unwrap();
        let text = chat_opening("/project", snap.item(2).unwrap(), snap);
        assert!(text.starts_with("/project #2\n\n"), "{text}");
        assert!(text.contains("work item #2 of acme/hub"), "{text}");
        assert!(
            text.contains("Run nothing that writes before I say yes"),
            "{text}"
        );
    }

    #[test]
    fn the_fleets_cards_sit_over_the_backlog_and_its_keys_ask_first() {
        use crate::project::fleet::{Dispatch, State};
        let mut v = view();
        v.screen = Screen::Development;
        v.rebuild();
        let backlog = v.rows.clone();
        let in_backlog = items(&backlog);
        assert!(!in_backlog.is_empty(), "the fixture has something to build");
        let n = in_backlog[0];
        // with nothing dispatched the screen is as it was
        assert!(
            !v.rows
                .iter()
                .any(|r| matches!(r, Row::Heading { key, .. } if key.starts_with("fleet:")))
        );

        // `d` on a backlog item asks, and the yes starts the runner with it
        let at = v
            .rows
            .iter()
            .position(|r| matches!(r, Row::Item { number, .. } if *number == n))
            .unwrap();
        v.set_cursor_for_test(at);
        assert_eq!(v.handle_key(&key(KeyCode::Char('d'))), Outcome::None);
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert!(
            lines[0].contains(&format!("Dispatch #{n} to the fleet")),
            "{lines:?}"
        );
        assert!(matches!(op, Op::Process { args, .. }
            if args == &["fleet", "run", "--once", "--dispatch", &n.to_string()]));
        v.modal = None;
        // nothing to take back yet
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('x'))),
            Outcome::Notice(m) if m.contains("in Backlog")
        ));

        // dispatched and blocked: its card leads the screen, once
        let mut blocked = Dispatch::queued("acme/hub", n, None, 0);
        blocked.state = State::Blocked;
        blocked.reason = Some("3 run(s) failed".into());
        v.dispatches = vec![blocked];
        v.rebuild();
        assert!(matches!(&v.rows[0], Row::Heading { key, count: 1, .. } if key == "fleet:blocked"));
        assert_eq!(
            v.rows[1],
            Row::Item {
                number: n,
                depth: 0
            }
        );
        assert_eq!(items(&v.rows).iter().filter(|x| **x == n).count(), 1);
        v.set_cursor_for_test(1);
        // a blocked card may be dispatched again, or taken back
        v.handle_key(&key(KeyCode::Char('d')));
        assert!(matches!(&v.modal, Some(Modal::Confirm { .. })));
        v.modal = None;
        v.handle_key(&key(KeyCode::Char('b')));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert!(lines[1].contains("blocked: 3 run(s) failed"), "{lines:?}");
        assert!(matches!(op, Op::Process { args, .. } if args == &["cancel", &n.to_string()]));
        v.modal = None;

        // `T` asks for a login, then asks before the comment is written
        v.handle_key(&key(KeyCode::Char('T')));
        assert!(matches!(
            &v.modal,
            Some(Modal::Text { what: TextFor::DispatchTo(x), .. }) if *x == n
        ));
        typed(&mut v, "not a login");
        assert!(matches!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Notice(m) if m.contains("is not a login")
        ));
        for _ in 0.."not a login".len() {
            v.handle_key(&key(KeyCode::Backspace));
        }
        typed(&mut v, "@maria-dev");
        v.handle_key(&key(KeyCode::Enter));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert!(
            lines[0].contains(&format!("#{n} to @maria-dev")),
            "{lines:?}"
        );
        assert!(
            lines[1].contains("Nothing runs on this machine"),
            "{lines:?}"
        );
        assert!(matches!(
            op,
            Op::Process { args, .. } if args == &["dispatch", &n.to_string(), "--to", "maria-dev"]
        ));
        v.modal = None;

        // running: a second dispatch is refused, and the keys do nothing on other screens
        v.dispatches[0].state = State::Running;
        v.rebuild();
        v.set_cursor_for_test(1);
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('d'))),
            Outcome::Notice(m) if m.contains("already dispatched")
        ));
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('T'))),
            Outcome::Notice(m) if m.contains("already dispatched")
        ));
        v.screen = Screen::Backlog;
        v.rebuild();
        v.handle_key(&key(KeyCode::Char('d')));
        assert!(v.modal.is_none());
    }

    #[test]
    fn an_agent_is_picked_for_an_item_and_insights_are_asked_or_shown() {
        use crate::project::insights::{self, Scope};
        let scratch = tempfile::tempdir().unwrap();
        let mut v = view();
        v.scratch = scratch.path().to_path_buf();
        v.item = Some(ItemScreen {
            number: 2,
            tab: 0,
            cursor: 0,
            scroll: 0,
            back: vec![],
        });
        // no agent to run: the key says how to make one
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('a'))),
            Outcome::Notice(m) if m.contains("agent-mux agent new")
        ));
        v.agents = vec![
            ("reviewer".into(), "Reviews a change".into()),
            ("skeptic".into(), String::new()),
        ];
        v.handle_key(&key(KeyCode::Char('a')));
        let Some(Modal::Pick { options, title, .. }) = &v.modal else {
            panic!("no picker: {:?}", v.modal)
        };
        assert!(title.contains("#2"), "{title}");
        assert_eq!(options, &["reviewer — Reviews a change", "skeptic"]);
        v.handle_key(&key(KeyCode::Down));
        // the name is the agent's, not the row's text
        assert_eq!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Agent(2, "skeptic".into())
        );
        let snap = v.snap.as_ref().unwrap();
        let text = agent_opening("skeptic", snap.item(2).unwrap(), snap);
        assert!(
            text.contains("as the agent `skeptic`") && !text.contains("/project"),
            "{text}"
        );
        assert!(text.contains("Change nothing on GitHub"), "{text}");

        // insights: nothing kept yet, so the four scopes are offered
        v.item = None;
        v.handle_key(&key(KeyCode::Char('I')));
        let Some(Modal::Pick { options, .. }) = &v.modal else {
            panic!("no picker: {:?}", v.modal)
        };
        assert_eq!(options.len(), 4);
        assert!(options[1].starts_with("ask: tech"), "{options:?}");
        v.handle_key(&key(KeyCode::Down));
        assert_eq!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Run(Op::Process {
                number: 0,
                args: vec!["insights".into(), "--scope".into(), "tech".into()],
                what: "the tech reading".into(),
            })
        );
        // one that was kept is offered first, and opens as a document
        let file = insights::save(scratch.path(), "acme/hub", Scope::Tech, "# x\n").unwrap();
        v.handle_key(&key(KeyCode::Char('I')));
        let Some(Modal::Pick { options, .. }) = &v.modal else {
            panic!("no picker: {:?}", v.modal)
        };
        assert_eq!(options[0], "show the last tech");
        assert_eq!(v.handle_key(&key(KeyCode::Enter)), Outcome::OpenDoc(file));
    }

    #[test]
    fn qa_is_offered_only_where_its_gate_lets_it_run() {
        let mut v = view();
        // put a Story in QA under a Feature whose plan is ready
        let snap = v.snap.as_mut().unwrap();
        let story = snap
            .items
            .iter()
            .find(|i| i.item_type == Some(ItemType::Story) && i.parent.is_some())
            .map(|i| (i.number, i.parent.unwrap()))
            .expect("the fixture has a Story under a Feature");
        for i in snap.items.iter_mut() {
            if i.number == story.0 {
                i.stage = Some(STAGE_QA.to_string());
            }
        }
        v.item = Some(ItemScreen {
            number: story.0,
            tab: 0,
            cursor: 0,
            scroll: 0,
            back: vec![],
        });
        // the plan is not qa-ready: the key says why, and asks nothing
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('Q'))),
            Outcome::Notice(m) if m.contains(LABEL_QA_READY)
        ));
        assert!(v.modal.is_none());
        for i in v.snap.as_mut().unwrap().items.iter_mut() {
            if i.number == story.1 {
                i.labels.push(LABEL_QA_READY.to_string());
            }
        }
        v.handle_key(&key(KeyCode::Char('Q')));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert!(
            lines[0].contains(&format!("Run QA on #{}", story.0)),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("one Bug per failed scenario"))
        );
        assert!(matches!(op, Op::Process { args, .. } if args == &["qa", &story.0.to_string()]));

        // on the Feature itself: the step that writes or audits its plan,
        // until the plan is released
        v.modal = None;
        for i in v.snap.as_mut().unwrap().items.iter_mut() {
            if i.number == story.1 {
                i.labels.retain(|l| l != LABEL_QA_READY);
            }
        }
        v.item.as_mut().unwrap().number = story.1;
        v.handle_key(&key(KeyCode::Char('Q')));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert!(lines[0].contains(&format!("Write the QA plan of #{}", story.1)));
        assert!(matches!(
            op,
            Op::Process { args, .. } if args == &["run", &story.1.to_string(), "--step", "qa-plan"]
        ));
    }

    #[test]
    fn a_milestone_row_has_read_tabs_and_keys_for_the_trail_and_the_critique() {
        let mut v = view();
        v.screen = Screen::Milestones;
        v.rebuild();
        let m = v.selected_milestone().expect("the open milestone").clone();
        assert_eq!(v.screen.tabs().len(), 5);
        // the snapshot's tabs ask for no read; a read tab asks once
        assert!(v.milestone_due().is_none());
        v.handle_key(&key(KeyCode::Char('4')));
        assert_eq!(v.milestone_due(), Some((m.clone(), TAB_PREFLIGHT)));
        v.milestone_pending.push((m.number, TAB_PREFLIGHT));
        assert!(v.milestone_due().is_none());
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('r'))),
            Outcome::Notice(n) if n.contains("being read")
        ));
        v.milestone_pending.clear();
        v.milestone_reads.push(MilestoneRead {
            milestone: m.number,
            tab: TAB_PREFLIGHT,
            lines: Ok(vec!["Preflight ok.".into()]),
        });
        assert!(v.milestone_due().is_none());
        // `r` drops what was read, so the tick reads it again
        assert_eq!(v.handle_key(&key(KeyCode::Char('r'))), Outcome::None);
        assert_eq!(v.milestone_due(), Some((m.clone(), TAB_PREFLIGHT)));

        // no Feature in QA: a cycle has nothing to test
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('Q'))),
            Outcome::Notice(n) if n.contains("no Feature is in QA")
        ));
        // in QA with no released plan: the plans first
        let feature = milestone_features(v.snap.as_ref().unwrap(), Some(&m.title))[0].number;
        let set = |v: &mut ProjectView, f: &dyn Fn(&mut Item)| {
            for i in v.snap.as_mut().unwrap().items.iter_mut() {
                if i.number == feature {
                    f(i);
                }
            }
        };
        set(&mut v, &|i| i.stage = Some(STAGE_QA.to_string()));
        v.handle_key(&key(KeyCode::Char('Q')));
        let Some(Modal::Confirm { lines, op }) = v.modal.take() else {
            panic!("no confirmation")
        };
        assert!(lines[1].contains(&format!("#{feature}")), "{lines:?}");
        let number = m.number.to_string();
        assert!(matches!(
            &op,
            Op::Process { number: 0, args, .. } if args == &["qa-trail", "plan", number.as_str()]
        ));
        // released: a cycle
        set(&mut v, &|i| i.labels.push(LABEL_QA_READY.to_string()));
        v.handle_key(&key(KeyCode::Char('Q')));
        let Some(Modal::Confirm { lines, op }) = v.modal.take() else {
            panic!("no confirmation")
        };
        assert!(lines[0].contains("Run a QA cycle"), "{lines:?}");
        assert!(matches!(
            &op,
            Op::Process { args, .. } if args == &["qa-trail", "run", number.as_str()]
        ));

        // the set critique needs two open Features
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('C'))),
            Outcome::Notice(n) if n.contains("is one open Feature")
        ));
        let mut second = v.snap.as_ref().unwrap().item(feature).unwrap().clone();
        second.number = 9001;
        v.snap.as_mut().unwrap().items.push(second);
        v.handle_key(&key(KeyCode::Char('C')));
        let Some(Modal::Confirm { lines, op }) = v.modal.take() else {
            panic!("no confirmation")
        };
        assert!(
            lines.iter().any(|l| l.contains("Nothing is posted")),
            "{lines:?}"
        );
        assert!(matches!(
            &op,
            Op::Process { args, .. }
                if args == &["audit", "--milestone", number.as_str(), "--critique"]
        ));

        // `S` writes the specs the milestone lacks, and only those
        for i in v.snap.as_mut().unwrap().items.iter_mut() {
            if i.number == feature || i.number == 9001 {
                i.docs.clear();
            }
        }
        let lacking = crate::project::audit::inspect_milestone(&milestone_features(
            v.snap.as_ref().unwrap(),
            Some(&m.title),
        ))
        .gerar
        .len();
        if lacking == 0 {
            assert!(matches!(
                v.handle_key(&key(KeyCode::Char('S'))),
                Outcome::Notice(n) if n.contains("no Feature lacks its spec")
            ));
        } else {
            v.handle_key(&key(KeyCode::Char('S')));
            let Some(Modal::Confirm { lines, op }) = v.modal.take() else {
                panic!("no confirmation")
            };
            assert!(lines[0].contains("Write the specs"), "{lines:?}");
            assert!(lines[2].contains("nothing is merged"), "{lines:?}");
            assert!(matches!(
                &op,
                Op::Process { args, .. }
                    if args == &["preflight", "--milestone", number.as_str(), "--generate"]
            ));
        }

        // `C` is a verb only on a milestone's row
        v.screen = Screen::Board;
        v.rebuild();
        assert_eq!(v.handle_key(&key(KeyCode::Char('C'))), Outcome::None);
        assert!(v.modal.is_none());
    }

    #[test]
    fn the_trail_tab_says_where_each_feature_stands_and_shows_the_last_cycle() {
        use crate::project::trail;
        let mut s = snapshot::build(&fixture::raw(), &fixture::cfg(), 1);
        let m = s.milestones.iter().find(|m| m.open).unwrap().clone();
        let feature = milestone_features(&s, Some(&m.title))[0].number;
        let none = std::collections::BTreeMap::new();
        let text = trail_lines(&s, &m, &none).join("\n");
        assert!(text.contains(&format!("#{feature}")), "{text}");
        assert!(text.contains("No Feature is in QA"), "{text}");
        assert!(text.contains("No cycle has run."), "{text}");

        for i in s.items.iter_mut() {
            if i.number == feature {
                i.stage = Some(STAGE_QA.to_string());
            }
        }
        let report = trail::build_report(trail::ReportInput {
            milestone_number: m.number,
            milestone_title: m.title.clone(),
            cycle: 1,
            ..Default::default()
        });
        let cycles = std::collections::BTreeMap::from([(1, report.clone())]);
        let text = trail_lines(&s, &m, &cycles).join("\n");
        assert!(
            text.contains(&format!("A cycle waits on the QA plan of #{feature}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("Cycles: 1 ({})", report.verdict)),
            "{text}"
        );
        assert!(
            text.contains(trail::render_md(&report).lines().next().unwrap()),
            "{text}"
        );
    }

    #[test]
    fn a_document_opens_where_it_is() {
        let mut v = view();
        v.item = Some(ItemScreen {
            number: 4,
            tab: 1,
            cursor: 0,
            scroll: 0,
            back: vec![],
        });
        // the Bug's document is in pull request #40
        assert_eq!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::OpenUrl("https://github.com/acme/hub/pull/40".into())
        );
        // a document on base that the local checkout lacks
        v.item = Some(ItemScreen {
            number: 1,
            tab: 1,
            cursor: 2,
            scroll: 0,
            back: vec![],
        });
        let doc = v.open_item().unwrap().docs.values().nth(2).unwrap().clone();
        assert_eq!(doc.state, crate::project::DocState::Missing);
        assert!(matches!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Notice(_)
        ));
        assert_eq!(
            v.handle_key(&key(KeyCode::Char('o'))),
            Outcome::OpenUrl("https://github.com/acme/hub/issues/1".into())
        );
    }

    #[test]
    fn a_filter_is_typed_and_cleared() {
        let mut v = view();
        v.handle_key(&key(KeyCode::Char(']')));
        v.handle_key(&key(KeyCode::Char('/')));
        assert!(v.text_entry_active());
        for c in "pix".chars() {
            v.handle_key(&key(KeyCode::Char(c)));
        }
        assert_eq!(items(&v.rows), vec![4]);
        v.handle_key(&key(KeyCode::Enter));
        assert!(!v.text_entry_active());
        // the first Esc clears the filter, the second closes
        assert_eq!(v.handle_key(&key(KeyCode::Esc)), Outcome::None);
        assert!(v.filter.is_empty());
        // plain `r` is a verb (run the next step): on a heading it only
        // says to select an item, and reloads nothing
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('r'))),
            Outcome::Notice(_)
        ));
        assert_eq!(
            v.handle_key(&KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)),
            Outcome::Sync
        );
    }
    fn typed(v: &mut ProjectView, text: &str) {
        for c in text.chars() {
            v.handle_key(&key(KeyCode::Char(c)));
        }
    }

    fn on_item(v: &mut ProjectView, screen: Screen, number: u64) {
        v.screen = screen;
        v.rebuild();
        let at = v
            .rows
            .iter()
            .position(|r| matches!(r, Row::Item { number: n, .. } if *n == number))
            .unwrap_or_else(|| panic!("#{number} is not on {screen:?}"));
        v.cursors[screen.index()] = at;
    }

    #[test]
    fn bugs_and_acceptance_have_their_own_screens() {
        let mut raw = fixture::raw();
        raw.issues.push(serde_json::json!({
            "number": 30, "title": "[STORY] aceitar", "state": "OPEN", "body": "",
            "labels": {"nodes": []},
            "projectItems": {"nodes": [{"id": "I30", "project": {"id": "PVT_x"}, "fieldValues": {"nodes": [
                {"name": "📋 Homologação", "field": {"name": "Etapa"}}]}}]}}));
        let s = snapshot::build(&raw, &fixture::cfg(), 1);
        let none = BTreeSet::new();
        let bugs = rows_for(Screen::Bugs, &s, "", &none, None);
        assert!(matches!(&bugs[0], Row::Heading { text, count: 1, .. } if text == "to triage"));
        assert_eq!(items(&bugs), vec![4]);
        let uat = rows_for(Screen::Uat, &s, "", &none, None);
        assert!(matches!(&uat[0], Row::Heading { count: 1, .. }));
        assert_eq!(items(&uat), vec![30]);
        assert!(matches!(&uat[2], Row::Heading { count: 0, .. }));
    }

    #[test]
    fn development_and_code_review_have_their_own_screens() {
        let mut raw = fixture::raw();
        let mut push = |n: u64, title: &str, body: &str, stage: &str| {
            raw.issues.push(serde_json::json!({
                "number": n, "title": title, "state": "OPEN", "body": body,
                "labels": {"nodes": []},
                "projectItems": {"nodes": [{"id": format!("I{n}"), "project": {"id": "PVT_x"},
                    "fieldValues": {"nodes": [{"name": stage, "field": {"name": "Etapa"}}]}}]}}));
        };
        push(31, "[STORY] pagar", "", STAGE_READY);
        push(32, "[STORY] estornar", "Depende de: #31", STAGE_READY);
        push(33, "[STORY] listar", "", STAGE_DEVELOPMENT);
        let s = snapshot::build(&raw, &fixture::cfg(), 1);
        let of = |groups: Groups, key: &str| -> Vec<u64> {
            groups
                .into_iter()
                .find(|(k, _, _)| *k == key)
                .map(|(_, _, v)| v.iter().map(|i| i.number).collect())
                .unwrap()
        };
        assert_eq!(of(development_groups(&s), "development:going"), vec![33]);
        assert!(of(development_groups(&s), "development:ready").contains(&31));
        // the fixture's Story #3 waits too: it depends on #2, still in review
        assert_eq!(
            of(development_groups(&s), "development:waiting"),
            vec![3, 32]
        );
        // the fixture's Story #2 has an open draft pull request: it is
        // review's, and a second build of it is refused
        assert!(
            development_groups(&s)
                .iter()
                .all(|(_, _, v)| v.iter().all(|i| i.number != 2))
        );
        assert_eq!(of(code_review_groups(&s), "review:draft"), vec![2]);

        let mut v = view();
        v.snap = Some(s);
        on_item(&mut v, Screen::Development, 31);
        assert_eq!(v.handle_key(&key(KeyCode::Char('r'))), Outcome::None);
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert!(lines[0].starts_with("Build Story #31"), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("draft pull request")));
        assert_eq!(
            *op,
            Op::RunStep {
                number: 31,
                apply: false
            }
        );
        v.modal = None;
        on_item(&mut v, Screen::Development, 32);
        let Outcome::Notice(said) = v.handle_key(&key(KeyCode::Char('r'))) else {
            panic!("a blocked build asked for a confirmation")
        };
        assert!(said.contains("dependency-pending"), "{said}");
        on_item(&mut v, Screen::CodeReview, 2);
        let Outcome::Notice(said) = v.handle_key(&key(KeyCode::Char('r'))) else {
            panic!("a second build was offered")
        };
        assert!(said.contains("pr-pending"), "{said}");

        // its pull request is a draft: the merge is refused with the reason,
        // and fix-pr asks first
        let Outcome::Notice(said) = v.handle_key(&key(KeyCode::Char('P'))) else {
            panic!("a draft was offered for merge: {:?}", v.modal)
        };
        assert!(said.contains("draft"), "{said}");
        assert_eq!(v.handle_key(&key(KeyCode::Char('f'))), Outcome::None);
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert!(
            lines[0].starts_with("Fix what the review of pull request #"),
            "{lines:?}"
        );
        assert_eq!(
            *op,
            Op::Process {
                number: 2,
                args: vec!["run".into(), "2".into(), "--step".into(), "fix-pr".into()],
                what: "the fix-pr step".into(),
            }
        );
        v.modal = None;
        // marked ready, the merge shows its plan and asks
        let snap = v.snap.as_mut().unwrap();
        let story = snap.items.iter_mut().find(|i| i.number == 2).unwrap();
        story.pulls.iter_mut().for_each(|p| p.draft = false);
        assert_eq!(v.handle_key(&key(KeyCode::Char('P'))), Outcome::None);
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no merge confirmation: {:?}", v.modal)
        };
        assert_eq!(lines[0], "Merge #2");
        assert!(lines[1].starts_with("merge order"), "{lines:?}");
        assert_eq!(
            *op,
            Op::Process {
                number: 2,
                args: vec!["merge".into(), "2".into(), "--yes".into()],
                what: "the merge".into(),
            }
        );
        // an item with no pull request has nothing to fix
        v.modal = None;
        on_item(&mut v, Screen::Development, 31);
        let Outcome::Notice(said) = v.handle_key(&key(KeyCode::Char('f'))) else {
            panic!("fix-pr was offered with no pull request")
        };
        assert!(said.contains("one open pull request"), "{said}");
    }

    #[test]
    fn a_move_is_picked_then_confirmed() {
        let mut v = view();
        on_item(&mut v, Screen::Board, 1);
        assert_eq!(v.handle_key(&key(KeyCode::Char('m'))), Outcome::None);
        let Some(Modal::Pick { options, .. }) = &v.modal else {
            panic!("no picker: {:?}", v.modal)
        };
        // the Feature is in Ready: only later stages are offered
        assert_eq!(options.first().map(String::as_str), Some(STAGE_DEVELOPMENT));
        assert!(
            !options
                .iter()
                .any(|o| o == STAGE_READY || o == STAGE_BACKLOG)
        );
        v.handle_key(&key(KeyCode::Down));
        v.handle_key(&key(KeyCode::Enter));
        assert!(v.confirmation_active());
        // anything but yes keeps or cancels; `n` cancels and writes nothing
        assert_eq!(v.handle_key(&key(KeyCode::Char('n'))), Outcome::None);
        assert!(v.modal.is_none());

        v.handle_key(&key(KeyCode::Char('m')));
        v.handle_key(&key(KeyCode::Enter));
        assert_eq!(
            v.handle_key(&key(KeyCode::Char('y'))),
            Outcome::Run(Op::Move {
                number: 1,
                stage: STAGE_DEVELOPMENT.into()
            })
        );
        assert!(v.modal.is_none());
    }

    #[test]
    fn the_edit_form_asks_only_for_what_changed() {
        use crate::project::edit::Edit;
        let mut v = view();
        // the Feature: P1, in the milestone v1
        on_item(&mut v, Screen::Board, 1);
        assert_eq!(v.handle_key(&key(KeyCode::Char('e'))), Outcome::None);
        let Some(Modal::Edit(form)) = &v.modal else {
            panic!("no form: {:?}", v.modal)
        };
        assert_eq!(form.title, "Cadastro de Pedidos");
        assert_eq!(form.priority, 2);
        assert_eq!(form.milestones, vec!["none", "v1", EditForm::NEW_MILESTONE]);
        assert_eq!(form.milestone, 1);
        assert!(v.text_entry_active());
        // nothing changed: the form stays and says so
        let Outcome::Notice(said) = v.handle_key(&key(KeyCode::Enter)) else {
            panic!()
        };
        assert!(said.contains("nothing was changed"), "{said}");
        assert!(matches!(v.modal, Some(Modal::Edit(_))));
        // letters are the title's, verbs included
        typed(&mut v, " novo");
        // title, type, priority, area, milestone
        v.handle_key(&key(KeyCode::Tab));
        v.handle_key(&key(KeyCode::Tab));
        v.handle_key(&key(KeyCode::Left));
        v.handle_key(&key(KeyCode::Tab));
        v.handle_key(&key(KeyCode::Tab));
        v.handle_key(&key(KeyCode::Left));
        v.handle_key(&key(KeyCode::Enter));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert_eq!(lines[0], "Change #1:");
        assert!(lines[1].contains("«Cadastro de Pedidos» → «Cadastro de Pedidos novo»"));
        assert!(lines[2].contains("priority: P1 → P0"), "{lines:?}");
        assert!(lines[3].contains("milestone: v1 → none"), "{lines:?}");
        assert_eq!(
            op,
            &Op::Edit {
                number: 1,
                edit: Edit {
                    title: Some("Cadastro de Pedidos novo".into()),
                    priority: Some(Some("P0".into())),
                    milestone: Some(None),
                    body: None,
                    body_base: None,
                    ..Default::default()
                },
            }
        );
        v.handle_key(&key(KeyCode::Esc));

        // one field changed: only it is asked for
        on_item(&mut v, Screen::Board, 2);
        v.handle_key(&key(KeyCode::Char('e')));
        for _ in 0..4 {
            v.handle_key(&key(KeyCode::Down));
        }
        v.handle_key(&key(KeyCode::Right));
        v.handle_key(&key(KeyCode::Enter));
        let Some(Modal::Confirm { op, .. }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        assert_eq!(
            op,
            &Op::Edit {
                number: 2,
                edit: Edit {
                    milestone: Some(Some("v1".into())),
                    ..Default::default()
                },
            }
        );
        v.handle_key(&key(KeyCode::Esc));

        // the type, the area, the people, the labels and a new milestone
        v.handle_key(&key(KeyCode::Char('e')));
        v.handle_key(&key(KeyCode::Tab));
        v.handle_key(&key(KeyCode::Left)); // the last type: RFC
        v.handle_key(&key(KeyCode::Tab));
        v.handle_key(&key(KeyCode::Tab));
        v.handle_key(&key(KeyCode::Right)); // the area after its own
        v.handle_key(&key(KeyCode::Tab));
        v.handle_key(&key(KeyCode::Left)); // the last milestone: a new one
        assert_eq!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Notice("type the new milestone's name, or choose another milestone".into())
        );
        typed(&mut v, "v9");
        v.handle_key(&key(KeyCode::Tab));
        typed(&mut v, "@ana, bia");
        v.handle_key(&key(KeyCode::Tab));
        typed(&mut v, "urgente, -stale");
        v.handle_key(&key(KeyCode::Enter));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        let said = lines.join("\n");
        for want in [
            "milestone: a new one, \"v9\"",
            "type: Story → RFC",
            "area: Backend → Mobile",
            "assignees: none → ana, bia",
            "labels: + urgente  − stale",
        ] {
            assert!(said.contains(want), "{want}\n{said}");
        }
        let Op::Edit { edit, .. } = op else {
            panic!("{op:?}")
        };
        assert_eq!(edit.item_type, Some(ItemType::Rfc));
        assert_eq!(edit.area, Some(Some("Mobile".into())));
        assert_eq!(edit.milestone, Some(Some("v9".into())));
        assert!(edit.create_milestone);
        assert_eq!(
            edit.assignees,
            Some(vec!["ana".to_string(), "bia".to_string()])
        );
        assert_eq!(edit.add_labels, ["urgente"]);
        assert_eq!(edit.remove_labels, ["stale"]);
        assert!(edit.title.is_none() && edit.priority.is_none());
        v.handle_key(&key(KeyCode::Esc));

        // an empty title is refused in the form
        v.handle_key(&key(KeyCode::Char('e')));
        for _ in 0.."ver pedidos".len() {
            v.handle_key(&key(KeyCode::Backspace));
        }
        assert_eq!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Notice("a title is needed".into())
        );
        // Ctrl+O leaves the form for the description
        assert_eq!(
            v.handle_key(&KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
            Outcome::EditBody(2)
        );
        assert!(v.modal.is_none());
        // with no item under the cursor there is nothing to edit
        v.screen = Screen::Milestones;
        v.rebuild();
        assert_eq!(
            v.handle_key(&key(KeyCode::Char('e'))),
            Outcome::Notice("select an item to edit".into())
        );
    }

    #[test]
    fn decisions_on_findings_are_chosen_then_confirmed() {
        use crate::project::critique::{self, Finding, Kind};
        use crate::project::decide;
        let mut v = view();
        on_item(&mut v, Screen::Board, 1);
        // the key asks for a read; the form opens on what was read
        assert_eq!(
            v.handle_key(&key(KeyCode::Char('V'))),
            Outcome::LoadDecide(1)
        );
        let findings = vec![
            Finding {
                severity: "grave".into(),
                anchor: Some("Backend".into()),
                text: "A regra é invertida.".into(),
            },
            Finding {
                severity: "grave".into(),
                anchor: None,
                text: "Falta a migração.".into(),
            },
        ];
        let comments = vec![critique::render_comment(Kind::Plan, &findings, 1, 3, "")];
        let plan = decide::plan(1, &comments, &Default::default()).unwrap();
        v.modal = Some(Modal::Decide(DecideForm::of(&plan)));
        assert!(v.text_entry_active());
        // nothing decided: the form stays
        assert!(matches!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Notice(n) if n.contains("nothing was decided")
        ));
        v.handle_key(&key(KeyCode::Right)); // the first: accept the risk
        v.handle_key(&key(KeyCode::Down));
        v.handle_key(&key(KeyCode::Left)); // the second: the document is right
        v.handle_key(&key(KeyCode::Down));
        typed(&mut v, "olhe os dados");
        v.handle_key(&key(KeyCode::Down));
        typed(&mut v, "sai na v2");
        v.handle_key(&key(KeyCode::Enter));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("no confirmation: {:?}", v.modal)
        };
        let said = lines.join("\n");
        assert!(said.contains("critique of plan.md of #1"), "{said}");
        assert!(said.contains("no decision → accept the risk"), "{said}");
        assert!(said.contains("no decision → document is right"), "{said}");
        assert!(said.contains("no label changes"), "{said}");
        let Op::Decide { number: 1, ask } = op else {
            panic!("{op:?}")
        };
        assert_eq!(ask.accept, [plan.findings[0].fingerprint.clone()]);
        assert_eq!(ask.correct, [plan.findings[1].fingerprint.clone()]);
        assert_eq!(ask.guidance, Some(Some("olhe os dados".into())));
        assert_eq!(ask.note.as_deref(), Some("sai na v2"));
        assert_eq!(ask.kind, Some(Kind::Plan));
        // the ask is one the pure plan takes
        assert!(decide::plan(1, &comments, ask).unwrap().changed());
    }

    #[test]
    fn a_repair_offers_every_stage_and_asks_why() {
        let mut v = view();
        on_item(&mut v, Screen::Board, 2);
        v.handle_key(&key(KeyCode::Char('M')));
        let Some(Modal::Pick { options, .. }) = &v.modal else {
            panic!()
        };
        // every stage but its own, earlier ones included
        assert_eq!(options.len(), STAGE_ORDER.len() - 1);
        assert_eq!(options[0], STAGE_BACKLOG);
        v.handle_key(&key(KeyCode::Enter));
        assert!(v.text_entry_active());
        // an empty reason is not accepted
        assert!(matches!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Notice(_)
        ));
        typed(&mut v, "corrida");
        v.handle_key(&key(KeyCode::Enter));
        assert_eq!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Run(Op::Repair {
                number: 2,
                stage: STAGE_BACKLOG.into(),
                reason: "corrida".into()
            })
        );
    }

    #[test]
    fn triage_is_for_a_bug_and_each_outcome_is_confirmed() {
        let mut v = view();
        on_item(&mut v, Screen::Board, 1);
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('t'))),
            Outcome::Notice(_)
        ));
        on_item(&mut v, Screen::Bugs, 4);
        // accept, reclassified as P1
        v.handle_key(&key(KeyCode::Char('t')));
        v.handle_key(&key(KeyCode::Down));
        v.handle_key(&key(KeyCode::Down));
        v.handle_key(&key(KeyCode::Enter));
        assert_eq!(
            v.handle_key(&key(KeyCode::Char('y'))),
            Outcome::Run(Op::Triage {
                action: "accept",
                number: 4,
                severity: Some("P1".into()),
                reason: None,
                of: None
            })
        );
        // reject needs its reason
        v.handle_key(&key(KeyCode::Char('R')));
        typed(&mut v, "esperado");
        v.handle_key(&key(KeyCode::Enter));
        assert_eq!(
            v.handle_key(&key(KeyCode::Char('y'))),
            Outcome::Run(Op::Triage {
                action: "reject",
                number: 4,
                severity: None,
                reason: Some("esperado".into()),
                of: None
            })
        );
        // a duplicate needs another issue's number
        v.handle_key(&key(KeyCode::Char('D')));
        typed(&mut v, "4");
        assert!(matches!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Notice(_)
        ));
        v.handle_key(&key(KeyCode::Backspace));
        typed(&mut v, "#17");
        v.handle_key(&key(KeyCode::Enter));
        assert_eq!(
            v.handle_key(&key(KeyCode::Enter)),
            Outcome::Run(Op::Triage {
                action: "duplicate",
                number: 4,
                severity: None,
                reason: None,
                of: Some(17)
            })
        );
    }

    #[test]
    fn a_new_item_starts_under_the_selected_one() {
        let mut v = view();
        on_item(&mut v, Screen::Board, 1);
        v.handle_key(&key(KeyCode::Char('n')));
        let Some(Modal::New(form)) = &v.modal else {
            panic!()
        };
        // under a Feature, a Story, with the Feature as its parent
        assert_eq!(ItemType::ALL[form.item_type], ItemType::Story);
        assert_eq!(form.parent, "1");
        assert!(v.text_entry_active());
        // letters are the title, verbs included
        typed(&mut v, "mover item");
        // an empty title was refused before: here it is typed, so Enter confirms
        v.handle_key(&key(KeyCode::Enter));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("{:?}", v.modal)
        };
        assert!(lines[0].contains("Story «mover item»"));
        assert!(lines.iter().any(|l| l.contains("sub-issue of #1")));
        assert!(
            matches!(op, Op::New(n) if n.parent == Some(1) && n.item_type == Some(ItemType::Story))
        );
        // Esc leaves without writing
        assert_eq!(v.handle_key(&key(KeyCode::Esc)), Outcome::None);
        assert!(v.modal.is_none());
    }

    #[test]
    fn a_change_in_flight_holds_the_next_one() {
        let mut v = view();
        on_item(&mut v, Screen::Board, 1);
        v.busy = Some("moving #1".into());
        assert!(
            matches!(v.handle_key(&key(KeyCode::Char('m'))), Outcome::Notice(t) if t.contains("moving #1"))
        );
        assert!(v.modal.is_none());
        v.busy = None;
        // nothing to catch up in the fixture
        assert!(matches!(
            v.handle_key(&key(KeyCode::Char('A'))),
            Outcome::Notice(_)
        ));
    }
    #[test]
    fn the_decomposition_screen_follows_the_draft() {
        use crate::project::{Doc, DocState};
        let mut s = snapshot::build(&fixture::raw(), &fixture::cfg(), 1);
        let doc = |state| Doc {
            state,
            path: String::new(),
            pr: None,
            branch: None,
        };
        let names = |s: &Snapshot| -> Vec<(&'static str, Vec<u64>)> {
            decompose_groups(s)
                .into_iter()
                .filter(|(_, _, v)| !v.is_empty())
                .map(|(k, _, v)| (k, v.iter().map(|i| i.number).collect()))
                .collect()
        };
        // the fixture's Feature is approved and its draft is on a branch
        assert_eq!(names(&s), vec![("decompose:review", vec![1])]);
        s.items[0]
            .docs
            .insert("decomposition".into(), doc(DocState::Missing));
        assert_eq!(names(&s), vec![("decompose:draft", vec![1])]);
        s.items[0]
            .docs
            .insert("decomposition".into(), doc(DocState::Base));
        assert_eq!(names(&s), vec![("decompose:audit", vec![1])]);
        s.items[0].labels.push(LABEL_DECOMPOSE_READY.to_string());
        assert_eq!(names(&s), vec![("decompose:apply", vec![1])]);
        s.items[0].labels.push(LABEL_CRITIQUE_FAILED.to_string());
        assert_eq!(names(&s), vec![("decompose:failed", vec![1])]);
        // once applied it is no longer here
        s.items[0].labels.push(LABEL_DECOMPOSED.to_string());
        assert!(names(&s).is_empty());

        // `r` on a reviewed draft asks before it creates anything
        let mut v = view();
        let it = &mut v.snap.as_mut().unwrap().items[0];
        it.labels.push(LABEL_DECOMPOSE_READY.to_string());
        for d in ["spec", "plan", "decomposition"] {
            it.docs.insert(d.into(), doc(DocState::Base));
        }
        on_item(&mut v, Screen::Decompose, 1);
        v.handle_key(&key(KeyCode::Char('r')));
        let Some(Modal::Confirm { lines, op }) = &v.modal else {
            panic!("{:?}", v.modal)
        };
        assert!(
            lines
                .iter()
                .any(|l| l.contains("your approval of the draft")),
            "{lines:?}"
        );
        assert_eq!(
            op,
            &Op::RunStep {
                number: 1,
                apply: true
            }
        );
    }
}
