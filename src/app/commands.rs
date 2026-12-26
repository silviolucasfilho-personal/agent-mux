//! Context-sensitive application actions. The menu and key dispatch use
//! the same availability checks, including after the selection changes.
use super::{App, Focus, Mode, Notice};
use crate::keymap::{ACTIONS, ActionDef, ActionId, ActionTheme};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    Enabled,
    Disabled(String),
}
impl Availability {
    pub fn enabled(&self) -> bool {
        matches!(self, Self::Enabled)
    }
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Enabled => None,
            Self::Disabled(s) => Some(s),
        }
    }
}

impl App {
    pub fn command_availability(&self, id: ActionId) -> Availability {
        use super::agents_list::AgentKind;
        use super::runs_view::RunRef;
        use ActionId::*;
        let main_list = self.list_focused();
        let row = main_list.then(|| self.agent_row()).flatten();
        let session = self.sessions.get(self.selected);
        let editor = matches!(self.mode, Mode::AgentEditor(_) | Mode::Markdown(_));
        let editor_library = matches!(&self.mode, Mode::AgentEditor(st) if st.tasks.is_some() || matches!(st.body, super::agent_editor::Body::Flow(_)));
        let runs_item = match &self.mode {
            Mode::RunsView(st) => st.selected_item(),
            _ => None,
        };
        let config_item = matches!(&self.mode, Mode::ConfigView(v) if v.selected_asset().is_some());
        let skills_package =
            matches!(&self.mode, Mode::SkillsView(v) if v.selected_package().is_some());
        let workspace_node = match &self.mode {
            Mode::Workspaces(v) => v.selected_node(),
            _ => None,
        };
        let in_swarm = matches!(self.mode, Mode::Swarm(_));
        // the Project screens answer their own verbs: a key that does not
        // apply to the row says why there
        let in_project = matches!(self.mode, Mode::Project(_));
        // the Factory: the item under the cursor, or the brain row
        let factory = match &self.mode {
            Mode::Factory(v) => Some(v),
            _ => None,
        };
        let factory_item = factory.and_then(|v| v.selected_item());
        // the Library: the row under the cursor, and the item it is or
        // was launched from
        let library = match &self.mode {
            Mode::Library(st) => Some((self.library_row(st), self.library_item(st))),
            _ => None,
        };
        let library_item = library.as_ref().is_some_and(|(_, item)| item.is_some());
        let library_session = library.as_ref().and_then(|(row, _)| {
            row.as_ref()
                .and_then(|r| self.library_session_index(r))
                .and_then(|i| self.sessions.get(i))
                .map(|s| matches!(s.status(Instant::now()), crate::status::Status::Exited(_)))
        });
        let run_screen = match &self.mode {
            Mode::Run(st) => Some(st),
            _ => None,
        };
        let supported = match id {
            Langfuse | OpenLangfuseWeb => {
                if self.resolved_langfuse().is_some() {
                    return Availability::Enabled;
                } else {
                    return Availability::Disabled("Langfuse credentials not configured".into());
                }
            }
            SubmitDialog => {
                matches!(self.mode, Mode::NewSession(_) | Mode::WorkflowDialog(_))
                    || matches!(&self.mode, Mode::Swarm(v) if v.modal.is_some())
            }
            Commands | Help | FocusAgents | TestShortcuts | Quit | Runs | Skills
            | Configuration | Memory | Workspaces | NewRepo | Library | Factory | Project
            | Swarm | Inbox | History => true,
            ReturnToSession => self.return_session_id().is_some(),
            PrevSession | NextSession => session.is_some(),
            CloseAllSessions => !self.sessions.is_empty(),
            Restart => true,
            ToggleSidebar => matches!(self.mode, Mode::Main | Mode::TraceBrowser(_)),
            SidebarWider | SidebarNarrower | SidebarReset => self.sidebar_shown(),
            HistoryTaller | HistoryShorter | HistoryReset => self.history_shown(),
            Traces => true,
            SetVerdict => matches!(&self.mode, Mode::TraceBrowser(b) if !b.turns.is_empty()),
            FindNext | FindPrev => {
                matches!(&self.mode, Mode::TraceBrowser(b) if b.zoomed && b.find.is_some())
            }
            FilterClaude | FilterCodex | FilterAntigravity | FilterOpenCode | FilterGrok
            | FilterPi | FilterMuse | FilterCursor => {
                matches!(self.mode, Mode::SkillsView(_))
            }
            Save => {
                editor || runs_item.is_some_and(|i| i.run.is_flow()) || workspace_node.is_some()
            }
            New => {
                main_list
                    || library.is_some()
                    || matches!(self.mode, Mode::ConfigView(_))
                    || editor_library
                    || workspace_node.is_some()
                    || in_swarm
                    || factory.is_some()
                    || matches!(self.mode, Mode::Project(_))
            }
            Edit => {
                in_project
                    || matches!(
                        row,
                        Some(AgentKind::Persona(_) | AgentKind::Loop(_) | AgentKind::Flow(_))
                    )
                    || (main_list
                        && self.sidebar_section == super::SidebarSection::Loops
                        && self.selected_loop().is_some())
                    || (main_list
                        && self.sidebar_section == super::SidebarSection::Workflows
                        && self.selected_workflow_entry().is_some())
                    || config_item
                    || skills_package
                    || runs_item.is_some()
                    || run_screen.is_some()
                    || matches!(self.mode, Mode::Markdown(_) | Mode::AgentEditor(_))
                    || library_item
                    || workspace_node.is_some_and(|n| n.customization.primary_doc.is_some())
                    || factory.is_some_and(|v| {
                        matches!(v.selected_row(), Some(super::factory::Row::Brain))
                    })
            }
            Delete => {
                in_project
                    || matches!(row, Some(AgentKind::Loop(_)))
                    || (main_list
                        && self.sidebar_section == super::SidebarSection::Loops
                        && self.selected_loop().is_some())
                    || matches!(&row, Some(AgentKind::Run(k)) if k.starts_with("swarm:"))
                    || (main_list
                        && self.sidebar_section == super::SidebarSection::Workflows
                        && matches!(
                            self.selected_workflow_row(),
                            Some(super::workflows::WorkflowRow::Planned(_))
                        ))
                    || (matches!(row, Some(AgentKind::Session(_)))
                        && session.is_some_and(|s| {
                            matches!(s.status(Instant::now()), crate::status::Status::Exited(_))
                        }))
                    || runs_item.is_some_and(|i| matches!(i.run, RunRef::Inbox(_)))
                    || matches!(self.mode, Mode::Inbox(_))
                    || editor_library
                    || in_swarm
                    // a session's row (ended: removed; going: stopped
                    // first) and a scheduled agent
                    || library_session.is_some()
                    || matches!(
                        &library,
                        Some((Some(super::library::Row::Loop(_)), _))
                    )
            }
            Run => {
                in_project
                    || matches!(
                        row,
                        Some(
                            AgentKind::Persona(_)
                                | AgentKind::Loop(_)
                                | AgentKind::Flow(_)
                                | AgentKind::Skill(_)
                        )
                    )
                    || (matches!(row, Some(AgentKind::Session(_)))
                        && session.is_some_and(|s| {
                            matches!(s.status(Instant::now()), crate::status::Status::Exited(_))
                        }))
                    || (main_list
                        && self.sidebar_section == super::SidebarSection::History
                        && !self.history_sessions.is_empty())
                    || (main_list
                        && self.sidebar_section == super::SidebarSection::Loops
                        && self.selected_loop().is_some())
                    || (main_list
                        && self.sidebar_section == super::SidebarSection::Workflows
                        && self.selected_workflow_entry().is_some())
                    || matches!(self.mode, Mode::AgentEditor(_))
                    || library_item
                    || runs_item.is_some()
                    || run_screen.is_some_and(|s| s.data.stored.is_some())
                    || skills_package
                    || workspace_node.is_some()
                    || in_swarm
                    || factory_item.is_some_and(|it| {
                        it.state.may_retry() || it.state == crate::factory::State::Running
                    })
                    || matches!(&self.mode, Mode::TraceBrowser(b) if !b.sessions.is_empty())
                    || matches!(&self.mode, Mode::SessionHistory(h) if !h.sessions.is_empty())
            }
            Stop => {
                in_project
                    || (matches!(row, Some(AgentKind::Session(_)))
                        && session.is_some_and(|s| {
                            !matches!(s.status(Instant::now()), crate::status::Status::Exited(_))
                        }))
                    || matches!(row, Some(AgentKind::Flow(_)))
                    || runs_item.is_some_and(|i| {
                        matches!(i.run, RunRef::LoopLive { .. } | RunRef::FlowLive(_))
                    })
                    || run_screen.is_some_and(|s| s.data.live)
                    || in_swarm
                    || library_session == Some(false)
                    || factory_item.is_some_and(|it| {
                        !matches!(
                            it.state,
                            crate::factory::State::Delivered
                                | crate::factory::State::Answered
                                | crate::factory::State::Cancelled
                        )
                    })
            }
            Reload => matches!(
                self.mode,
                Mode::ConfigView(_)
                    | Mode::SkillsView(_)
                    | Mode::RunsView(_)
                    | Mode::Run(_)
                    | Mode::SessionRun(_)
                    | Mode::Markdown(_)
                    | Mode::Memory(_)
                    | Mode::Workspaces(_)
                    | Mode::Factory(_)
                    | Mode::Project(_)
                    | Mode::Swarm(_)
                    | Mode::Library(_)
                    | Mode::Langfuse(_)
            ),
            Restore => {
                in_project
                    || editor_library
                    || config_item
                    || matches!(&self.mode, Mode::AgentEditor(st) if matches!(&st.body, super::agent_editor::Body::Persona(p) if p.copy_of_builtin))
            }
            Editor => {
                editor
                    || config_item
                    || matches!(self.mode, Mode::TraceBrowser(_))
                    || runs_item.is_some_and(|i| {
                        matches!(i.run, RunRef::Inbox(super::inbox::InboxItem::Plan { .. }))
                    })
            }
        };
        if self.confirmation_active() && !matches!(id, Commands | Help | TestShortcuts) {
            return Availability::Disabled("Finish the pending confirmation first".into());
        }
        if self.text_entry_active()
            && !matches!(id, Save | Editor | SubmitDialog)
            && ACTIONS
                .iter()
                .find(|a| a.id == id)
                .is_some_and(|a| matches!(a.scope, crate::keymap::ActionScope::Local))
        {
            return Availability::Disabled("Finish editing the field first".into());
        }
        if supported {
            Availability::Enabled
        } else {
            Availability::Disabled(
                match id {
                    ReturnToSession | PrevSession | NextSession | CloseAllSessions => {
                        "No session available"
                    }
                    ToggleSidebar => "This screen has no sidebar control",
                    SidebarWider | SidebarNarrower | SidebarReset => "This screen shows no sidebar",
                    HistoryTaller | HistoryShorter | HistoryReset => {
                        "This screen shows no History panel"
                    }
                    Edit if in_swarm => "Changes to the plan are said to the coordinator",
                    _ => "Unavailable for this screen or selection",
                }
                .into(),
            )
        }
    }

    pub fn execute_command(&mut self, id: ActionId, now: Instant) {
        if let Availability::Disabled(reason) = self.command_availability(id) {
            self.notice = Some(Notice::info(reason));
            return;
        }
        use ActionId::*;
        match id {
            FocusAgents => {
                // on the Swarm screen, the focus key takes the keyboard back
                // from the pane to the swarm tree
                if let Mode::Swarm(v) = &mut self.mode
                    && v.pane_focused
                {
                    v.pane_focused = false;
                    return;
                }
                // in the Library, from a session's terminal to the tree
                if let Mode::Library(v) = &mut self.mode
                    && v.pane_focused
                {
                    v.pane_focused = false;
                    return;
                }
                // and on a session's run screen, from its terminal to its tree
                if let Mode::SessionRun(v) = &mut self.mode
                    && v.pane_focused
                {
                    v.pane_focused = false;
                    return;
                }
                self.request_navigation(NavigationTarget::Agents, now)
            }
            ReturnToSession => {
                if let Some(id) = self.return_session_id() {
                    self.request_navigation(NavigationTarget::Session(id), now);
                }
            }
            ToggleSidebar => {
                if let Mode::TraceBrowser(b) = &mut self.mode {
                    b.with_sidebar = !b.with_sidebar;
                } else {
                    self.toggle_sidebar();
                }
            }
            SidebarWider => self.resize_sidebar(super::SIDEBAR_STEP),
            SidebarNarrower => self.resize_sidebar(-super::SIDEBAR_STEP),
            SidebarReset => self.reset_sidebar_width(),
            HistoryTaller => self.resize_history(super::HISTORY_STEP),
            HistoryShorter => self.resize_history(-super::HISTORY_STEP),
            HistoryReset => self.reset_history_height(),
            Traces => self.request_navigation(NavigationTarget::Traces, now),
            Runs => self.request_navigation(NavigationTarget::Runs, now),
            PrevSession => self.select_adjacent_session(-1),
            NextSession => self.select_adjacent_session(1),
            Quit => self.request_navigation(NavigationTarget::Quit, now),
            CloseAllSessions => self.mode = Mode::ConfirmCloseAll,
            Restart => self.request_restart(),
            SubmitDialog => {
                self.handle_key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL), now)
            }
            Skills => self.request_navigation(NavigationTarget::Skills, now),
            Configuration => self.request_navigation(NavigationTarget::Configuration, now),
            Memory => self.request_navigation(NavigationTarget::Memory, now),
            Workspaces => self.request_navigation(NavigationTarget::Workspaces, now),
            NewRepo => self.request_navigation(NavigationTarget::NewRepo, now),
            Library => self.request_navigation(NavigationTarget::Library, now),
            Factory => self.request_navigation(NavigationTarget::Factory, now),
            Project => self.request_navigation(NavigationTarget::Project, now),
            Swarm => self.request_navigation(NavigationTarget::Swarm, now),
            Inbox => self.request_navigation(NavigationTarget::Inbox, now),
            History => self.request_navigation(NavigationTarget::History, now),
            Langfuse => self.request_navigation(NavigationTarget::Langfuse, now),
            OpenLangfuseWeb => self.request_navigation(NavigationTarget::LangfuseWeb, now),
            FilterClaude | FilterCodex | FilterAntigravity | FilterOpenCode | FilterGrok
            | FilterPi | FilterMuse | FilterCursor => {
                if let Mode::SkillsView(v) = &mut self.mode {
                    v.toggle_filter(match id {
                        FilterClaude => crate::harness::Harness::Claude,
                        FilterCodex => crate::harness::Harness::Codex,
                        FilterOpenCode => crate::harness::Harness::OpenCode,
                        FilterGrok => crate::harness::Harness::Grok,
                        FilterPi => crate::harness::Harness::Pi,
                        FilterMuse => crate::harness::Harness::Muse,
                        FilterCursor => crate::harness::Harness::Cursor,
                        _ => crate::harness::Harness::Antigravity,
                    });
                }
            }
            FindNext | FindPrev => {
                if let Mode::TraceBrowser(b) = &mut self.mode {
                    b.find_next(id == FindNext);
                }
            }
            SetVerdict => {
                if let Mode::TraceBrowser(b) = &mut self.mode {
                    let result = b.cycle_score();
                    self.notice = Some(match result {
                        Ok(s) => Notice::info(s),
                        Err(e) => Notice::error(e),
                    });
                }
            }
            Delete
                if self.list_focused()
                    && matches!(
                        self.agent_row(),
                        Some(super::agents_list::AgentKind::Session(_))
                    ) =>
            {
                if let Some(session) = self.sessions.get(self.selected) {
                    self.command_overlay = Some(Overlay::DeleteSession(session.id));
                }
            }
            Commands => self.command_overlay = Some(Overlay::Commands(CommandMenu::default())),
            Help => self.command_overlay = Some(Overlay::Help(0)),
            TestShortcuts => {
                self.shortcut_probe = Some(super::shortcut_probe::ShortcutProbe::default())
            }
            Save if matches!(&self.mode, Mode::RunsView(st) if st.save_name.is_some()) => {
                self.command_dispatching = true;
                self.handle_key(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), now);
                self.command_dispatching = false;
            }
            _ => {
                if let Some(c) = ACTIONS.iter().find(|a| a.id == id).and_then(|a| a.key) {
                    if id == Save
                        && let Mode::Markdown(view) = &mut self.mode
                    {
                        view.save();
                        return;
                    }
                    let modifiers = if matches!(id, Reload | Editor)
                        || (id == Save && matches!(self.mode, Mode::AgentEditor(_)))
                    {
                        KeyModifiers::CONTROL
                    } else {
                        KeyModifiers::NONE
                    };
                    self.command_dispatching = true;
                    self.handle_key(&KeyEvent::new(KeyCode::Char(c), modifiers), now);
                    self.command_dispatching = false;
                }
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct CommandMenu {
    pub query: String,
    pub selected: usize,
}
#[derive(Debug)]
pub enum Overlay {
    Commands(CommandMenu),
    Help(usize),
    DeleteSession(usize),
    /// `d` on a swarm group in the Agents sidebar: the swarm's id and the
    /// confirmation's text (the Swarm screen's).
    DeleteSwarm {
        swarm_id: String,
        question: String,
    },
    Navigation(NavigationTarget),
}

#[derive(Debug, Clone, Copy)]
pub enum NavigationTarget {
    Agents,
    Session(usize),
    Runs,
    Traces,
    Quit,
    Skills,
    Configuration,
    Memory,
    Workspaces,
    NewRepo,
    Library,
    Factory,
    Project,
    Swarm,
    Inbox,
    History,
    Langfuse,
    LangfuseWeb,
}

/// One theme's commands in the Commands overlay: only the matches, in
/// registration order.
#[derive(Debug, Clone)]
pub struct CommandSection {
    pub theme: ActionTheme,
    pub actions: Vec<&'static ActionDef>,
}

/// Group commands into the overlay's sections in `ActionTheme::ALL` order,
/// dropping themes with no match so a search hides empty sections.
pub fn group_commands(actions: &[&'static ActionDef]) -> Vec<CommandSection> {
    ActionTheme::ALL
        .iter()
        .filter_map(|theme| {
            let actions: Vec<&'static ActionDef> = actions
                .iter()
                .copied()
                .filter(|a| a.theme == *theme)
                .collect();
            (!actions.is_empty()).then_some(CommandSection {
                theme: *theme,
                actions,
            })
        })
        .collect()
}

/// The Help overlay's three unthemed intro lines, above the sections.
pub const HELP_INTRO: [&str; 3] = [
    "F1 Commands · Esc back · Tab next control · 1–9 numbered tabs",
    "Session pane: ordinary keys go to the harness",
    "Use Test shortcuts to verify modifier bindings in this terminal",
];

/// One row of the Help overlay. Help is a reader, not a picker: the cursor
/// scrolls these rows, so a header or an intro line may sit under it.
#[derive(Debug, Clone, Copy)]
pub enum HelpRow {
    Intro(&'static str),
    Header(ActionTheme),
    Action(&'static ActionDef),
}

/// Every Help row, in drawing order: the intro lines, then the same themed
/// sections the Commands overlay uses (`group_commands`, `ActionTheme::ALL`
/// order). The renderer and the scroll bounds both read this.
pub fn help_rows() -> Vec<HelpRow> {
    let actions: Vec<&'static ActionDef> = ACTIONS.iter().collect();
    let mut rows: Vec<HelpRow> = HELP_INTRO.iter().copied().map(HelpRow::Intro).collect();
    for section in group_commands(&actions) {
        rows.push(HelpRow::Header(section.theme));
        rows.extend(section.actions.into_iter().map(HelpRow::Action));
    }
    rows
}

/// Number of rows Help scrolls, derived from [`help_rows`].
pub fn help_row_count() -> usize {
    help_rows().len()
}

impl App {
    /// Commands matching the query, in the order the overlay draws them:
    /// grouped by theme (`ActionTheme::ALL`), registration order within a
    /// theme. Selection indexes this list, so arrows and Enter follow the
    /// visible sections.
    pub fn filtered_commands(&self) -> Vec<&'static ActionDef> {
        let query = match &self.command_overlay {
            Some(Overlay::Commands(m)) => m.query.to_lowercase(),
            _ => String::new(),
        };
        let mut ordered = Vec::with_capacity(ACTIONS.len());
        for theme in ActionTheme::ALL {
            ordered.extend(ACTIONS.iter().filter(|a| {
                a.theme == *theme
                    && query.split_whitespace().all(|word| {
                        a.label.to_lowercase().contains(word) || a.keywords.contains(word)
                    })
            }));
        }
        ordered
    }

    /// Global overlay entry runs before text/search handlers. Underlying
    /// mode and buffers are never replaced to display help or Commands.
    pub fn handle_command_overlay(&mut self, key: &KeyEvent, now: Instant) -> bool {
        if self.command_overlay.is_some() {
            let items = self.filtered_commands();
            let mut execute = None;
            let mut close = false;
            match &mut self.command_overlay {
                Some(Overlay::Commands(m)) => match key.code {
                    KeyCode::Esc | KeyCode::F(1) => close = true,
                    KeyCode::Up => m.selected = m.selected.saturating_sub(1),
                    KeyCode::Down => {
                        m.selected = (m.selected + 1).min(items.len().saturating_sub(1))
                    }
                    KeyCode::Enter => execute = items.get(m.selected).map(|a| a.id),
                    KeyCode::Backspace => {
                        m.query.pop();
                        m.selected = 0;
                    }
                    KeyCode::Char(c)
                        if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
                    {
                        m.query.push(c);
                        m.selected = 0;
                    }
                    _ => {}
                },
                Some(Overlay::Help(selected)) => {
                    // Help scrolls every row it draws (intro lines, theme
                    // headers and actions); `help_row_count` is the one place
                    // that count lives, so End and PageDown can reach the
                    // last row and never go past it.
                    let last = help_row_count().saturating_sub(1);
                    match key.code {
                        KeyCode::Esc | KeyCode::Char('q' | '?') => close = true,
                        KeyCode::Up => *selected = selected.saturating_sub(1),
                        KeyCode::Down => *selected = (*selected + 1).min(last),
                        KeyCode::Home => *selected = 0,
                        KeyCode::End => *selected = last,
                        KeyCode::PageDown => *selected = (*selected + 10).min(last),
                        KeyCode::PageUp => *selected = selected.saturating_sub(10),
                        KeyCode::F(1) => {
                            self.command_overlay = Some(Overlay::Commands(CommandMenu::default()))
                        }
                        _ => {}
                    }
                }
                Some(Overlay::DeleteSession(id)) => {
                    if key.code == KeyCode::Char('y') && key.modifiers.is_empty() {
                        let id = *id;
                        self.command_overlay = None;
                        if let Some(index) = self.session_index(id) {
                            self.selected = index;
                            self.apply(super::Action::RemoveSelected, key, now);
                        }
                    } else if matches!(key.code, KeyCode::Esc | KeyCode::Char('n')) {
                        close = true;
                    }
                }
                Some(Overlay::DeleteSwarm { swarm_id, .. }) => {
                    if key.code == KeyCode::Char('y') && key.modifiers.is_empty() {
                        let id = swarm_id.clone();
                        self.command_overlay = None;
                        self.delete_swarm_from_sidebar(&id);
                    } else {
                        self.notice = Some(Notice::info("Not done."));
                        close = true;
                    }
                }
                Some(Overlay::Navigation(target)) => {
                    if key.code == KeyCode::Char('y') && key.modifiers.is_empty() {
                        let target = *target;
                        self.command_overlay = None;
                        self.finish_navigation(target, now);
                    } else if matches!(key.code, KeyCode::Esc | KeyCode::Char('n')) {
                        close = true;
                    }
                }
                None => {}
            }
            if close {
                self.command_overlay = None;
            }
            if let Some(id) = execute {
                if self.command_availability(id).enabled() {
                    self.command_overlay = None;
                    self.execute_command(id, now);
                } else {
                    self.notice = Some(Notice::info("This command is unavailable"));
                }
            }
            return true;
        }
        if let Some(id) = super::shortcut_probe::shortcut_action(key) {
            self.shortcuts.observe(id, *key);
            if id == ActionId::Traces && matches!(self.mode, Mode::TraceBrowser(_)) {
                self.request_navigation(
                    self.return_session_id()
                        .map(NavigationTarget::Session)
                        .unwrap_or(NavigationTarget::Agents),
                    now,
                );
            } else {
                self.execute_command(id, now);
            }
            return true;
        }
        false
    }
}

impl App {
    pub fn command_label(&self, id: ActionId) -> Option<String> {
        if !self.command_availability(id).enabled() {
            return None;
        }
        if let Some(label) = self.shortcuts.preferred_label(id) {
            return Some(label);
        }
        if id == ActionId::Commands {
            return Some("F1".into());
        }
        if id == ActionId::CloseAllSessions {
            return (matches!(self.mode, Mode::Main) && self.focus != Focus::Pane)
                .then(|| "Q".into());
        }
        self.local_key_label(id)
    }

    /// The key a local action answers to on this screen.
    fn local_key_label(&self, id: ActionId) -> Option<String> {
        ACTIONS
            .iter()
            .find(|a| a.id == id)
            .and_then(|a| a.key)
            .map(|c| {
                if matches!(id, ActionId::Reload | ActionId::Editor)
                    || (id == ActionId::Save
                        && matches!(self.mode, Mode::AgentEditor(_) | Mode::Markdown(_)))
                {
                    format!("Ctrl+{}", c.to_ascii_uppercase())
                } else {
                    c.to_string()
                }
            })
    }

    /// The shortcut the Commands menu shows beside `id`, available or
    /// not, and whether it is known to reach agent-mux here: observed by
    /// Test shortcuts, a function key or a plain key. A modifier chord
    /// not yet observed is a candidate (`false`): the terminal may keep it.
    pub fn command_shortcut(&self, id: ActionId) -> Option<(String, bool)> {
        if let Some(label) = self.shortcuts.preferred_label(id) {
            return Some((label, true));
        }
        if let Some(s) = crate::app::shortcut_probe::default_shortcut(id) {
            return Some((s.to_string(), s.starts_with('F')));
        }
        self.local_key_label(id).map(|l| (l, true))
    }
}

impl App {
    fn return_session_id(&self) -> Option<usize> {
        self.command_origin
            .filter(|id| self.sessions.iter().any(|s| s.id == *id))
            .or_else(|| self.sessions.get(self.selected).map(|s| s.id))
    }
    pub fn editor_dirty(&self) -> bool {
        match &self.mode {
            Mode::AgentEditor(st) => {
                st.dirty
                    || match &st.body {
                        super::agent_editor::Body::Flow(f) => {
                            f.dirty || f.edit.is_some() || f.overlay.is_some()
                        }
                        _ => {
                            st.editing
                                || st.tasks.as_ref().is_some_and(|t| {
                                    t.dirty() || t.edit.is_some() || t.overlay.is_some()
                                })
                        }
                    }
            }
            Mode::Markdown(v) => v.dirty(),
            _ => false,
        }
    }
    pub fn request_navigation(&mut self, target: NavigationTarget, now: Instant) {
        if matches!(self.mode, Mode::Main) {
            self.command_origin = self.sessions.get(self.selected).map(|s| s.id);
        }
        if self.editor_dirty() {
            self.command_overlay = Some(Overlay::Navigation(target));
        } else {
            self.finish_navigation(target, now);
        }
    }
    fn finish_navigation(&mut self, target: NavigationTarget, _now: Instant) {
        self.search = None;
        // going somewhere by name: the Library does not come back after it
        self.library_return = None;
        match target {
            NavigationTarget::Agents => {
                self.mode = Mode::Main;
                self.sidebar_hidden = false;
                self.focus = Focus::List;
                self.recompute_pane_size();
            }
            NavigationTarget::Session(id) => {
                if let Some(index) = self
                    .session_index(id)
                    .or_else(|| self.sessions.get(self.selected).map(|_| self.selected))
                {
                    // where its row is: Agents, or the Library for a
                    // session a skill or a persona launched
                    self.reveal_session(index);
                } else {
                    self.notice = Some(Notice::info("No session available"));
                }
            }
            NavigationTarget::Runs => self.open_runs_view(),
            NavigationTarget::Traces => self.open_trace_browser(),
            NavigationTarget::Quit => self.quit_from_chord(),
            NavigationTarget::Skills => self.open_skills_view(),
            NavigationTarget::Configuration => self.open_config_view(),
            NavigationTarget::Memory => self.open_memory_view(),
            NavigationTarget::Workspaces => self.open_workspaces_view(),
            NavigationTarget::NewRepo => self.open_new_repo_form(),
            NavigationTarget::Library => self.open_library(super::library::Section::Flows),
            NavigationTarget::Factory => self.open_factory(),
            NavigationTarget::Project => self.open_project(),
            NavigationTarget::Swarm => self.open_swarm_view(),
            NavigationTarget::Inbox => self.open_inbox(),
            NavigationTarget::Langfuse => self.open_langfuse_view(),
            NavigationTarget::LangfuseWeb => self.open_langfuse_web(),
            NavigationTarget::History => self.apply(
                super::Action::OpenSessionHistory,
                &KeyEvent::new(KeyCode::Null, KeyModifiers::NONE),
                _now,
            ),
        }
    }
}

impl App {
    pub fn keyboard_focus_short(&self) -> &'static str {
        match &self.mode {
            Mode::Main if self.focus == Focus::List => "Agents",
            Mode::Main => "Session",
            Mode::AgentEditor(_) => "Editor",
            Mode::RunsView(_) => "Runs",
            Mode::Run(_) => "Run",
            Mode::SessionRun(_) => "Session run",
            Mode::TraceBrowser(_) => "Traces",
            Mode::SkillsView(_) => "Skills",
            Mode::ConfigView(_) => "Configuration",
            Mode::Markdown(_) => "Markdown",
            Mode::Memory(_) => "Memory",
            Mode::Workspaces(_) => "Workspaces",
            Mode::Swarm(_) => "Swarm",
            Mode::Library(_) => "Library",
            Mode::Factory(_) => "Factory",
            Mode::Project(_) => "Project",
            Mode::Langfuse(_) => "Langfuse",
            _ => "Dialog",
        }
    }
    pub fn keyboard_focus_label(&self) -> String {
        match &self.mode {
            Mode::Main if self.focus == Focus::Pane => self
                .sessions
                .get(self.selected)
                .map(|s| format!("Session • Keyboard goes to {}", s.profile.name))
                .unwrap_or_else(|| "Session • No session available".into()),
            Mode::Library(st) if st.pane_focused => self
                .sessions
                .get(self.selected)
                .map(|s| format!("Library • Keyboard goes to {}", s.profile.name))
                .unwrap_or_else(|| "Library • Keyboard focus".into()),
            Mode::AgentEditor(st) if st.editing => format!(
                "Editing {} • Keyboard focus",
                st.current().map(|f| f.label()).unwrap_or("field")
            ),
            Mode::RunsView(st) => format!(
                "Runs {} • Keyboard focus",
                if st.detail_focused { "detail" } else { "list" }
            ),
            Mode::Run(st) => format!(
                "Run {} • Keyboard focus",
                if st.focus == super::run_screen::Focus::Pane {
                    "pane"
                } else {
                    "tree"
                }
            ),
            _ => format!("{} • Keyboard focus", self.keyboard_focus_short()),
        }
    }
    pub fn local_hints(&self) -> String {
        ACTIONS
            .iter()
            .filter_map(|a| {
                let key = a.key?;
                self.command_availability(a.id).enabled().then(|| {
                    let label = self.command_label(a.id).unwrap_or_else(|| key.to_string());
                    format!(" [{label}] {}", a.label)
                })
            })
            .take(4)
            .collect::<String>()
    }
}

impl App {
    pub fn text_entry_active(&self) -> bool {
        if self.search.is_some() {
            return true;
        }
        match &self.mode {
            Mode::NewSession(_) | Mode::WorkflowDialog(_) | Mode::SkillLauncher(_) => true,
            Mode::AgentEditor(st) => {
                st.editing
                    || match &st.body {
                        super::agent_editor::Body::Flow(f) => {
                            f.edit.is_some() || f.overlay.is_some()
                        }
                        _ => st
                            .tasks
                            .as_ref()
                            .is_some_and(|t| t.edit.is_some() || t.overlay.is_some()),
                    }
            }
            Mode::Markdown(v) => v.pane == super::markdown_view::Pane::Edit,
            Mode::TraceBrowser(b) => b.search_input.is_some(),
            Mode::ConfigView(v) => matches!(v.pending, super::Pending::NewName { .. }),
            Mode::RunsView(v) => v.save_name.is_some(),
            Mode::Memory(v) => v.input.is_some(),
            Mode::Workspaces(v) => v.filtering || v.new_repo.is_some(),
            Mode::Factory(v) => v.text_entry_active(),
            Mode::Project(v) => v.text_entry_active(),
            Mode::Swarm(v) => v.text_entry_active(),
            Mode::SessionRun(v) => v.pane_focused,
            Mode::Library(v) => v.text_entry_active(),
            Mode::Langfuse(v) => v.text_entry_active(),
            _ => false,
        }
    }
    pub(super) fn confirmation_active(&self) -> bool {
        match &self.mode {
            Mode::Memory(v) => v.pending.is_some(),
            Mode::Swarm(v) => v.confirmation_active(),
            Mode::Library(v) => v.confirmation_active(),
            Mode::Factory(v) => v.confirmation_active(),
            Mode::Project(v) => v.confirmation_active(),
            Mode::ConfirmKill
            | Mode::ConfirmCloseAll
            | Mode::ConfirmRestart
            | Mode::ConfirmQuit
            | Mode::ConfirmRemoveLoop => true,
            Mode::AgentEditor(st) => {
                st.confirm_discard
                    || st.confirm_restore
                    || match &st.body {
                        super::agent_editor::Body::Flow(f) => matches!(
                            f.overlay,
                            Some(super::flow_builder::Overlay::Confirm { .. })
                        ),
                        _ => st.tasks.as_ref().is_some_and(|t| {
                            matches!(
                                t.overlay,
                                Some(super::loop_builder::Overlay::Confirm { .. })
                            )
                        }),
                    }
            }
            Mode::Markdown(v) => v.confirm_close,
            Mode::RunsView(v) => v.confirm_discard,
            Mode::Run(v) => v.confirm.is_some(),
            Mode::ConfigView(v) => {
                matches!(v.pending, super::Pending::Reset | super::Pending::Push)
            }
            _ => false,
        }
    }
    pub fn local_command(&self, key: &KeyEvent) -> Option<ActionId> {
        if self.text_entry_active()
            || self.confirmation_active()
            || (matches!(self.mode, Mode::Main) && self.focus == Focus::Pane)
        {
            return None;
        }
        if key
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            return None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        ACTIONS
            .iter()
            .find(|a| {
                a.key.is_some_and(|c| key.code == KeyCode::Char(c))
                    && ctrl == matches!(a.id, ActionId::Reload | ActionId::Editor)
            })
            .map(|a| a.id)
            .or_else(|| (ctrl && key.code == KeyCode::Char('s')).then_some(ActionId::Save))
    }
    pub fn handle_local_command(&mut self, key: &KeyEvent, now: Instant) -> bool {
        if self.command_dispatching {
            return false;
        }
        let Some(id) = self.local_command(key) else {
            return false;
        };
        self.execute_command(id, now);
        true
    }
}
