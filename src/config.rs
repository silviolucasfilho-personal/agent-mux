use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Profile {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub default_dir: Option<String>,
    /// Per-profile tracing overrides (`[profiles.tracing]` sub-table; the
    /// pre-SQLite `[profiles.langfuse]` name is accepted as an alias).
    #[serde(alias = "langfuse")]
    pub tracing: Option<ProfileTracing>,
    /// Default model for this profile's launches (`--model`). Unset
    /// passes no flag at all, leaving the CLI its own default. The launch
    /// dialog pre-fills from this and can override it per launch.
    pub model: Option<String>,
    /// Skip the CLI's approval prompts by default
    /// (`--dangerously-skip-permissions`, or `--yolo` on Codex).
    pub bypass_approvals: Option<bool>,
}

/// Global `[tracing]` table (alias: `[langfuse]`). All-optional so a
/// partial section parses; the real defaults live in `resolve_tracing`.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct TracingConfig {
    /// Default true: the store is local and needs no keys.
    pub enabled: Option<bool>,
    /// SQLite file; default `~/.agent-mux/traces.db` (or `$AGENT_MUX_TRACE_DB`).
    pub db_path: Option<String>,
    /// "full" (default) | "metadata"
    pub content_mode: Option<String>,
    pub user_id: Option<String>,
    pub release: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub environment: Option<String>,
    pub content_max_bytes: Option<usize>,
    #[serde(default)]
    pub redact_literals: Vec<String>,
    pub backfill_max_bytes: Option<u64>,
    pub poll_interval_ms: Option<u64>,
    pub flush_interval_ms: Option<u64>,
    pub shutdown_flush_ms: Option<u64>,
    /// 0 = keep forever.
    pub retention_days: Option<u32>,
    pub claude_dir: Option<String>,
    pub codex_dir: Option<String>,
    pub antigravity_dir: Option<String>,
    /// Muse Code's data directory (default `$XDG_DATA_HOME/muse` else `~/.local/share/muse`).
    pub muse_dir: Option<String>,
    /// Cursor's directory (default `~/.cursor`).
    pub cursor_dir: Option<String>,
    /// OpenCode's session database (default
    /// `~/.local/share/opencode/opencode.db`).
    pub opencode_db: Option<String>,
    /// Price overrides / additions (`[[tracing.models]]`).
    #[serde(default)]
    pub models: Vec<ModelPriceConfig>,
    /// "auto" (default): per-launch hook registrations that touch no user
    /// files; "off": never register or read hooks; "installed": like auto
    /// (installer-managed hooks work either way).
    pub hooks: Option<String>,
    /// Default destination for a launch's rows: "local" (default) |
    /// "langfuse" | "both". The launch dialog and `[profiles.tracing]`
    /// override it per launch.
    pub backend: Option<String>,
    /// Langfuse credentials (`[tracing.langfuse]`); keys fall back to
    /// `$LANGFUSE_PUBLIC_KEY` / `$LANGFUSE_SECRET_KEY` / `$LANGFUSE_HOST`.
    pub langfuse: Option<LangfuseConfig>,
    /// Loop-warning thresholds (`[tracing.loops]`).
    pub loops: Option<LoopsConfig>,
    // Legacy Langfuse keys (an old `[langfuse]` section, or these keys
    // inside `[tracing]`): adopted as credentials when `[tracing.langfuse]`
    // is absent. Their presence drives a one-time notice.
    pub host: Option<String>,
    pub public_key: Option<String>,
    pub secret_key: Option<String>,
}

/// `[tracing.langfuse]`.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct LangfuseConfig {
    pub host: Option<String>,
    pub public_key: Option<String>,
    pub secret_key: Option<String>,
    pub project_id: Option<String>,
    pub flush_interval_ms: Option<u64>,
}

/// One `[[tracing.models]]` row. Prices are USD per 1M tokens.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ModelPriceConfig {
    pub id: String,
    pub provider: Option<String>,
    /// Lowercase name patterns; a trailing `*` is a prefix match. Defaults
    /// to `[id]`.
    #[serde(default, rename = "match")]
    pub matches: Vec<String>,
    pub input: f64,
    pub output: f64,
    pub cache_read: Option<f64>,
    /// 5-minute cache writes.
    pub cache_write: Option<f64>,
    /// 1-hour cache writes (Claude); defaults to `cache_write`.
    pub cache_write_1h: Option<f64>,
    /// When absent, reasoning tokens are billed inside output.
    pub reasoning: Option<f64>,
}

/// Per-profile override: all-Option so one key can be overridden while the
/// rest fall through to the global section.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Default)]
pub struct ProfileTracing {
    pub enabled: Option<bool>,
    /// "claude" | "codex" | "antigravity" | "opencode" | "none" — forces
    /// CLI-kind detection for wrapper commands; "none" disables tracing
    /// entirely.
    pub provider: Option<String>,
    pub content_mode: Option<String>,
    pub inject_session_id: Option<bool>,
    /// "off" disables per-launch hook registration for this profile.
    pub hooks: Option<String>,
    /// Which lifecycle hooks a Claude Code launch registers: "off",
    /// "minimal" (session start, stop, end), "standard" (every event, the
    /// default) or "strict" (standard plus the write guard with the default
    /// denylist). `hooks = "off"` still means "off".
    pub hooks_profile: Option<String>,
    /// Globs (relative to the launch directory) no write tool may touch
    /// in this profile's sessions; refused through the `PreToolUse` guard.
    #[serde(default)]
    pub write_denylist: Vec<String>,
    /// "local" | "langfuse" | "both": this profile's default destination.
    pub backend: Option<String>,
    /// Budget guard for this profile's launches: past either limit the
    /// next tool call is refused through the hook channel (Claude per
    /// launch; Codex with the installed hooks). The dialog overrides both.
    pub max_cost_usd: Option<f64>,
    pub max_turns: Option<u32>,
}

/// `[tracing.loops]`: thresholds for the loop warnings, each "more than
/// N" per turn (tool_storm, ping_pong) or consecutive turns (no_progress);
/// 0 disables one. Defaults: 25, 6, 3.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct LoopsConfig {
    pub tool_storm: Option<usize>,
    pub ping_pong: Option<usize>,
    pub no_progress: Option<usize>,
}

/// Global `[agents]` table: what agent-mux prepares for a skill launch,
/// and which sessions the Agents sidebar lists.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct AgentsConfig {
    /// Write briefing snapshots for packages that ask for them (default true).
    pub hydrate: Option<bool>,
    /// `"auto"` (default) or `"off"`: a global gate over every package's
    /// `[agent] mcp`.
    pub mcp: Option<String>,
    /// List a swarm's coordinator and workers in the Agents sidebar
    /// (default false: they are seen on the Swarm screen only).
    pub show_swarm: Option<bool>,
    /// List the sessions a skill or a persona launched in the Agents
    /// sidebar too (default false: they are seen in the Library only).
    pub show_library: Option<bool>,
}

/// Global `[loops]` table: the Loop Engineering scheduler
/// (`docs/superpowers/specs/2026-09-15-loop-engineering-design.md`).
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct LoopRunnerConfig {
    /// The in-TUI scheduler (default true). `false` leaves manual runs
    /// (`r`, `agent-mux loop run`) only.
    pub enabled: Option<bool>,
    /// Loop runs live at a time, across workspaces (default 1).
    pub max_concurrent: Option<u32>,
    /// `"once"` (default): a slot missed while agent-mux was closed fires
    /// at startup; `"skip"`: wait for the next slot.
    pub catch_up: Option<String>,
    /// A run past this many seconds is killed and recorded as failed
    /// (default 900).
    pub run_timeout_s: Option<u64>,
    /// Where L2+ runs get their worktrees, relative to the workspace
    /// (default `.loop-worktrees`).
    pub worktrees_dir: Option<String>,
}

/// `[workflows]`: the workflow runtime.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct WorkflowsConfig {
    pub enabled: Option<bool>,
    /// Sessions at a time across runs (default min(4, cpus - 2), ceiling 16).
    pub max_concurrent: Option<u32>,
    pub session_timeout_s: Option<u64>,
    pub run_timeout_s: Option<u64>,
    pub max_sessions: Option<usize>,
    /// `"none"` (default) | `"worktree"`.
    pub default_isolation: Option<String>,
    /// `"always"` (default) | `"never"`.
    pub dynamic_approval: Option<String>,
    pub default_budget_tokens: Option<u64>,
}

/// `[workflows]` resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowSettings {
    pub enabled: bool,
    pub max_concurrent: u32,
    pub session_timeout_s: u64,
    pub run_timeout_s: u64,
    pub max_sessions: usize,
    pub default_isolation_worktree: bool,
    pub dynamic_approval: bool,
    pub default_budget_tokens: u64,
}

impl Default for WorkflowSettings {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        WorkflowSettings {
            enabled: true,
            max_concurrent: cpus.saturating_sub(2).clamp(1, 4) as u32,
            session_timeout_s: 900,
            run_timeout_s: 7200,
            max_sessions: 1000,
            default_isolation_worktree: false,
            dynamic_approval: true,
            default_budget_tokens: 0,
        }
    }
}

pub fn resolve_workflows(cfg: Option<&WorkflowsConfig>) -> WorkflowSettings {
    let mut s = WorkflowSettings::default();
    let Some(c) = cfg else {
        return s;
    };
    if let Some(e) = c.enabled {
        s.enabled = e;
    }
    if let Some(m) = c.max_concurrent {
        s.max_concurrent = m.clamp(1, 16);
    }
    if let Some(t) = c.session_timeout_s {
        s.session_timeout_s = t.max(30);
    }
    if let Some(t) = c.run_timeout_s {
        s.run_timeout_s = t.max(60);
    }
    if let Some(n) = c.max_sessions {
        s.max_sessions = n.max(1);
    }
    s.default_isolation_worktree = c.default_isolation.as_deref() == Some("worktree");
    s.dynamic_approval = c.dynamic_approval.as_deref() != Some("never");
    if let Some(b) = c.default_budget_tokens {
        s.default_budget_tokens = b;
    }
    s
}

/// `[factory]` in the settings file: the software factory.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct FactoryConfig {
    /// The prefix of every branch the factory pushes (default `factory/`).
    pub branch_prefix: Option<String>,
    /// A token ceiling per work item; 0 or unset is none.
    pub budget_tokens: Option<u64>,
    /// The bound of a repository's brain, in characters (default 40000).
    pub brain_max_chars: Option<usize>,
    /// A command the implementer runs once in its worktree before it starts.
    pub setup_command: Option<String>,
    /// `off` (default) or `label`: open issues with `label` become items.
    pub intake: Option<String>,
    /// The issue label the poll reads (default `factory`).
    pub label: Option<String>,
    /// How often the running TUI polls, in seconds (default 300, at least 60).
    pub poll_interval_s: Option<u64>,
    /// Whether agent-mux comments on an issue item's issue (default true).
    pub comments: Option<bool>,
    /// Whether red checks on a factory pull request become a `ci` item
    /// (default false).
    pub ci_fix: Option<bool>,
    /// How many `ci` items one pull request may get (default 2).
    pub ci_fix_max: Option<usize>,
}

/// `[project]` in the settings file: Projects (`docs/project.md`).
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct ProjectsConfig {
    /// `[project.fleet]`.
    pub fleet: Option<FleetConfig>,
    /// Who runs a document step: `own` (default: agent-mux's flows) or
    /// `actions` (the repository's spec-wave workflows, started by their
    /// trigger label).
    pub engine: Option<String>,
}

/// `[project.fleet]` in the settings file: the fleet of a Project.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct FleetConfig {
    /// Runs at once per Project (default 3).
    pub max_runs: Option<usize>,
    /// Failed runs after which a card is Blocked (default 3).
    pub max_failures: Option<u32>,
    /// Rounds a card may take while each delivers part of the work
    /// (default 8).
    pub max_rounds: Option<u32>,
    /// How a Feature is delivered: `pr-stack` (default: one pull request
    /// per Story) or `agent` (one branch and one pull request for the
    /// Feature, as spec-wave's daemon does).
    pub delivery: Option<String>,
    /// Whether issues that carry `queue_label` are dispatched (default
    /// false: a spec-wave-agent daemon on the same label would also start).
    pub label: Option<bool>,
    /// The queue label (default `spec-wave:dev-agent`).
    pub queue_label: Option<String>,
    /// Whether a dispatch another person addressed to this login, in a
    /// comment on the issue, is taken (default true).
    pub request: Option<bool>,
}

/// `[project.fleet]` resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetSettings {
    pub max_runs: usize,
    pub max_failures: u32,
    pub max_rounds: u32,
    /// One branch and one pull request for a whole Feature.
    pub agent_delivery: bool,
    pub label: bool,
    pub queue_label: String,
    pub request: bool,
}

impl Default for FleetSettings {
    fn default() -> Self {
        FleetSettings {
            max_runs: 3,
            max_failures: 3,
            max_rounds: 8,
            agent_delivery: false,
            label: false,
            queue_label: "spec-wave:dev-agent".into(),
            request: true,
        }
    }
}

/// `Err` names a `delivery` that is neither of the two.
pub fn resolve_fleet(cfg: Option<&ProjectsConfig>) -> Result<FleetSettings, String> {
    let mut s = FleetSettings::default();
    let Some(c) = cfg.and_then(|p| p.fleet.as_ref()) else {
        return Ok(s);
    };
    // zero would stop the fleet without saying so: keep the default
    if let Some(n) = c.max_runs.filter(|n| *n > 0) {
        s.max_runs = n;
    }
    if let Some(n) = c.max_failures.filter(|n| *n > 0) {
        s.max_failures = n;
    }
    if let Some(n) = c.max_rounds.filter(|n| *n > 0) {
        s.max_rounds = n;
    }
    match c.delivery.as_deref().map(str::trim) {
        None | Some("") | Some("pr-stack") => {}
        Some("agent") => s.agent_delivery = true,
        Some(other) => {
            return Err(format!(
                "[project.fleet] delivery = {other:?}: use \"pr-stack\" or \"agent\""
            ));
        }
    }
    s.label = c.label.unwrap_or(false);
    if let Some(l) = c.queue_label.as_deref().map(str::trim)
        && !l.is_empty()
    {
        s.queue_label = l.to_string();
    }
    s.request = c.request.unwrap_or(true);
    Ok(s)
}

/// `[factory]` resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactorySettings {
    pub branch_prefix: String,
    pub budget_tokens: u64,
    pub brain_max_chars: usize,
    pub setup_command: String,
    /// The label poll is on.
    pub intake_label: bool,
    pub label: String,
    pub poll_interval_s: u64,
    pub comments: bool,
    pub ci_fix: bool,
    pub ci_fix_max: usize,
}

impl Default for FactorySettings {
    fn default() -> Self {
        FactorySettings {
            branch_prefix: "factory/".into(),
            budget_tokens: 0,
            brain_max_chars: crate::factory::brain::MAX_CHARS,
            setup_command: String::new(),
            intake_label: false,
            label: "factory".into(),
            poll_interval_s: 300,
            comments: true,
            ci_fix: false,
            ci_fix_max: 2,
        }
    }
}

pub fn resolve_factory(cfg: Option<&FactoryConfig>) -> FactorySettings {
    let mut s = FactorySettings::default();
    let Some(c) = cfg else {
        return s;
    };
    // an empty prefix would let a push reach any branch: keep the default
    if let Some(p) = c.branch_prefix.as_deref().map(str::trim)
        && !p.is_empty()
    {
        s.branch_prefix = p.to_string();
    }
    if let Some(b) = c.budget_tokens {
        s.budget_tokens = b;
    }
    if let Some(n) = c.brain_max_chars {
        s.brain_max_chars = n.max(1_000);
    }
    if let Some(c) = c.setup_command.as_deref().map(str::trim) {
        s.setup_command = c.to_string();
    }
    s.intake_label = c.intake.as_deref().map(str::trim) == Some("label");
    if let Some(l) = c.label.as_deref().map(str::trim)
        && !l.is_empty()
    {
        s.label = l.to_string();
    }
    if let Some(n) = c.poll_interval_s {
        s.poll_interval_s = n.max(60);
    }
    if let Some(b) = c.comments {
        s.comments = b;
    }
    if let Some(b) = c.ci_fix {
        s.ci_fix = b;
    }
    if let Some(n) = c.ci_fix_max {
        s.ci_fix_max = n.clamp(1, 5);
    }
    s
}

/// `[loops]` resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopRunnerSettings {
    pub enabled: bool,
    pub max_concurrent: u32,
    pub catch_up_once: bool,
    pub run_timeout_s: u64,
    pub worktrees_dir: String,
}

impl Default for LoopRunnerSettings {
    fn default() -> Self {
        LoopRunnerSettings {
            enabled: true,
            max_concurrent: 1,
            catch_up_once: true,
            run_timeout_s: 900,
            worktrees_dir: ".loop-worktrees".into(),
        }
    }
}

pub fn resolve_loops(cfg: Option<&LoopRunnerConfig>) -> LoopRunnerSettings {
    let mut out = LoopRunnerSettings::default();
    if let Some(c) = cfg {
        if let Some(e) = c.enabled {
            out.enabled = e;
        }
        if let Some(m) = c.max_concurrent.filter(|m| *m > 0) {
            out.max_concurrent = m;
        }
        match c.catch_up.as_deref().map(str::trim) {
            Some("skip") => out.catch_up_once = false,
            Some("once") | None => {}
            Some(_) => {}
        }
        if let Some(t) = c.run_timeout_s.filter(|t| *t >= 30) {
            out.run_timeout_s = t;
        }
        if let Some(d) = c
            .worktrees_dir
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
        {
            out.worktrees_dir = d.to_string();
        }
    }
    out
}

/// `[agents]` resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentsSettings {
    pub hydrate: bool,
    pub mcp: crate::skill::McpMode,
    /// `[agents] show_swarm`: swarm sessions in the Agents sidebar.
    pub show_swarm: bool,
    /// `[agents] show_library`: the Library's sessions in the Agents sidebar.
    pub show_library: bool,
}

impl Default for AgentsSettings {
    fn default() -> Self {
        AgentsSettings {
            hydrate: true,
            mcp: crate::skill::McpMode::Auto,
            show_swarm: false,
            show_library: false,
        }
    }
}

pub fn resolve_agents(cfg: Option<&AgentsConfig>) -> AgentsSettings {
    let mut out = AgentsSettings::default();
    if let Some(c) = cfg {
        if let Some(h) = c.hydrate {
            out.hydrate = h;
        }
        if let Some(m) = c.mcp.as_deref().and_then(crate::skill::McpMode::parse) {
            out.mcp = m;
        }
        if let Some(v) = c.show_swarm {
            out.show_swarm = v;
        }
        if let Some(v) = c.show_library {
            out.show_library = v;
        }
    }
    out
}

#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
pub struct Config {
    #[serde(default)]
    pub profiles: Vec<Profile>,
    #[serde(default, alias = "langfuse")]
    pub tracing: Option<TracingConfig>,
    #[serde(default)]
    pub agents: Option<AgentsConfig>,
    /// The Loop Engineering scheduler (`[loops]`).
    #[serde(default)]
    pub loops: Option<LoopRunnerConfig>,
    /// The workflow runtime (`[workflows]`).
    #[serde(default)]
    pub workflows: Option<WorkflowsConfig>,
    /// The software factory (`[factory]`).
    #[serde(default)]
    pub factory: Option<FactoryConfig>,
    /// Projects (`[project]`, `[project.fleet]`).
    #[serde(default)]
    pub project: Option<ProjectsConfig>,
    /// Whether the sidebar starts hidden (full-screen harness).
    #[serde(default)]
    pub hide_sidebar: bool,
    /// No longer read: the Agents list always starts with the harnesses
    /// alone, and `m` in the list shows the other sections. Kept so an
    /// older `profiles.toml` with `clean = true` still loads.
    #[serde(default)]
    pub clean: bool,
    /// Whether a new session starts with the harness's approval prompts
    /// bypassed (`--dangerously-skip-permissions` on Claude Code and
    /// Antigravity, `--yolo` on Codex). Default true: agent-mux runs the
    /// harness in its own pane and the prompts interrupt the work. A
    /// profile's own `bypass_approvals` wins over this, and the New
    /// session dialog shows what a launch will do before it starts it.
    #[serde(default)]
    pub bypass_approvals: Option<bool>,
    /// The editor the Configuration view and `agent-mux config edit` open
    /// (`"code --wait"`); `$VISUAL`, then `$EDITOR`, then `vi` otherwise.
    #[serde(default)]
    pub editor: Option<String>,
    /// Variables every new session gets (`[env]`, `session_env`).
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    /// Variables the sessions of one profile get, by profile name
    /// (`[profile_env."<name>"]`); they win over `[env]`.
    #[serde(default)]
    pub profile_env: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    /// Which file `load()` accepted. Not part of the TOML.
    #[serde(skip)]
    pub loaded_from: Option<PathBuf>,
    /// True when the accepted file still spells the section `[langfuse]`
    /// (or `[profiles.langfuse]`): drives the one-time rename notice.
    #[serde(skip)]
    pub legacy_langfuse_section: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentMode {
    Metadata,
    Full,
}

/// `[tracing] hooks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookMode {
    Auto,
    Off,
    Installed,
}

impl HookMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            HookMode::Auto => "auto",
            HookMode::Off => "off",
            HookMode::Installed => "installed",
        }
    }

    /// Per-launch registrations happen in every mode but `off`.
    pub fn registers(&self) -> bool {
        *self != HookMode::Off
    }
}

/// Where a launch's session, trace, and observation rows go. Launch rows
/// always stay in the local store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    #[default]
    Local,
    Langfuse,
    Both,
}

impl Backend {
    pub fn parse(s: &str) -> Option<Backend> {
        match s.trim().to_ascii_lowercase().as_str() {
            "local" | "sqlite" => Some(Backend::Local),
            "langfuse" => Some(Backend::Langfuse),
            "both" => Some(Backend::Both),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Backend::Local => "local",
            Backend::Langfuse => "langfuse",
            Backend::Both => "both",
        }
    }

    /// Rows reach the SQLite store.
    pub fn local(&self) -> bool {
        matches!(self, Backend::Local | Backend::Both)
    }

    /// Rows reach the Langfuse exporter.
    pub fn langfuse(&self) -> bool {
        matches!(self, Backend::Langfuse | Backend::Both)
    }

    /// The next choice in the dialog's cycle.
    pub fn next(&self) -> Backend {
        match self {
            Backend::Local => Backend::Langfuse,
            Backend::Langfuse => Backend::Both,
            Backend::Both => Backend::Local,
        }
    }
}

/// Langfuse credentials after fallbacks. `None` (see `resolve_langfuse`)
/// means the Langfuse backend is unavailable and launches run local.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedLangfuse {
    /// Normalized: no trailing `/` and no trailing `/api/public`.
    pub host: String,
    pub public_key: String,
    pub secret_key: String,
    pub project_id: Option<String>,
    pub flush_interval_ms: u64,
    /// The secret came from the config file rather than the environment:
    /// drives the commit-hazard warning.
    pub secret_from_file: bool,
    /// Credentials came from legacy keys (an old `[langfuse]` section or
    /// keys inside `[tracing]`) rather than `[tracing.langfuse]`.
    pub legacy_keys: bool,
}

/// Resolves Langfuse credentials: `[tracing.langfuse]`, then legacy keys,
/// then the environment. Both keys must resolve; the host defaults to
/// Langfuse Cloud. Never errors.
pub fn resolve_langfuse(
    lf: &TracingConfig,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<ResolvedLangfuse> {
    let non_empty = |v: &Option<String>| v.clone().filter(|s| !s.trim().is_empty());
    let section = lf.langfuse.as_ref();
    let legacy_present = [&lf.host, &lf.public_key, &lf.secret_key]
        .iter()
        .any(|v| non_empty(v).is_some());
    let legacy_keys = section.is_none() && legacy_present;
    let from_file = |pick: fn(&LangfuseConfig) -> &Option<String>, legacy: &Option<String>| {
        section.and_then(|c| non_empty(pick(c))).or_else(|| {
            if section.is_none() {
                non_empty(legacy)
            } else {
                None
            }
        })
    };
    let public_key = from_file(|c| &c.public_key, &lf.public_key)
        .or_else(|| env("LANGFUSE_PUBLIC_KEY").filter(|s| !s.trim().is_empty()))?;
    let secret_file = from_file(|c| &c.secret_key, &lf.secret_key);
    let secret_from_file = secret_file.is_some();
    let secret_key =
        secret_file.or_else(|| env("LANGFUSE_SECRET_KEY").filter(|s| !s.trim().is_empty()))?;
    let raw_host = from_file(|c| &c.host, &lf.host)
        .or_else(|| env("LANGFUSE_HOST").filter(|s| !s.trim().is_empty()))
        .or_else(|| env("LANGFUSE_BASE_URL").filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| "https://cloud.langfuse.com".into());
    let mut host = raw_host.trim().trim_end_matches('/').to_string();
    if let Some(stripped) = host.strip_suffix("/api/public") {
        host = stripped.to_string();
    }
    let project_id = section
        .and_then(|c| non_empty(&c.project_id))
        .or_else(|| env("LANGFUSE_PROJECT_ID").filter(|s| !s.trim().is_empty()));
    Some(ResolvedLangfuse {
        host,
        public_key: public_key.trim().to_string(),
        secret_key: secret_key.trim().to_string(),
        project_id,
        flush_interval_ms: section
            .and_then(|c| c.flush_interval_ms)
            .unwrap_or(3000)
            .max(1),
        secret_from_file,
        legacy_keys,
    })
}

impl ContentMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ContentMode::Metadata => "metadata",
            ContentMode::Full => "full",
        }
    }
}

/// The global `[tracing]` section after env fallbacks and defaults.
/// Per-profile overrides are merged later, per launch, in
/// `tracing::TraceRuntime::plan_launch`.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTracing {
    pub db_path: PathBuf,
    pub content_mode: ContentMode,
    pub user_id: Option<String>,
    pub release: Option<String>,
    pub tags: Vec<String>,
    pub environment: Option<String>,
    pub content_max_bytes: usize,
    pub redact_literals: Vec<String>,
    pub backfill_max_bytes: u64,
    pub poll_interval_ms: u64,
    pub flush_interval_ms: u64,
    pub shutdown_flush_ms: u64,
    pub retention_days: u32,
    pub claude_dir: Option<PathBuf>,
    pub codex_dir: Option<PathBuf>,
    pub antigravity_dir: Option<PathBuf>,
    pub muse_dir: Option<PathBuf>,
    pub cursor_dir: Option<PathBuf>,
    pub opencode_db: Option<PathBuf>,
    pub models: Vec<ModelPriceConfig>,
    pub hooks: HookMode,
    pub loops: crate::tracing::loops::LoopThresholds,
    /// The user's home as resolved from the environment: baked into hook
    /// registrations so hooks find this configuration from any cwd.
    pub home: PathBuf,
    /// Default destination for a launch's rows.
    pub backend: Backend,
    /// Langfuse credentials when they resolve; `None` disables that backend.
    pub langfuse: Option<ResolvedLangfuse>,
    /// True when deprecated `host` / `public_key` / `secret_key` keys were
    /// present (an old Langfuse section).
    pub legacy_langfuse_keys: bool,
}

fn home_dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("HOME")
        .or_else(|| env("USERPROFILE"))
        .map(PathBuf::from)
}

/// Expands a leading `~` / `~/` using the injected env lookup.
pub fn expand_tilde(path: &str, env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    if path == "~" {
        return home_dir(env).unwrap_or_else(|| PathBuf::from(path));
    }
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        return home_dir(env)
            .map(|h| h.join(rest))
            .unwrap_or_else(|| PathBuf::from(path));
    }
    PathBuf::from(path)
}

/// Resolves the global `[tracing]` section. Returns `None` only when
/// `enabled = false`; an absent section resolves to the defaults (tracing
/// is on). The `db_path` falls back to `$AGENT_MUX_TRACE_DB`, then
/// `~/.agent-mux/traces.db`. Never errors.
pub fn resolve_tracing(
    cfg: Option<&TracingConfig>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<ResolvedTracing> {
    let default = TracingConfig::default();
    let lf = cfg.unwrap_or(&default);
    if lf.enabled == Some(false) {
        return None;
    }
    let db_path = lf
        .db_path
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env("AGENT_MUX_TRACE_DB").filter(|s| !s.trim().is_empty()))
        .map(|p| expand_tilde(p.trim(), env))
        .or_else(|| home_dir(env).map(|h| h.join(".agent-mux").join("traces.db")))
        .unwrap_or_else(|| PathBuf::from("traces.db"));
    let content_mode = match lf.content_mode.as_deref() {
        Some("metadata") => ContentMode::Metadata,
        _ => ContentMode::Full,
    };
    let legacy_langfuse_keys = [&lf.host, &lf.public_key, &lf.secret_key]
        .iter()
        .any(|v| v.as_ref().is_some_and(|s| !s.trim().is_empty()));
    Some(ResolvedTracing {
        db_path,
        content_mode,
        user_id: lf
            .user_id
            .clone()
            .or_else(|| env("USER"))
            .or_else(|| env("USERNAME"))
            .or_else(|| Some("agent-mux".into())),
        release: lf.release.clone(),
        tags: lf.tags.clone(),
        environment: lf.environment.clone(),
        content_max_bytes: lf.content_max_bytes.unwrap_or(65536),
        redact_literals: lf.redact_literals.clone(),
        backfill_max_bytes: lf.backfill_max_bytes.unwrap_or(4 * 1024 * 1024),
        // 250: a stat per session per quarter second costs nothing, and the
        // harnesses without hooks (Codex, Antigravity) have only this
        poll_interval_ms: lf.poll_interval_ms.unwrap_or(250),
        // floored: 0 would hot-spin the writer thread
        flush_interval_ms: lf.flush_interval_ms.unwrap_or(250).max(20),
        shutdown_flush_ms: lf.shutdown_flush_ms.unwrap_or(1000),
        retention_days: lf.retention_days.unwrap_or(0),
        claude_dir: lf.claude_dir.clone().map(PathBuf::from),
        codex_dir: lf.codex_dir.clone().map(PathBuf::from),
        antigravity_dir: lf.antigravity_dir.clone().map(PathBuf::from),
        muse_dir: lf.muse_dir.clone().map(PathBuf::from),
        cursor_dir: lf.cursor_dir.clone().map(PathBuf::from),
        opencode_db: lf.opencode_db.clone().map(PathBuf::from),
        models: lf
            .models
            .iter()
            .filter(|m| !m.id.trim().is_empty() && m.input >= 0.0 && m.output >= 0.0)
            .cloned()
            .collect(),
        hooks: match lf.hooks.as_deref().map(str::trim) {
            Some("off") => HookMode::Off,
            Some("installed") => HookMode::Installed,
            _ => HookMode::Auto,
        },
        home: home_dir(env).unwrap_or_else(|| PathBuf::from(".")),
        loops: {
            let d = crate::tracing::loops::LoopThresholds::default();
            match &lf.loops {
                Some(l) => crate::tracing::loops::LoopThresholds {
                    tool_storm: l.tool_storm.unwrap_or(d.tool_storm),
                    ping_pong: l.ping_pong.unwrap_or(d.ping_pong),
                    no_progress: l.no_progress.unwrap_or(d.no_progress),
                },
                None => d,
            }
        },
        backend: lf
            .backend
            .as_deref()
            .and_then(Backend::parse)
            .unwrap_or_default(),
        langfuse: resolve_langfuse(lf, env),
        legacy_langfuse_keys,
    })
}

impl Config {
    pub fn default_profiles() -> Vec<Profile> {
        vec![
            Profile {
                name: "Claude Code".into(),
                command: "claude".into(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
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
                name: "Antigravity".into(),
                command: "agy".into(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
            },
            Profile {
                name: "OpenCode".into(),
                command: "opencode".into(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
            },
            Profile {
                name: "Grok".into(),
                command: "grok".into(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
            },
            Profile {
                name: "Pi".into(),
                command: "pi".into(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
            },
            Profile {
                name: "Muse".into(),
                command: "muse".into(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
            },
            Profile {
                name: "Cursor".into(),
                command: "cursor-agent".into(),
                args: vec![],
                default_dir: None,
                tracing: None,
                model: None,
                bypass_approvals: None,
            },
        ]
    }
}

pub fn parse(text: &str) -> Result<Config, toml::de::Error> {
    let mut cfg: Config = toml::from_str(text)?;
    cfg.legacy_langfuse_section = mentions_langfuse_section(text);
    Ok(cfg)
}

fn mentions_langfuse_section(text: &str) -> bool {
    text.lines().any(|l| {
        let t = l.trim();
        t == "[langfuse]" || t == "[profiles.langfuse]"
    })
}

/// Search order: ./profiles.toml, then ~/.agent-mux/profiles.toml.
/// First file with profiles, saved session variables (`[env]`,
/// `[profile_env.*]`) or a `[tracing]` section (default
/// profiles are filled in for a tracing-only file; deliberately, such a cwd
/// file shadows home-dir profiles, see the spec) — wins. Nothing usable ->
/// built-in defaults.
pub fn load() -> anyhow::Result<Config> {
    let mut candidates = vec![PathBuf::from("profiles.toml")];
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        candidates.push(PathBuf::from(home).join(".agent-mux").join("profiles.toml"));
    }
    for path in candidates {
        if path.is_file() {
            let text = std::fs::read_to_string(&path)?;
            let mut cfg = parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
            if !cfg.profiles.is_empty()
                || cfg.tracing.is_some()
                || !cfg.env.is_empty()
                || !cfg.profile_env.is_empty()
            {
                if cfg.profiles.is_empty() {
                    cfg.profiles = Config::default_profiles();
                }
                cfg.loaded_from = Some(path);
                return Ok(cfg);
            }
        }
    }
    Ok(Config {
        profiles: Config::default_profiles(),
        tracing: None,
        agents: None,
        loops: None,
        workflows: None,
        factory: None,
        project: None,
        hide_sidebar: false,
        clean: false,
        bypass_approvals: None,
        editor: None,
        env: Default::default(),
        profile_env: Default::default(),
        loaded_from: None,
        legacy_langfuse_section: false,
    })
}

/// Loads only `<home>/.agent-mux/profiles.toml` (no cwd-relative file):
/// the hook command runs in the CLI's own working directory and must see
/// the same configuration as the TUI that registered it.
pub fn load_from_home(home: &Path) -> anyhow::Result<Config> {
    let path = home.join(".agent-mux").join("profiles.toml");
    if path.is_file() {
        let text = std::fs::read_to_string(&path)?;
        let mut cfg = parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        if cfg.profiles.is_empty() {
            cfg.profiles = Config::default_profiles();
        }
        cfg.loaded_from = Some(path);
        return Ok(cfg);
    }
    Ok(Config {
        profiles: Config::default_profiles(),
        tracing: None,
        agents: None,
        loops: None,
        workflows: None,
        factory: None,
        project: None,
        hide_sidebar: false,
        clean: false,
        bypass_approvals: None,
        editor: None,
        env: Default::default(),
        profile_env: Default::default(),
        loaded_from: None,
        legacy_langfuse_section: false,
    })
}

/// True when `path` sits on a Windows drive mounted into WSL (`/mnt/<x>/`),
/// where SQLite's locking is unreliable.
pub fn is_wsl_drive_mount(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("/mnt/") && s.len() > 6 && s.as_bytes()[6] == b'/'
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_fleets_settings_have_defaults_and_refuse_an_unknown_delivery() {
        let none = resolve_fleet(None).unwrap();
        assert_eq!(
            (
                none.max_runs,
                none.max_failures,
                none.agent_delivery,
                none.label,
                none.request
            ),
            (3, 3, false, false, true)
        );
        assert_eq!(none.queue_label, "spec-wave:dev-agent");
        let cfg = parse(
            "[project.fleet]\nmax_runs = 5\nmax_failures = 0\ndelivery = \"agent\"\nlabel = true\nqueue_label = \"spec-wave:dev-agent-b\"\nrequest = false\n",
        )
        .unwrap();
        let s = resolve_fleet(cfg.project.as_ref()).unwrap();
        // zero failures would block a card before it ran: the default stands
        assert_eq!((s.max_runs, s.max_failures), (5, 3));
        assert!(s.agent_delivery && s.label && !s.request);
        assert_eq!(s.queue_label, "spec-wave:dev-agent-b");
        let bad = parse("[project.fleet]\ndelivery = \"squash\"\n").unwrap();
        let e = resolve_fleet(bad.project.as_ref()).unwrap_err();
        assert!(e.contains("\"squash\"") && e.contains("pr-stack"), "{e}");
    }

    #[test]
    fn swarm_sessions_are_off_the_agents_sidebar_unless_asked() {
        let cfg = parse("").unwrap();
        assert!(!resolve_agents(cfg.agents.as_ref()).show_swarm);
        let cfg = parse("[agents]\nshow_swarm = true\n").unwrap();
        assert!(resolve_agents(cfg.agents.as_ref()).show_swarm);
    }

    #[test]
    fn library_sessions_are_off_the_agents_sidebar_unless_asked() {
        let cfg = parse("").unwrap();
        assert!(!resolve_agents(cfg.agents.as_ref()).show_library);
        let cfg = parse("[agents]\nshow_library = true\n").unwrap();
        assert!(resolve_agents(cfg.agents.as_ref()).show_library);
    }

    use super::*;

    #[test]
    fn launch_option_defaults_are_optional_and_per_profile() {
        let cfg = parse(
            r#"
            [[profiles]]
            name = "Claude Code"
            command = "claude"
            model = "claude-opus-5"
            bypass_approvals = true

            [[profiles]]
            name = "Codex"
            command = "codex"
            "#,
        )
        .unwrap();
        assert_eq!(cfg.profiles[0].model.as_deref(), Some("claude-opus-5"));
        assert_eq!(cfg.profiles[0].bypass_approvals, Some(true));
        // a profile that says nothing passes nothing
        assert_eq!(cfg.profiles[1].model, None);
        assert_eq!(cfg.profiles[1].bypass_approvals, None);
    }

    #[test]
    fn parses_full_profile() {
        let text = r#"
            [[profiles]]
            name = "Claude Code"
            command = "claude"
            args = ["--dangerously-skip-permissions"]
            default_dir = "C:\\work"
        "#;
        let cfg = parse(text).unwrap();
        assert_eq!(cfg.profiles.len(), 1);
        let p = &cfg.profiles[0];
        assert_eq!(p.name, "Claude Code");
        assert_eq!(p.command, "claude");
        assert_eq!(p.args, vec!["--dangerously-skip-permissions"]);
        assert_eq!(p.default_dir.as_deref(), Some("C:\\work"));
    }

    #[test]
    fn args_and_default_dir_are_optional() {
        let text = r#"
            [[profiles]]
            name = "Codex"
            command = "codex"
        "#;
        let p = &parse(text).unwrap().profiles[0];
        assert!(p.args.is_empty());
        assert!(p.default_dir.is_none());
    }

    #[test]
    fn invalid_toml_is_an_error() {
        assert!(parse("not [ valid").is_err());
    }

    #[test]
    fn default_profiles_cover_both_agents() {
        let profiles = Config::default_profiles();
        assert!(profiles.iter().any(|p| p.command == "claude"));
        assert!(profiles.iter().any(|p| p.command == "codex"));
        assert!(profiles.iter().any(|p| p.command == "agy"));
        assert!(profiles.iter().any(|p| p.command == "opencode"));
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn home_env(k: &str) -> Option<String> {
        match k {
            "HOME" => Some("/home/tester".into()),
            _ => None,
        }
    }

    #[test]
    fn parses_full_tracing_section_and_profile_override() {
        let text = r#"
            [tracing]
            enabled = true
            db_path = "~/traces/amx.db"
            content_mode = "metadata"
            user_id = "silvio"
            release = "r1"
            tags = ["team-a"]
            environment = "dev"
            content_max_bytes = 1000
            redact_literals = ["hunter2"]
            backfill_max_bytes = 99
            poll_interval_ms = 100
            flush_interval_ms = 200
            shutdown_flush_ms = 300
            retention_days = 30
            claude_dir = "/tmp/claude"

            [[tracing.models]]
            id = "my-model"
            match = ["my-model", "my-model-*"]
            input = 1.5
            output = 3.0
            cache_read = 0.15

            [[profiles]]
            name = "Claude Code"
            command = "claude"

            [profiles.tracing]
            enabled = false
            provider = "claude"
            content_mode = "metadata"
            inject_session_id = false
        "#;
        let cfg = parse(text).unwrap();
        assert!(!cfg.legacy_langfuse_section);
        let lf = cfg.tracing.as_ref().unwrap();
        assert_eq!(lf.tags, vec!["team-a"]);
        let resolved = resolve_tracing(cfg.tracing.as_ref(), &home_env).unwrap();
        assert_eq!(
            resolved.db_path,
            PathBuf::from("/home/tester/traces/amx.db")
        );
        assert_eq!(resolved.content_mode, ContentMode::Metadata);
        assert_eq!(resolved.user_id.as_deref(), Some("silvio"));
        assert_eq!(resolved.content_max_bytes, 1000);
        assert_eq!(resolved.redact_literals, vec!["hunter2"]);
        assert_eq!(resolved.backfill_max_bytes, 99);
        assert_eq!(resolved.poll_interval_ms, 100);
        assert_eq!(resolved.flush_interval_ms, 200);
        assert_eq!(resolved.shutdown_flush_ms, 300);
        assert_eq!(resolved.retention_days, 30);
        assert_eq!(
            resolved.claude_dir.as_deref(),
            Some(Path::new("/tmp/claude"))
        );
        assert!(!resolved.legacy_langfuse_keys);
        assert_eq!(resolved.models.len(), 1);
        assert_eq!(resolved.models[0].id, "my-model");
        assert_eq!(resolved.models[0].matches, vec!["my-model", "my-model-*"]);
        assert_eq!(resolved.models[0].cache_read, Some(0.15));
        let p = &cfg.profiles[0];
        let over = p.tracing.as_ref().unwrap();
        assert_eq!(over.enabled, Some(false));
        assert_eq!(over.provider.as_deref(), Some("claude"));
        assert_eq!(over.inject_session_id, Some(false));
    }

    #[test]
    fn absent_section_resolves_to_enabled_defaults() {
        let cfg = parse("[[profiles]]\nname = \"a\"\ncommand = \"a\"").unwrap();
        assert!(cfg.tracing.is_none());
        let resolved = resolve_tracing(cfg.tracing.as_ref(), &home_env).unwrap();
        assert_eq!(
            resolved.db_path,
            PathBuf::from("/home/tester/.agent-mux/traces.db")
        );
        assert_eq!(resolved.content_mode, ContentMode::Full);
        assert_eq!(resolved.content_max_bytes, 65536);
        assert_eq!(resolved.poll_interval_ms, 250);
        assert_eq!(resolved.flush_interval_ms, 250);
        assert_eq!(resolved.shutdown_flush_ms, 1000);
        assert_eq!(resolved.retention_days, 0);
        assert_eq!(resolved.user_id.as_deref(), Some("agent-mux"));
    }

    #[test]
    fn disabled_resolves_to_none() {
        let disabled = parse("[tracing]\nenabled = false").unwrap();
        assert!(resolve_tracing(disabled.tracing.as_ref(), &no_env).is_none());
    }

    #[test]
    fn env_db_path_overrides_default_but_not_config() {
        let env = |k: &str| match k {
            "AGENT_MUX_TRACE_DB" => Some("/var/amx/t.db".to_string()),
            "HOME" => Some("/home/tester".to_string()),
            _ => None,
        };
        let cfg = parse("[tracing]\nenabled = true").unwrap();
        let resolved = resolve_tracing(cfg.tracing.as_ref(), &env).unwrap();
        assert_eq!(resolved.db_path, PathBuf::from("/var/amx/t.db"));
        let cfg = parse("[tracing]\ndb_path = \"/explicit.db\"").unwrap();
        let resolved = resolve_tracing(cfg.tracing.as_ref(), &env).unwrap();
        assert_eq!(resolved.db_path, PathBuf::from("/explicit.db"));
    }

    #[test]
    fn backend_and_langfuse_credentials_resolve_by_precedence() {
        let no_env = |_: &str| None;
        // the sub-table wins, the host is normalized, the secret is flagged
        let cfg = parse(
            r#"
            [tracing]
            backend = "both"
            [tracing.langfuse]
            host = "https://lf.example.com/api/public/"
            public_key = "pk-lf-file"
            secret_key = "sk-lf-file"
            flush_interval_ms = 100
            [[profiles]]
            name = "C"
            command = "claude"
            [profiles.tracing]
            backend = "langfuse"
            "#,
        )
        .unwrap();
        assert_eq!(
            cfg.profiles[0].tracing.as_ref().unwrap().backend.as_deref(),
            Some("langfuse")
        );
        let resolved = resolve_tracing(cfg.tracing.as_ref(), &no_env).unwrap();
        assert_eq!(resolved.backend, Backend::Both);
        let lf = resolved.langfuse.unwrap();
        assert_eq!(lf.host, "https://lf.example.com");
        assert_eq!(lf.public_key, "pk-lf-file");
        assert_eq!(lf.flush_interval_ms, 100);
        assert!(lf.secret_from_file && !lf.legacy_keys);
        assert!(!resolved.legacy_langfuse_keys);

        // environment alone makes Langfuse available (nothing is sent
        // unless a launch chooses it)
        let env = |k: &str| match k {
            "LANGFUSE_PUBLIC_KEY" => Some("pk-env".to_string()),
            "LANGFUSE_SECRET_KEY" => Some("sk-env".to_string()),
            "LANGFUSE_PROJECT_ID" => Some("proj-env-123".to_string()),
            _ => None,
        };
        let resolved = resolve_tracing(None, &env).unwrap();
        assert_eq!(resolved.backend, Backend::Local);
        let lf = resolved.langfuse.unwrap();
        assert_eq!(lf.host, "https://cloud.langfuse.com");
        assert_eq!(lf.project_id.as_deref(), Some("proj-env-123"));
        assert!(!lf.secret_from_file);
        // a missing key means no backend, never an error
        let half = |k: &str| (k == "LANGFUSE_PUBLIC_KEY").then(|| "pk".to_string());
        assert!(resolve_tracing(None, &half).unwrap().langfuse.is_none());

        // legacy keys are adopted, unknown backends fall back to local
        let cfg = parse(
            r#"
            [langfuse]
            backend = "elsewhere"
            host = "https://legacy.example.com/"
            public_key = "pk-legacy"
            secret_key = "sk-legacy"
            "#,
        )
        .unwrap();
        let resolved = resolve_tracing(cfg.tracing.as_ref(), &no_env).unwrap();
        assert_eq!(resolved.backend, Backend::Local);
        assert!(resolved.legacy_langfuse_keys);
        let lf = resolved.langfuse.unwrap();
        assert!(lf.legacy_keys);
        assert_eq!(lf.host, "https://legacy.example.com");
        assert_eq!(lf.secret_key, "sk-legacy");
        assert_eq!(Backend::parse("SQLite"), Some(Backend::Local));
        assert_eq!(Backend::Local.next(), Backend::Langfuse);
        assert_eq!(Backend::Both.next(), Backend::Local);
        assert!(Backend::Both.local() && Backend::Both.langfuse());
        assert!(Backend::Langfuse.langfuse() && !Backend::Langfuse.local());
    }

    #[test]
    fn legacy_langfuse_section_loads_through_alias_and_is_flagged() {
        let text = r#"
            [langfuse]
            enabled = true
            host = "https://cloud.langfuse.com"
            public_key = "pk-lf-abc"
            secret_key = "sk-lf-def"
            content_mode = "metadata"

            [[profiles]]
            name = "Claude Code"
            command = "claude"

            [profiles.langfuse]
            content_mode = "full"
        "#;
        let cfg = parse(text).unwrap();
        assert!(cfg.legacy_langfuse_section);
        let resolved = resolve_tracing(cfg.tracing.as_ref(), &home_env).unwrap();
        assert!(resolved.legacy_langfuse_keys);
        assert_eq!(resolved.content_mode, ContentMode::Metadata);
        assert_eq!(
            cfg.profiles[0]
                .tracing
                .as_ref()
                .unwrap()
                .content_mode
                .as_deref(),
            Some("full")
        );
    }

    #[test]
    fn tracing_only_file_parses_with_zero_profiles() {
        let cfg = parse("[tracing]\nenabled = true").unwrap();
        assert!(cfg.profiles.is_empty());
        assert!(cfg.tracing.is_some());
    }

    #[test]
    fn invalid_model_rows_are_dropped_not_fatal() {
        let text = r#"
            [tracing]
            [[tracing.models]]
            id = ""
            input = 1.0
            output = 1.0
            [[tracing.models]]
            id = "neg"
            input = -1.0
            output = 1.0
            [[tracing.models]]
            id = "ok"
            input = 1.0
            output = 1.0
        "#;
        let cfg = parse(text).unwrap();
        let resolved = resolve_tracing(cfg.tracing.as_ref(), &home_env).unwrap();
        assert_eq!(resolved.models.len(), 1);
        assert_eq!(resolved.models[0].id, "ok");
    }

    #[test]
    fn wsl_drive_mount_detection() {
        assert!(is_wsl_drive_mount(Path::new("/mnt/c/Users/me/t.db")));
        assert!(!is_wsl_drive_mount(Path::new(
            "/home/me/.agent-mux/traces.db"
        )));
        assert!(!is_wsl_drive_mount(Path::new("/mnt/wsl/x")));
    }
}
