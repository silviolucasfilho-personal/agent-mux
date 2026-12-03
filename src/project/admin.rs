//! The installation's own commands: `project mode`, `repo`, `refresh`,
//! `update` and `uninstall` (spec §43.2 to §43.6).
//!
//! The port of spec-wave's `commands/mode.mjs`, `repo.mjs`,
//! `refresh.mjs`, `update.mjs` and `uninstall.mjs`, with their rules in
//! `lib/execution-mode.mjs` and `lib/repo-role.mjs`. They are the only
//! commands that change a `.spec-wave.json` that exists, and they change
//! it as spec-wave does (`config_file`: the keys keep their order and
//! the text is spec-wave's serialization), so either tool may write the
//! file after the other.
//!
//! Each command is a plan that only reads and a write that the CLI calls
//! on `--yes`. What differs from spec-wave, on purpose:
//!
//! - **files are written in the checkout** and the operator commits
//!   them: spec-wave commits each file on the default branch through the
//!   Contents API (or opens a pull request with `--branch`), and
//!   agent-mux never pushes to a default branch;
//! - **the skill is not updated**: spec-wave's `update` also refreshes
//!   its own skill in each harness, which is spec-wave's to install;
//! - `uninstall` removes the files from the checkout too.
//!
//! The command lines were probed on 2026-11-28 with gh 2.98.0:
//! `gh variable set <name> -R <repo> --body <value>`,
//! `gh variable delete <name> -R <repo>`,
//! `gh label list -R <repo> --limit N --json name,color,description`,
//! `gh label create|edit <name> -R <repo> --color C --description D`,
//! `gh label delete <name> -R <repo> --yes`. The mutation
//! `updateProjectV2Field` with option ids is spec-wave's
//! (`api/github-graphql.mjs`, `updateStatusField`); it was run against
//! GitHub on 2026-12-03, on a board made for it and deleted afterwards:
//! ten stages were added, the three options that were there kept their
//! ids and the item on one of them kept its stage.

use super::config::{CONFIG_FILE, RepoRef};
use super::config_file::{self as cf, Change, J};
use super::contract::*;
use super::deliver;
use super::files;
use super::github::{gh, graphql, json};
use super::init::{self, BoardRead, CLI_VERSION};
use super::pr_branch::{self as prb, Decision, LabelsDone, Sent};
use super::skill_copy;
use crate::factory::deliver::Tools;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The repository variable every workflow's `if:` reads.
pub const EXECUTION_VARIABLE: &str = "SPEC_WAVE_EXECUTION";
/// The expression spec-wave's workflow templates carry.
pub const EXECUTION_GUARD: &str = "vars.SPEC_WAVE_EXECUTION != 'local'";

/// The file of a folder, as it is on disk.
#[derive(Debug, Clone)]
pub struct Local {
    pub path: PathBuf,
    pub root: PathBuf,
    pub config: J,
}

impl Local {
    /// Walks up from `dir` to the file and reads it.
    pub fn load(dir: &Path) -> Result<Local, String> {
        let path = super::config::find(dir).ok_or_else(|| {
            format!(
                "{CONFIG_FILE} not found from {}: run `agent-mux project init` first",
                dir.display()
            )
        })?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let config = cf::parse(&text).map_err(|e| {
            format!(
                "{} is not valid JSON ({e}): fix it by hand first",
                path.display()
            )
        })?;
        let root = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        Ok(Local { path, root, config })
    }

    pub fn is_code(&self) -> bool {
        self.config.text("role").eq_ignore_ascii_case("code")
    }

    /// `owner/repo` of the file, when it names both.
    pub fn repo(&self) -> Option<RepoRef> {
        let (owner, repo) = (self.config.text("owner"), self.config.text("repo"));
        (!owner.is_empty() && !repo.is_empty()).then(|| RepoRef {
            owner: owner.to_string(),
            repo: repo.to_string(),
        })
    }

    fn role(&self) -> super::config::Role {
        if self.is_code() {
            super::config::Role::Code
        } else {
            super::config::Role::Hub
        }
    }
}

// ---------------------------------------------------------------- mode

/// What was read of the repository variable. Three states, not two:
/// "could not be read" (it needs admin) is not "is not there".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Var {
    Value(String),
    Absent,
    Unknown(String),
}

impl Var {
    pub fn read(tools: &Tools, cwd: &Path, repo: &str) -> Var {
        match super::github::variable(tools, cwd, repo, EXECUTION_VARIABLE) {
            Ok(Some(v)) => Var::Value(v),
            Ok(None) => Var::Absent,
            Err(e) => Var::Unknown(e),
        }
    }
}

/// spec-wave's `configuredMode`: anything that is not `local` is
/// `actions`.
pub fn configured_mode(config: &J) -> &'static str {
    let mode = config
        .get("execution")
        .map(|e| e.text("mode"))
        .unwrap_or("");
    if mode.eq_ignore_ascii_case("local") {
        "local"
    } else {
        "actions"
    }
}

/// The value the variable must have for a mode: `None` is "not there".
pub fn variable_for(mode: &str) -> Option<&'static str> {
    (mode == "local").then_some("local")
}

/// spec-wave's `shouldWriteVariable`: an unknown value counts as "write
/// it", since "could not read" is not "is as it should be".
pub fn should_write_variable(var: &Var, expected: Option<&str>) -> bool {
    match (var, expected) {
        (Var::Value(v), Some(e)) => v != e,
        (Var::Absent, None) => false,
        _ => true,
    }
}

/// The installed flow workflows that do not carry the guard: they run
/// whatever the mode.
pub fn unguarded_workflows(root: &Path) -> Vec<String> {
    let dir = root.join(".github").join("workflows");
    super::doctor::FLOW_WORKFLOWS
        .iter()
        .filter(|name| {
            std::fs::read_to_string(dir.join(name))
                .is_ok_and(|text| !text.contains(EXECUTION_GUARD))
        })
        .map(|s| s.to_string())
        .collect()
}

/// How bad the two sides of the switch disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ok,
    Warn,
    Problem,
}

/// spec-wave's `describeModeState`, in English.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeState {
    pub health: Health,
    pub summary: String,
    pub notes: Vec<String>,
    pub fixes: Vec<String>,
}

pub fn describe_mode(configured: &str, var: &Var, unguarded: &[String]) -> ModeState {
    let expected = variable_for(configured);
    let mut health = Health::Ok;
    let mut notes = vec![format!("{CONFIG_FILE} says `{configured}`.")];
    let mut fixes = Vec::new();
    match var {
        Var::Unknown(_) => {
            health = Health::Warn;
            notes.push(format!(
                "The variable {EXECUTION_VARIABLE} could not be read (it needs admin on the repository): whether the workflows are armed cannot be said from here."
            ));
        }
        v if !should_write_variable(v, expected) => notes.push(match expected {
            None => format!(
                "The variable {EXECUTION_VARIABLE} is not set, as it must be in the actions mode."
            ),
            Some(e) => format!("The variable {EXECUTION_VARIABLE} is `{e}` on the repository."),
        }),
        v if configured == "local" => {
            // the case that costs money: the file says local and GitHub
            // keeps firing
            health = Health::Problem;
            notes.push(format!(
                "Local mode, but {EXECUTION_VARIABLE} {} on the repository: the workflows STILL fire and use minutes.",
                match v {
                    Var::Value(v) => format!("is `{v}`"),
                    _ => "is not set".to_string(),
                }
            ));
            fixes.push(
                "Run `agent-mux project mode local --yes` (or set the variable under Settings → Actions → Variables)."
                    .to_string(),
            );
        }
        v => {
            health = Health::Problem;
            notes.push(format!(
                "Actions mode, but {EXECUTION_VARIABLE} is `{}`: the workflows are skipped and nothing runs until someone runs the step on a machine.",
                match v {
                    Var::Value(v) => v.as_str(),
                    _ => "",
                }
            ));
            fixes.push("Run `agent-mux project mode actions --yes` to remove the variable.".into());
        }
    }
    if configured == "local" && !unguarded.is_empty() {
        health = Health::Problem;
        notes.push(format!(
            "Installed workflows without the guard `{EXECUTION_GUARD}`: {}. These run whatever the mode.",
            unguarded.join(", ")
        ));
        fixes.push(
            "Run `agent-mux project update --yes` to bring the workflows up to date, and commit them."
                .into(),
        );
    }
    let summary = if configured == "local" {
        "Local execution: the steps run on this machine (`agent-mux project run <issue>`)."
    } else {
        "Execution on GitHub Actions: the trigger labels fire the workflows."
    }
    .to_string();
    ModeState {
        health,
        summary,
        notes,
        fixes,
    }
}

/// The plan of `project mode <target>`: both sides of the switch.
#[derive(Debug, Clone)]
pub struct ModePlan {
    pub target: &'static str,
    pub current: &'static str,
    pub var: Var,
    pub config: Change,
    pub write_var: bool,
}

impl ModePlan {
    pub fn nothing_to_do(&self) -> bool {
        !self.config.changed() && !self.write_var
    }

    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.current != self.target {
            out.push(format!(
                "  {CONFIG_FILE}: execution.mode {} → {}",
                self.current, self.target
            ));
        } else if self.config.changed() {
            out.push(format!(
                "  {CONFIG_FILE}: rewritten in spec-wave's serialization"
            ));
        }
        if self.write_var {
            let now = match &self.var {
                Var::Value(v) => format!("now `{v}`"),
                Var::Absent => "now not set".to_string(),
                Var::Unknown(_) => "its value now is unknown: no permission to read it".to_string(),
            };
            out.push(match variable_for(self.target) {
                None => format!("  variable {EXECUTION_VARIABLE}: remove ({now})"),
                Some(v) => format!("  variable {EXECUTION_VARIABLE}: set to `{v}` ({now})"),
            });
        }
        out
    }
}

pub fn parse_mode(raw: &str) -> Result<&'static str, String> {
    match raw.to_lowercase().as_str() {
        "actions" => Ok("actions"),
        "local" => Ok("local"),
        other => Err(format!("\"{other}\" is not a mode: use actions or local")),
    }
}

pub fn mode_plan(local: &Local, var: Var, target: &'static str) -> Result<ModePlan, String> {
    let current = configured_mode(&local.config);
    let config = cf::plan(&local.path, |c| {
        if configured_mode(c) != target {
            let mut execution = c.get("execution").cloned().unwrap_or(J::Obj(vec![]));
            execution.set("mode", J::s(target));
            c.set("execution", execution);
        }
        Ok(())
    })?;
    // a file already in the mode is not rewritten for its formatting
    let config = if current == target {
        Change {
            after: config.before.clone(),
            ..config
        }
    } else {
        config
    };
    let write_var = should_write_variable(&var, variable_for(target));
    Ok(ModePlan {
        target,
        current,
        var,
        config,
        write_var,
    })
}

/// Writes both sides. The variable needs admin: when it cannot be
/// written the file is still written, and the answer says what is left
/// (`false`), never that it worked.
pub fn mode_write(
    tools: &Tools,
    local: &Local,
    plan: &ModePlan,
    say: &mut dyn FnMut(String),
) -> Result<bool, String> {
    if cf::write(&local.path, &plan.config)? {
        say(format!(
            "{CONFIG_FILE} updated: execution.mode = {}",
            plan.target
        ));
    }
    let mut variable_ok = true;
    match local.repo() {
        Some(repo) if plan.write_var => {
            let slug = repo.slug();
            let done = match variable_for(plan.target) {
                None => match gh(
                    tools,
                    &local.root,
                    &["variable", "delete", EXECUTION_VARIABLE, "-R", &slug],
                    "gh variable delete",
                ) {
                    Ok(_) => Ok(format!(
                        "variable {EXECUTION_VARIABLE} removed: the workflows fire again"
                    )),
                    Err(e) if e.contains("404") || e.to_lowercase().contains("not found") => {
                        Ok(format!("variable {EXECUTION_VARIABLE} was not there"))
                    }
                    Err(e) => Err(e),
                },
                Some(value) => gh(
                    tools,
                    &local.root,
                    &[
                        "variable",
                        "set",
                        EXECUTION_VARIABLE,
                        "-R",
                        &slug,
                        "--body",
                        value,
                    ],
                    "gh variable set",
                )
                .map(|_| {
                    format!(
                        "variable {EXECUTION_VARIABLE}={value}: the jobs are skipped (0 minutes)"
                    )
                }),
            };
            match done {
                Ok(line) => say(line),
                Err(e) => {
                    variable_ok = false;
                    say(format!(
                        "! the variable {EXECUTION_VARIABLE} was not written ({e}). It needs admin on the repository: ask an admin, or set it under Settings → Secrets and variables → Actions → Variables"
                    ));
                }
            }
        }
        Some(_) => {}
        None => {
            variable_ok = false;
            say(format!(
                "! {CONFIG_FILE} names no owner/repo: only the file was updated"
            ));
        }
    }
    let unguarded = unguarded_workflows(&local.root);
    if plan.target == "local" && !unguarded.is_empty() {
        say(format!(
            "! these installed workflows have no guard `{EXECUTION_GUARD}` and will run all the same: {}. Run `agent-mux project update --yes`",
            unguarded.join(", ")
        ));
    }
    say(format!(
        "commit {CONFIG_FILE}: whoever clones the repository reads the committed one"
    ));
    Ok(variable_ok)
}

// ---------------------------------------------------------------- repo

/// spec-wave's slug rule: lower case, `[a-z0-9-]`, up to 39 characters,
/// starting with a letter or a digit. The slug is in the label
/// `repo:<slug>` on issues, so it never changes after the first link.
pub fn valid_slug(slug: &str) -> bool {
    let mut bytes = slug.bytes();
    let first = bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    first
        && slug.len() <= 39
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A linked code repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    pub slug: String,
    pub owner: String,
    pub repo: String,
}

/// spec-wave's `codeRepositories`: malformed entries and a second entry
/// of a slug are dropped.
pub fn code_repositories(config: &J) -> Vec<Linked> {
    if config.text("role").eq_ignore_ascii_case("code") {
        return Vec::new();
    }
    let mut out: Vec<Linked> = Vec::new();
    for entry in config
        .get("repositories")
        .and_then(J::as_array)
        .unwrap_or_default()
    {
        let (slug, owner, repo) = (entry.text("slug"), entry.text("owner"), entry.text("repo"));
        if !valid_slug(slug) || owner.is_empty() || repo.is_empty() {
            continue;
        }
        if out.iter().any(|l| l.slug == slug) {
            continue;
        }
        out.push(Linked {
            slug: slug.to_string(),
            owner: owner.to_string(),
            repo: repo.to_string(),
        });
    }
    out
}

/// spec-wave's `linkRepository` on the value. `Ok(false)`: it is linked
/// already, nothing to do.
pub fn link_repository(config: &mut J, slug: &str, target: &RepoRef) -> Result<bool, String> {
    if config.text("role").eq_ignore_ascii_case("code") {
        return Err(
            "this is a code repository (role \"code\"): the link is recorded in the hub".into(),
        );
    }
    if !valid_slug(slug) {
        return Err(format!(
            "\"{slug}\" is not a slug: lower case, [a-z0-9-], up to 39 characters, starting with a letter or a digit"
        ));
    }
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    if same(config.text("owner"), &target.owner) && same(config.text("repo"), &target.repo) {
        return Err(format!(
            "{} is the hub itself: a hub is not linked to itself",
            target.slug()
        ));
    }
    let current = code_repositories(config);
    if let Some(by_slug) = current.iter().find(|l| l.slug == slug) {
        if same(&by_slug.owner, &target.owner) && same(&by_slug.repo, &target.repo) {
            return Ok(false);
        }
        return Err(format!(
            "the slug \"{slug}\" already names {}/{} and never changes (it is in the labels repo:{slug}). Use another slug, or unlink it first",
            by_slug.owner, by_slug.repo
        ));
    }
    if let Some(by_repo) = current
        .iter()
        .find(|l| same(&l.owner, &target.owner) && same(&l.repo, &target.repo))
    {
        return Err(format!(
            "{} is linked already as \"{}\"",
            target.slug(),
            by_repo.slug
        ));
    }
    // the entries stay as the file has them: another tool may keep more
    // than these three keys
    let mut list = match config.get("repositories") {
        Some(J::Arr(list)) => list.clone(),
        _ => Vec::new(),
    };
    list.push(J::obj([
        ("slug", J::s(slug)),
        ("owner", J::s(&target.owner)),
        ("repo", J::s(&target.repo)),
    ]));
    config.set("repositories", J::Arr(list));
    Ok(true)
}

/// spec-wave's `unlinkRepository`. The labels `repo:<slug>` on issues
/// are history and are not touched.
pub fn unlink_repository(config: &mut J, slug: &str) -> Result<(), String> {
    if !code_repositories(config).iter().any(|l| l.slug == slug) {
        return Err(format!("no repository is linked with the slug \"{slug}\""));
    }
    let list: Vec<J> = config
        .get("repositories")
        .and_then(J::as_array)
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry.text("slug") != slug)
        .cloned()
        .collect();
    config.set("repositories", J::Arr(list));
    Ok(())
}

/// The label a linked repository's items carry: one color and one
/// description, as spec-wave's `repoLabelSpec`.
pub fn repo_label(slug: &str) -> Label {
    Label {
        name: format!("repo:{slug}"),
        color: "0e8a16".into(),
        description: format!("Story toca o repositório {slug}"),
    }
}

/// The hub of a folder, refusing a code repository with where the link
/// lives.
pub fn hub_only(local: &Local) -> Result<RepoRef, String> {
    if local.is_code() {
        let hub = local
            .config
            .get("hub")
            .map(|h| format!(" {}/{}", h.text("owner"), h.text("repo")))
            .unwrap_or_default();
        return Err(format!(
            "{} is a code repository: the link is recorded in the hub{hub}",
            local.repo().map(|r| r.slug()).unwrap_or_default()
        ));
    }
    local
        .repo()
        .ok_or_else(|| format!("{CONFIG_FILE} names no owner/repo"))
}

/// Whether gh's login can read a repository: a slug that points nowhere
/// would only show at the first Story.
pub fn reachable(tools: &Tools, cwd: &Path, target: &RepoRef) -> Result<(), String> {
    gh(
        tools,
        cwd,
        &["api", &format!("repos/{}", target.slug())],
        "gh api (repository)",
    )
    .map(|_| ())
    .map_err(|e| {
        if e.contains("404") || e.to_lowercase().contains("not found") {
            format!(
                "{} could not be read: it does not exist, or gh's login does not see it",
                target.slug()
            )
        } else {
            format!("{} could not be read: {e}", target.slug())
        }
    })
}

// -------------------------------------------------------------- labels

/// A label of a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub name: String,
    pub color: String,
    pub description: String,
}

pub fn list_labels(tools: &Tools, cwd: &Path, repo: &str) -> Result<Vec<Label>, String> {
    let out = gh(
        tools,
        cwd,
        &[
            "label",
            "list",
            "-R",
            repo,
            "--limit",
            "500",
            "--json",
            "name,color,description",
        ],
        "gh label list",
    )?;
    let text = |l: &Value, k: &str| {
        l.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Ok(json(&out, "gh label list")?
        .as_array()
        .map(|list| {
            list.iter()
                .map(|l| Label {
                    name: text(l, "name"),
                    color: text(l, "color"),
                    description: text(l, "description"),
                })
                .collect()
        })
        .unwrap_or_default())
}

fn create_label(tools: &Tools, cwd: &Path, repo: &str, l: &Label) -> Result<(), String> {
    gh(
        tools,
        cwd,
        &[
            "label",
            "create",
            &l.name,
            "-R",
            repo,
            "--color",
            &l.color,
            "--description",
            &l.description,
        ],
        "gh label create",
    )
    .map(|_| ())
}

/// spec-wave's `allLabelsFor`: the flow's labels, then one per model
/// alias (`ai.modelAliases`) and one per extra track of the fleet
/// (`devAgent.queues`). The last two come from the file: treating them
/// as unknown would make an update delete a model override or a whole
/// queue.
pub fn wanted_labels(config: &J) -> Vec<Label> {
    let mut out: Vec<Label> = init::all_labels()
        .into_iter()
        .map(|(name, color, description)| Label {
            name: name.to_string(),
            color: color.to_string(),
            description: description.to_string(),
        })
        .collect();
    if let Some(J::Obj(aliases)) = config.get("ai").and_then(|ai| ai.get("modelAliases")) {
        for (alias, model) in aliases {
            let model = model.as_str().unwrap_or("").trim();
            if alias.trim().is_empty() || model.is_empty() {
                continue;
            }
            out.push(Label {
                name: format!("spec-wave:model:{alias}"),
                color: "5319E7".into(),
                description: format!("Gera esta issue com {model}"),
            });
        }
    }
    let mut seen: Vec<&str> = Vec::new();
    for queue in config
        .get("devAgent")
        .and_then(|d| d.get("queues"))
        .and_then(J::as_array)
        .unwrap_or_default()
    {
        let q = queue.as_str().unwrap_or("").trim();
        if q.is_empty() || q == "dev-agent" || seen.contains(&q) {
            continue;
        }
        seen.push(q);
        out.push(Label {
            name: format!("spec-wave:{q}"),
            color: "5319E7".into(),
            description: format!("Enfileira a issue para a trilha \"{q}\" do dev-agent"),
        });
    }
    out
}

/// What an update would do to the labels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelDiff {
    pub missing: Vec<Label>,
    pub changed: Vec<Label>,
    /// `spec-wave:*` labels the repository has and the flow no longer
    /// knows. Only that namespace: the team's labels are not ours.
    pub orphan: Vec<String>,
}

impl LabelDiff {
    pub fn total(&self) -> usize {
        self.missing.len() + self.changed.len() + self.orphan.len()
    }
}

/// spec-wave's `diffLabels`. The API answers a color in lower case and
/// the definitions hold it in upper case.
pub fn diff_labels(existing: &[Label], wanted: &[Label]) -> LabelDiff {
    let mut diff = LabelDiff::default();
    for want in wanted {
        match existing.iter().find(|l| l.name == want.name) {
            None => diff.missing.push(want.clone()),
            Some(have)
                if !have.color.eq_ignore_ascii_case(&want.color)
                    || have.description != want.description =>
            {
                diff.changed.push(want.clone())
            }
            Some(_) => {}
        }
    }
    diff.orphan = existing
        .iter()
        .filter(|l| l.name.starts_with("spec-wave:") && !wanted.iter().any(|w| w.name == l.name))
        .map(|l| l.name.clone())
        .collect();
    diff
}

/// spec-wave's `shouldDeleteOrphanLabel`. Deleting a label takes it off
/// every issue and cannot be undone, so "could not count" refuses as
/// "in use" does.
pub fn may_delete_orphan(in_use: Option<usize>, force: bool) -> Result<(), String> {
    match in_use {
        _ if force => Ok(()),
        None => Err("its use could not be confirmed: kept, to be safe".into()),
        Some(0) => Ok(()),
        Some(n) => Err(format!("it is on {n} open issue(s): NOT removed")),
    }
}

fn open_with_label(tools: &Tools, cwd: &Path, repo: &str, label: &str) -> Option<usize> {
    let out = gh(
        tools,
        cwd,
        &[
            "issue", "list", "-R", repo, "--label", label, "--state", "open", "--limit", "200",
            "--json", "number",
        ],
        "gh issue list",
    )
    .ok()?;
    json(&out, "gh issue list").ok()?.as_array().map(Vec::len)
}

/// Applies a label diff, one label at a time, and says what happened to
/// each: a failure is a line and the rest goes on, as in spec-wave.
pub fn apply_labels(
    tools: &Tools,
    cwd: &Path,
    repo: &str,
    diff: &LabelDiff,
    force: bool,
    say: &mut dyn FnMut(String),
) -> LabelsDone {
    let mut done = LabelsDone::default();
    for l in &diff.missing {
        match create_label(tools, cwd, repo, l) {
            Ok(()) => {
                done.created.push(l.name.clone());
                say(format!("label created: {}", l.name))
            }
            Err(e) => say(format!("! label {} was not created: {e}", l.name)),
        }
    }
    for l in &diff.changed {
        match gh(
            tools,
            cwd,
            &[
                "label",
                "edit",
                &l.name,
                "-R",
                repo,
                "--color",
                &l.color,
                "--description",
                &l.description,
            ],
            "gh label edit",
        ) {
            Ok(_) => {
                done.updated.push(l.name.clone());
                say(format!("label updated: {}", l.name))
            }
            Err(e) => say(format!("! label {} was not updated: {e}", l.name)),
        }
    }
    for name in &diff.orphan {
        let in_use = if force {
            Some(0)
        } else {
            open_with_label(tools, cwd, repo, name)
        };
        if let Err(why) = may_delete_orphan(in_use, force) {
            say(format!(
                "! label {name}: {why}. --force-labels removes it all the same"
            ));
            continue;
        }
        match delete_label(tools, cwd, repo, name) {
            Ok(_) => {
                done.removed.push(name.clone());
                say(format!("discontinued label removed: {name}"))
            }
            Err(e) => say(format!("! label {name} was not removed: {e}")),
        }
    }
    done
}

/// `Ok(false)`: it was not there.
fn delete_label(tools: &Tools, cwd: &Path, repo: &str, name: &str) -> Result<bool, String> {
    match gh(
        tools,
        cwd,
        &["label", "delete", name, "-R", repo, "--yes"],
        "gh label delete",
    ) {
        Ok(_) => Ok(true),
        Err(e) if e.contains("404") || e.to_lowercase().contains("not found") => Ok(false),
        Err(e) => Err(e),
    }
}

/// `repo link`'s label: created when the hub lacks it.
pub fn ensure_label(tools: &Tools, cwd: &Path, repo: &str, label: &Label) -> Result<bool, String> {
    if list_labels(tools, cwd, repo)?
        .iter()
        .any(|l| l.name == label.name)
    {
        return Ok(false);
    }
    create_label(tools, cwd, repo, label).map(|_| true)
}

// ------------------------------------------------------------- refresh

/// One option of the plan for `Etapa`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageOption {
    pub name: String,
    pub color: String,
    /// The option's id when it is there. **It travels with it**:
    /// `updateProjectV2Field` replaces the set of options, and what
    /// ties an item to an option is the id, not the name. An option sent
    /// without its id is made again with a new one, and every item that
    /// was on it loses its stage, silently.
    pub id: Option<String>,
}

/// spec-wave's `planStageSync`: additive on purpose. Nothing is removed,
/// neither an invented column nor a discontinued stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageSync {
    pub missing: Vec<String>,
    /// Columns the board has and the flow does not know: they go last,
    /// in the order they had.
    pub preserved: Vec<String>,
    pub ordered: Vec<StageOption>,
}

pub fn plan_stage_sync(current: &[(String, String)]) -> StageSync {
    let id_of = |name: &str| {
        current
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, id)| id.clone())
    };
    let missing = STAGE_ORDER
        .iter()
        .filter(|s| id_of(s).is_none())
        .map(|s| s.to_string())
        .collect();
    let preserved: Vec<String> = current
        .iter()
        .map(|(n, _)| n.clone())
        .filter(|n| !STAGE_ORDER.contains(&n.as_str()))
        .collect();
    let mut ordered: Vec<StageOption> = STAGE_ORDER
        .iter()
        .zip(init::STAGE_COLORS)
        .map(|(name, color)| StageOption {
            name: name.to_string(),
            color: color.to_string(),
            id: id_of(name),
        })
        .collect();
    ordered.extend(preserved.iter().map(|name| StageOption {
        name: name.clone(),
        color: "GRAY".into(),
        id: id_of(name),
    }));
    StageSync {
        missing,
        preserved,
        ordered,
    }
}

/// The `singleSelectOptions` literal of a sync, each option with its id.
pub fn stage_options_literal(options: &[StageOption]) -> String {
    let lit = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    let each: Vec<String> = options
        .iter()
        .map(|o| {
            format!(
                "{{{}name:{},color:{},description:\"\"}}",
                o.id.as_ref()
                    .map(|id| format!("id:{},", lit(id)))
                    .unwrap_or_default(),
                lit(&o.name),
                o.color
            )
        })
        .collect();
    format!("[{}]", each.join(","))
}

/// What reading the board again showed after a sync.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncCheck {
    /// Options that were there and are gone.
    pub lost: Vec<String>,
    /// Options that are there with another id: their items lost the
    /// stage.
    pub recreated: Vec<String>,
    pub still_missing: Vec<String>,
}

pub fn check_sync(before: &[(String, String)], after: &[(String, String)]) -> SyncCheck {
    let now = |name: &str| after.iter().find(|(n, _)| n == name).map(|(_, id)| id);
    SyncCheck {
        lost: before
            .iter()
            .filter(|(n, _)| now(n).is_none())
            .map(|(n, _)| n.clone())
            .collect(),
        recreated: before
            .iter()
            .filter(|(n, id)| now(n).is_some_and(|new| new != id))
            .map(|(n, _)| n.clone())
            .collect(),
        still_missing: STAGE_ORDER
            .iter()
            .filter(|s| now(s).is_none())
            .map(|s| s.to_string())
            .collect(),
    }
}

/// The board of the file, read now.
pub fn read_board(tools: &Tools, local: &Local) -> Result<BoardRead, String> {
    let id = local
        .config
        .get("project")
        .map(|p| p.text("id"))
        .unwrap_or("");
    if id.is_empty() {
        return Err(format!(
            "{CONFIG_FILE} has no board id (project.id): run `agent-mux project init --board N` in a folder without the file, or add it by hand"
        ));
    }
    init::read_board(tools, &local.root, id)
        .map_err(|e| format!("the board {id} could not be read (it may have been deleted): {e}"))
}

/// Rewrites the options of `Etapa` with the plan and reads the board
/// again. The check afterwards is part of the write, not a courtesy.
pub fn sync_stages(
    tools: &Tools,
    local: &Local,
    board: &BoardRead,
    plan: &StageSync,
) -> Result<(BoardRead, SyncCheck), String> {
    let (_, field, before) = board
        .select(FIELD_STAGE)
        .ok_or_else(|| format!("the board has no field `{FIELD_STAGE}`: nothing to synchronize"))?;
    graphql(
        tools,
        &local.root,
        &format!(
            "mutation($field:ID!){{updateProjectV2Field(input:{{fieldId:$field,singleSelectOptions:{}}}){{projectV2Field{{... on ProjectV2SingleSelectField{{id name}}}}}}}}",
            stage_options_literal(&plan.ordered)
        ),
        &[("field", field)],
    )
    .map_err(|e| format!("the field `{FIELD_STAGE}` was not updated: {e}"))?;
    let after = init::read_board(tools, &local.root, &board.id)?;
    let now = after
        .select(FIELD_STAGE)
        .map(|(_, _, options)| options.clone())
        .unwrap_or_default();
    let check = check_sync(before, &now);
    Ok((after, check))
}

/// The `project.fields` of the file for a board: every single-select
/// field in the board's order, each with its id and its options by name.
pub fn fields_json(board: &BoardRead) -> J {
    J::Obj(
        board
            .selects
            .iter()
            .map(|(name, id, options)| {
                (
                    name.clone(),
                    J::obj([
                        ("id", J::s(id)),
                        (
                            "options",
                            J::Obj(
                                options
                                    .iter()
                                    .map(|(n, id)| (n.clone(), J::s(id)))
                                    .collect(),
                            ),
                        ),
                    ]),
                )
            })
            .collect(),
    )
}

/// What spec-wave's `refresh --config` and `update` write: the version,
/// the board as it is now (the older loose `etapaFieldId` and
/// `stageOptions` dropped) and `refreshedAt`. A code repository has no
/// board: only its version changes.
pub fn regenerate(config: &mut J, board: Option<&BoardRead>, now: &str) {
    config.set("version", J::s(CLI_VERSION));
    let Some(board) = board else { return };
    let mut project = config.get("project").cloned().unwrap_or(J::Obj(vec![]));
    if !matches!(project, J::Obj(_)) {
        project = J::Obj(vec![]);
    }
    project.remove("etapaFieldId");
    project.remove("stageOptions");
    project.set("title", J::s(&board.title));
    project.set("url", J::s(&board.url));
    project.set("id", J::s(&board.id));
    project.set("number", J::n(board.number));
    project.set("fields", fields_json(board));
    config.set("project", project);
    config.set("refreshedAt", J::s(now));
}

// -------------------------------------------------------------- update

/// Why the file is out of date, and whether it can be brought up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stale {
    pub reason: String,
    /// A hub with no `project.id` cannot be regenerated.
    pub can_apply: bool,
}

/// spec-wave's test: another version, or a hub's file with no
/// `project.fields` (the older format).
pub fn config_stale(local: &Local) -> Option<Stale> {
    let project = local.config.get("project");
    let legacy =
        !local.is_code() && !matches!(project.and_then(|p| p.get("fields")), Some(J::Obj(_)));
    let version = local.config.text("version");
    if version == CLI_VERSION && !legacy {
        return None;
    }
    Some(Stale {
        reason: if legacy {
            "the older format (no project.fields)".to_string()
        } else {
            format!(
                "version {} ≠ {CLI_VERSION}",
                if version.is_empty() { "?" } else { version }
            )
        },
        can_apply: local.is_code() || project.is_some_and(|p| !p.text("id").is_empty()),
    })
}

/// A file that travels in the pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrFile {
    pub path: String,
    pub reason: String,
    pub content: String,
    /// The agent whose skill copy this is, for a skill's file.
    pub agent: Option<String>,
}

/// An update by pull request (spec §44.1): what was read of the base.
#[derive(Debug, Clone, Default)]
pub struct PrPlan {
    pub branch: String,
    pub base: String,
    /// The branch is already on the remote: the commit is added to it.
    pub exists: bool,
    /// The flow's files that differ from the template on the base.
    pub files: Vec<PrFile>,
    /// The files of skill copies the base versions.
    pub skill_files: Vec<PrFile>,
    /// The file on the base; `None` when the base does not version it.
    pub remote_config: Option<String>,
    /// Whether the file travels, as far as the plan can say.
    pub config: Decision,
    pub config_in_pr: Option<bool>,
}

impl PrPlan {
    /// The agents whose copy is in the commit, in the order found.
    pub fn agents_in_pr(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for f in &self.skill_files {
            if let Some(a) = &f.agent
                && !out.contains(a)
            {
                out.push(a.clone());
            }
        }
        out
    }
}

/// How an update by pull request was asked for.
#[derive(Debug, Clone, Default)]
pub struct PrAsk {
    pub branch: String,
    pub config_in_pr: Option<bool>,
    pub skill_in_pr: Option<bool>,
}

/// The plan of `project update`.
#[derive(Debug, Clone, Default)]
pub struct UpdatePlan {
    pub stale: Option<Stale>,
    /// The regenerated file, when it can be.
    pub config: Option<Change>,
    /// The flow's files in the checkout; empty in a pull request's plan,
    /// where they are compared with the base instead.
    pub files: Vec<files::FilePlan>,
    pub labels: LabelDiff,
    /// The copies of spec-wave's skill that are not this version's.
    pub skills: Vec<skill_copy::Job>,
    pub pr: Option<PrPlan>,
    /// A pull request was asked for and cannot be prepared: nothing is
    /// done in its place.
    pub refused: Option<String>,
    /// Reads that failed: each is a line, and its part is left out.
    pub warnings: Vec<String>,
}

/// What `update` is asked to leave alone.
#[derive(Debug, Clone, Copy, Default)]
pub struct Skip {
    pub config: bool,
    pub files: bool,
    pub labels: bool,
    pub skill: bool,
}

/// What `update` was asked.
#[derive(Debug, Clone, Default)]
pub struct UpdateAsk {
    pub skip: Skip,
    /// The skill copies of the home folder, not the repository's.
    pub global: bool,
    pub pr: Option<PrAsk>,
}

impl UpdatePlan {
    pub fn files_to_write(&self) -> usize {
        self.files
            .iter()
            .filter(|f| matches!(f.state, files::State::Write | files::State::Differs))
            .count()
    }

    /// The files the pull request would carry, the file included.
    pub fn pr_files(&self) -> usize {
        self.pr.as_ref().map_or(0, |p| {
            p.files.len() + p.skill_files.len() + usize::from(p.config.included)
        })
    }

    pub fn total(&self) -> usize {
        usize::from(self.config.as_ref().is_some_and(Change::changed))
            + self.files_to_write()
            + self.labels.total()
            + self.skills.len()
            + self.pr.as_ref().map_or(0, |p| {
                p.files.len()
                    // a file that only differs from the base is work too
                    + usize::from(p.config.included && self.config.is_none())
            })
    }

    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.skills.is_empty() {
            out.push("spec-wave's skill, on this machine:".to_string());
            let in_pr = self
                .pr
                .as_ref()
                .map(PrPlan::agents_in_pr)
                .unwrap_or_default();
            for j in &self.skills {
                out.push(format!(
                    "  write     {} ({}){}",
                    j.dest.display(),
                    j.reason,
                    if in_pr.iter().any(|a| a == j.target.name) {
                        "; also in the pull request"
                    } else {
                        ""
                    }
                ));
            }
        }
        if let Some(stale) = &self.stale {
            out.push(format!("{CONFIG_FILE}:"));
            out.push(format!(
                "  update    {}{}",
                stale.reason,
                if stale.can_apply {
                    ""
                } else {
                    " (no project.id: it cannot be regenerated)"
                }
            ));
        }
        if self.files_to_write() > 0 {
            out.push("Files, in the checkout:".to_string());
            for f in &self.files {
                match f.state {
                    files::State::Write => out.push(format!("  write     {} (absent)", f.path)),
                    files::State::Differs => {
                        out.push(format!("  replace   {} (not the template)", f.path))
                    }
                    _ => {}
                }
            }
        }
        if let Some(pr) = &self.pr {
            out.push(format!(
                "Pull request ({} → {}){}:",
                pr.branch,
                pr.base,
                if pr.exists {
                    ", a branch that is already on the remote: the commit is added to it"
                } else {
                    ""
                }
            ));
            for f in pr.files.iter().chain(&pr.skill_files) {
                out.push(format!(
                    "  send      {} ({}{})",
                    f.path,
                    f.reason,
                    match &f.agent {
                        Some(a) => format!(" — skill {a}"),
                        None => String::new(),
                    }
                ));
            }
            out.push(format!(
                "  {}  {CONFIG_FILE} ({})",
                if pr.config.included {
                    "send    "
                } else {
                    "leave   "
                },
                pr.config.reason
            ));
            if self.pr_files() == 0 {
                out.push("  nothing to send: no branch is created".to_string());
            }
        }
        if self.labels.total() > 0 {
            out.push("Labels, on GitHub:".to_string());
            let names = |l: &[Label]| {
                l.iter()
                    .map(|l| l.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            if !self.labels.missing.is_empty() {
                out.push(format!("  create    {}", names(&self.labels.missing)));
            }
            if !self.labels.changed.is_empty() {
                out.push(format!("  update    {}", names(&self.labels.changed)));
            }
            if !self.labels.orphan.is_empty() {
                out.push(format!(
                    "  remove    {} (discontinued; one on an open issue is kept)",
                    self.labels.orphan.join(", ")
                ));
            }
        }
        out.extend(self.warnings.iter().map(|w| format!("! {w}")));
        out
    }
}

/// Reads the base for an update by pull request: the flow's files, the
/// file itself and the skill copies the base versions. Writes nothing.
fn pr_plan(local: &Local, ask: &PrAsk, skills: &[skill_copy::Job]) -> Result<PrPlan, String> {
    let root = &local.root;
    let base = crate::factory::deliver::default_branch(root)?;
    if ask.branch == base {
        return Err(format!(
            "{:?} is the repository's default branch: a pull request needs another",
            ask.branch
        ));
    }
    let wanted = files::wanted(
        local.role(),
        files::Want {
            workflows: true,
            tech_context: false,
        },
    );
    let skill_wanted: Vec<(String, skill_copy::RepoFile)> = skills
        .iter()
        .flat_map(|j| {
            skill_copy::repo_files(j, root)
                .into_iter()
                .map(|f| (j.target.name.to_string(), f))
        })
        .collect();
    let mut paths: Vec<String> = wanted.iter().map(|(p, _, _)| p.clone()).collect();
    paths.push(CONFIG_FILE.to_string());
    paths.extend(skill_wanted.iter().map(|(_, f)| f.rel.clone()));
    let mut remote = deliver::read_files(root, &base, &paths)?.into_iter();
    let mut plan = PrPlan {
        branch: ask.branch.clone(),
        exists: deliver::on_remote(root, &ask.branch)?,
        config_in_pr: ask.config_in_pr,
        ..Default::default()
    };
    for (path, content, _) in wanted {
        let reason = match remote.next().flatten() {
            None => "ausente",
            Some(have) if have != content => "desatualizado",
            Some(_) => continue,
        };
        plan.files.push(PrFile {
            path,
            reason: reason.to_string(),
            content,
            agent: None,
        });
    }
    plan.remote_config = remote.next().flatten();
    for (agent, file) in skill_wanted {
        let have = remote.next().flatten();
        let desired = match file.content {
            skill_copy::RepoContent::Whole(text) => text,
            // the block goes into what the base has, not into the local
            // file: its uncommitted edits are nobody's to publish
            skill_copy::RepoContent::Block(block) => {
                skill_copy::merge_agents_content(have.as_deref().unwrap_or(""), &block)
            }
        };
        let d = prb::decide_skill_in_pr(have.as_deref(), Some(&desired), ask.skill_in_pr);
        if d.included {
            plan.skill_files.push(PrFile {
                path: file.rel,
                reason: d.reason,
                content: desired,
                agent: Some(agent),
            });
        }
    }
    plan.base = base;
    Ok(plan)
}

/// Reads everything `update` compares. Writes nothing.
pub fn update_plan(tools: &Tools, local: &Local, ask: &UpdateAsk, now: &str) -> UpdatePlan {
    let skip = ask.skip;
    let mut plan = UpdatePlan::default();
    if !skip.skill {
        let base = if ask.global {
            match std::env::var_os("HOME") {
                Some(home) => Some(PathBuf::from(home)),
                None => {
                    plan.warnings
                        .push("no home folder: the skill copies were not compared".into());
                    None
                }
            }
        } else {
            Some(local.root.clone())
        };
        if let Some(base) = base {
            plan.skills = skill_copy::detect(&base, ask.global);
        }
    }
    if !skip.config {
        plan.stale = config_stale(local);
        if plan.stale.as_ref().is_some_and(|s| s.can_apply) {
            let board = if local.is_code() {
                Ok(None)
            } else {
                read_board(tools, local).map(Some)
            };
            match board {
                Ok(board) => match cf::plan(&local.path, |c| {
                    regenerate(c, board.as_ref(), now);
                    Ok(())
                }) {
                    Ok(change) => plan.config = Some(change),
                    Err(e) => plan.warnings.push(e),
                },
                Err(e) => plan
                    .warnings
                    .push(format!("{CONFIG_FILE} is left as it is: {e}")),
            }
        }
    }
    let mut by_pr = false;
    if let Some(pr) = ask.pr.as_ref().filter(|_| !skip.files) {
        match pr_plan(local, pr, &plan.skills) {
            Ok(mut read) => {
                read.config = if skip.config {
                    Decision {
                        included: false,
                        reason: "--skip-config".into(),
                    }
                } else {
                    prb::decide_config_in_pr(
                        read.remote_config.as_deref(),
                        std::fs::read_to_string(&local.path).ok().as_deref(),
                        plan.config.is_some(),
                        pr.config_in_pr,
                    )
                };
                plan.pr = Some(read);
                by_pr = true;
            }
            Err(e) => {
                plan.refused = Some(format!("the pull request cannot be prepared: {e}"));
                return plan;
            }
        }
    } else if ask.pr.is_some() {
        plan.warnings.push(
            "--pr with --skip-files does nothing: the pull request is there for the files".into(),
        );
    }
    if !skip.files && !by_pr {
        plan.files = files::plan(
            &local.root,
            local.role(),
            files::Want {
                workflows: true,
                tech_context: false,
            },
        );
    }
    // a code repository's labels are its hub's
    if !skip.labels && !local.is_code() {
        match local.repo() {
            Some(repo) => match list_labels(tools, &local.root, &repo.slug()) {
                Ok(existing) => plan.labels = diff_labels(&existing, &wanted_labels(&local.config)),
                Err(e) => plan
                    .warnings
                    .push(format!("the labels were not compared: {e}")),
            },
            None => plan.warnings.push(format!(
                "{CONFIG_FILE} names no owner/repo: the labels were not compared"
            )),
        }
    }
    plan
}

/// The branch the checkout is on; `None` when it is on none.
fn current_branch(root: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(root)
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !name.is_empty() && name != "HEAD").then_some(name)
}

/// Applies an update: the skill copies on this machine, the labels on
/// GitHub, then the files: in the checkout, or in one commit offered as
/// a pull request. The file is written last, and in a pull request that
/// carries it only after the push, so a push that failed does not leave
/// it ahead of the repository.
pub fn update_write(
    tools: &Tools,
    local: &Local,
    plan: &UpdatePlan,
    force_labels: bool,
    scratch: &Path,
    say: &mut dyn FnMut(String),
) -> Result<(), String> {
    for job in &plan.skills {
        match skill_copy::apply(job) {
            Ok(()) => say(format!("skill written: {}", job.target.name)),
            Err(e) => say(format!(
                "! skill ({}) was not written: {e}",
                job.target.name
            )),
        }
    }
    let mut labels = LabelsDone::default();
    if plan.labels.total() > 0
        && let Some(repo) = local.repo()
    {
        labels = apply_labels(
            tools,
            &local.root,
            &repo.slug(),
            &plan.labels,
            force_labels,
            say,
        );
    }
    let write_config = |say: &mut dyn FnMut(String)| -> Result<(), String> {
        if let Some(change) = &plan.config
            && cf::write(&local.path, change)?
        {
            say(format!("{CONFIG_FILE} updated (v{CLI_VERSION})"));
        }
        Ok(())
    };
    let Some(pr) = &plan.pr else {
        for path in files::write_with(&local.root, &plan.files, true)? {
            say(format!("file written: {path}"));
        }
        return write_config(say);
    };
    // the decision again, now with the text that will be on disk
    let desired = match &plan.config {
        Some(change) => Some(change.after.clone()),
        None => std::fs::read_to_string(&local.path).ok(),
    };
    let config = if pr.config.reason == "--skip-config" {
        pr.config.clone()
    } else {
        prb::decide_config_in_pr(
            pr.remote_config.as_deref(),
            desired.as_deref(),
            false,
            pr.config_in_pr,
        )
    };
    if !config.included {
        write_config(say)?;
    }
    let mut sent: Vec<Sent> = Vec::new();
    let mut contents: Vec<(String, String)> = Vec::new();
    for f in pr.files.iter().chain(&pr.skill_files) {
        sent.push(Sent {
            path: f.path.clone(),
            reason: match &f.agent {
                Some(a) => format!("{} — skill {a}", f.reason),
                None => f.reason.clone(),
            },
        });
        contents.push((f.path.clone(), f.content.clone()));
    }
    if let (true, Some(text)) = (config.included, &desired) {
        sent.push(Sent {
            path: CONFIG_FILE.to_string(),
            reason: config.reason.clone(),
        });
        contents.push((CONFIG_FILE.to_string(), text.clone()));
    }
    if contents.is_empty() {
        say("nothing to send in a pull request: no file of the repository differs".into());
        return Ok(());
    }
    let in_pr = pr.agents_in_pr();
    let local_only: Vec<String> = plan
        .skills
        .iter()
        .map(|j| j.target.name.to_string())
        .filter(|n| !in_pr.contains(n))
        .collect();
    let body = prb::compose_pr_body(&prb::Body {
        version: CLI_VERSION,
        base: &pr.base,
        branch: &pr.branch,
        files: &sent,
        config: (pr.config.reason != "--skip-config").then_some(&config),
        labels: Some(&labels),
        skill_in_pr: &in_pr,
        skill_local: &local_only,
    });
    let done = deliver::publish_change(
        tools,
        &local.root,
        scratch,
        &deliver::ChangeSet {
            branch: &pr.branch,
            files: &contents,
            removals: &[],
            message: &prb::build_commit_message(CLI_VERSION, &sent),
            title: &prb::compose_pr_title(CLI_VERSION),
            body: &body,
        },
    )
    .map_err(|e| format!("the files were not sent to {:?}: {e}", pr.branch))?;
    match &done.commit {
        Some(sha) => say(format!(
            "commit {} pushed to {} ({} file(s))",
            &sha[..sha.len().min(7)],
            done.branch,
            contents.len()
        )),
        None => say(format!(
            "{} already holds these changes: no new commit",
            done.branch
        )),
    }
    match (&done.pr_url, &done.pr_error) {
        (Some(url), _) if done.pr_created => say(format!("pull request opened: {url}")),
        (Some(url), _) => say(format!("pull request already open: {url}")),
        (None, Some(e)) => say(format!(
            "! the commit was pushed and the pull request was not opened: {e}"
        )),
        (None, None) => say(format!(
            "{} has nothing beyond {} and no open pull request: nothing to review",
            done.branch, done.base
        )),
    }
    if config.included {
        write_config(say)?;
        say(prb::cleanup_hint(
            CONFIG_FILE,
            &done.base,
            current_branch(&local.root).as_deref(),
        ));
    }
    Ok(())
}

// ----------------------------------------------------------- uninstall

/// What `uninstall` is asked to keep.
#[derive(Debug, Clone, Copy, Default)]
pub struct Keep {
    pub labels: bool,
    pub files: bool,
    pub config: bool,
}

/// The plan of `project uninstall`. The board is never part of it: its
/// history would go with it.
#[derive(Debug, Clone, Default)]
pub struct UninstallPlan {
    pub repo: String,
    /// The flow's labels the repository has.
    pub labels: Vec<String>,
    /// The flow's files that are in the checkout, and whether each is
    /// the template still.
    pub files: Vec<(String, bool)>,
    pub config: Option<PathBuf>,
    /// With `--pr`: the flow's files that are on the base, removed there
    /// by pull request (spec §44.3). The checkout is then left alone.
    pub pr: Option<UninstallPr>,
    /// A pull request was asked for and cannot be prepared: nothing is
    /// done in its place.
    pub refused: Option<String>,
    pub warnings: Vec<String>,
}

/// The pull request that removes the flow's files from the repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UninstallPr {
    pub branch: String,
    pub base: String,
    pub exists: bool,
    pub paths: Vec<String>,
}

impl UninstallPlan {
    pub fn total(&self) -> usize {
        self.labels.len()
            + self.files.len()
            + usize::from(self.config.is_some())
            + self.pr.as_ref().map_or(0, |p| p.paths.len())
    }

    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.labels.is_empty() {
            out.push(format!(
                "Labels, on GitHub ({}): deleting a label takes it off EVERY issue that has it, and that cannot be undone",
                self.labels.len()
            ));
            out.push(format!("  delete    {}", self.labels.join(", ")));
        }
        if !self.files.is_empty() {
            out.push("Files, in the checkout:".to_string());
            for (path, same) in &self.files {
                out.push(format!(
                    "  remove    {path}{}",
                    if *same {
                        ""
                    } else {
                        " (edited since it was installed)"
                    }
                ));
            }
        }
        if let Some(pr) = &self.pr {
            out.push(format!(
                "Pull request ({} → {}){}:",
                pr.branch,
                pr.base,
                if pr.exists {
                    ", a branch that is already on the remote: the commit is added to it"
                } else {
                    ""
                }
            ));
            for path in &pr.paths {
                out.push(format!("  remove    {path}"));
            }
            if pr.paths.is_empty() {
                out.push("  none of the flow's files is on the base: no branch is created".into());
            }
        }
        if let Some(path) = &self.config {
            out.push(format!("  remove    {}", path.display()));
        }
        out.extend(self.warnings.iter().map(|w| format!("! {w}")));
        out.push(
            "The GitHub Project (the board) is NOT deleted: remove it by hand if you want.".into(),
        );
        out
    }
}

/// Reads the base for the pull request that removes the flow's files.
fn uninstall_pr(local: &Local, branch: &str) -> Result<UninstallPr, String> {
    let root = &local.root;
    let base = crate::factory::deliver::default_branch(root)?;
    if branch == base {
        return Err(format!(
            "{branch:?} is the repository's default branch: a pull request needs another"
        ));
    }
    let paths: Vec<String> = files::wanted(
        local.role(),
        files::Want {
            workflows: true,
            tech_context: false,
        },
    )
    .into_iter()
    .map(|(p, _, _)| p)
    .collect();
    let there = deliver::read_files(root, &base, &paths)?;
    Ok(UninstallPr {
        branch: branch.to_string(),
        exists: deliver::on_remote(root, branch)?,
        paths: paths
            .into_iter()
            .zip(there)
            .filter_map(|(p, have)| have.map(|_| p))
            .collect(),
        base,
    })
}

/// `pr` is the branch of `--pr`: the files are then removed on the base
/// by pull request, and the checkout's are left for the merge.
pub fn uninstall_plan(tools: &Tools, local: &Local, keep: Keep, pr: Option<&str>) -> UninstallPlan {
    let mut plan = UninstallPlan {
        repo: local.repo().map(|r| r.slug()).unwrap_or_default(),
        ..Default::default()
    };
    let mut by_pr = false;
    if let Some(branch) = pr.filter(|_| !keep.files) {
        match uninstall_pr(local, branch) {
            Ok(read) => {
                plan.pr = Some(read);
                by_pr = true;
            }
            Err(e) => {
                plan.refused = Some(format!("the pull request cannot be prepared: {e}"));
                return plan;
            }
        }
    }
    if !keep.labels && !local.is_code() {
        if plan.repo.is_empty() {
            plan.warnings.push(format!(
                "{CONFIG_FILE} names no owner/repo: no label is removed"
            ));
        } else {
            match list_labels(tools, &local.root, &plan.repo) {
                Ok(existing) => {
                    plan.labels = init::all_labels()
                        .into_iter()
                        .map(|(name, _, _)| name.to_string())
                        .filter(|name| existing.iter().any(|l| &l.name == name))
                        .collect()
                }
                Err(e) => plan
                    .warnings
                    .push(format!("the labels were not read, so none is removed: {e}")),
            }
        }
    }
    if !keep.files && !by_pr {
        plan.files = files::plan(
            &local.root,
            local.role(),
            files::Want {
                workflows: true,
                tech_context: false,
            },
        )
        .into_iter()
        .filter(|f| f.state != files::State::Write)
        .map(|f| (f.path, f.state == files::State::Same))
        .collect();
    }
    if !keep.config {
        plan.config = Some(local.path.clone());
    }
    plan
}

pub fn uninstall_write(
    tools: &Tools,
    local: &Local,
    plan: &UninstallPlan,
    scratch: &Path,
    say: &mut dyn FnMut(String),
) {
    let mut removed = 0;
    for name in &plan.labels {
        match delete_label(tools, &local.root, &plan.repo, name) {
            Ok(true) => removed += 1,
            Ok(false) => {}
            Err(e) => say(format!("! label {name} was not removed: {e}")),
        }
    }
    if !plan.labels.is_empty() {
        say(format!(
            "labels removed: {removed} of {}",
            plan.labels.len()
        ));
    }
    let mut gone = 0;
    for (path, _) in &plan.files {
        match std::fs::remove_file(local.root.join(path)) {
            Ok(()) => gone += 1,
            Err(e) => say(format!("! {path} was not removed: {e}")),
        }
    }
    if !plan.files.is_empty() {
        say(format!(
            "files removed from the checkout: {gone} of {} (commit the removal; nothing was pushed)",
            plan.files.len()
        ));
    }
    if let Some(pr) = plan.pr.as_ref().filter(|p| !p.paths.is_empty()) {
        let change = deliver::ChangeSet {
            branch: &pr.branch,
            files: &[],
            removals: &pr.paths,
            message: &prb::uninstall_message(&pr.paths),
            title: &prb::uninstall_title(),
            body: &prb::uninstall_body(&pr.base, &pr.branch, &pr.paths, removed),
        };
        match deliver::publish_change(tools, &local.root, scratch, &change) {
            Ok(done) => {
                match &done.commit {
                    Some(sha) => say(format!(
                        "commit {} pushed to {}: {} file(s) removed",
                        &sha[..sha.len().min(7)],
                        done.branch,
                        pr.paths.len()
                    )),
                    None => say(format!(
                        "{} already holds the removal: no new commit",
                        done.branch
                    )),
                }
                match (&done.pr_url, &done.pr_error) {
                    (Some(url), _) if done.pr_created => say(format!("pull request opened: {url}")),
                    (Some(url), _) => say(format!("pull request already open: {url}")),
                    (None, Some(e)) => say(format!(
                        "! the commit was pushed and the pull request was not opened: {e}"
                    )),
                    (None, None) => {}
                }
                say("the checkout's files are left: they go with the merge and a pull".into());
            }
            Err(e) => say(format!(
                "! the files were not removed on {:?}: {e}",
                pr.branch
            )),
        }
    }
    if let Some(path) = &plan.config {
        match std::fs::remove_file(path) {
            Ok(()) => say(format!("{CONFIG_FILE} removed")),
            Err(e) => say(format!("! {CONFIG_FILE} was not removed: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str) -> J {
        cf::parse(text).unwrap()
    }

    fn label(name: &str, color: &str, description: &str) -> Label {
        Label {
            name: name.into(),
            color: color.into(),
            description: description.into(),
        }
    }

    #[test]
    fn the_variable_is_written_whenever_it_is_not_known_to_be_right() {
        let v = |s: &str| Var::Value(s.into());
        assert!(!should_write_variable(&v("local"), Some("local")));
        assert!(!should_write_variable(&Var::Absent, None));
        assert!(should_write_variable(&Var::Absent, Some("local")));
        assert!(should_write_variable(&v("local"), None));
        assert!(should_write_variable(&v("other"), Some("local")));
        // could not read is not "is right": the write is tried
        assert!(should_write_variable(&Var::Unknown("403".into()), None));
        assert!(should_write_variable(
            &Var::Unknown("403".into()),
            Some("local")
        ));
    }

    #[test]
    fn the_mode_state_names_the_case_that_costs_money() {
        let ok = describe_mode("actions", &Var::Absent, &[]);
        assert_eq!(ok.health, Health::Ok);
        assert!(ok.fixes.is_empty());
        let armed = describe_mode("local", &Var::Absent, &[]);
        assert_eq!(armed.health, Health::Problem);
        assert!(armed.notes[1].contains("STILL fire"), "{:?}", armed.notes);
        assert!(armed.fixes[0].contains("mode local"));
        let off = describe_mode("actions", &Var::Value("local".into()), &[]);
        assert_eq!(off.health, Health::Problem);
        assert!(off.fixes[0].contains("mode actions"));
        let unknown = describe_mode("local", &Var::Unknown("403".into()), &[]);
        assert_eq!(unknown.health, Health::Warn);
        let unguarded = describe_mode(
            "local",
            &Var::Value("local".into()),
            &["qa.yml".to_string()],
        );
        assert_eq!(unguarded.health, Health::Problem);
        assert!(unguarded.notes.last().unwrap().contains("qa.yml"));
        // the guard only matters in local mode
        assert_eq!(
            describe_mode("actions", &Var::Absent, &["qa.yml".to_string()]).health,
            Health::Ok
        );
    }

    #[test]
    fn a_mode_change_sets_one_key_and_keeps_the_rest_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        let text = "{\n  \"version\": \"1.7.6\",\n  \"owner\": \"acme\",\n  \"repo\": \"hub\",\n  \"execution\": {\n    \"mode\": \"actions\",\n    \"keep\": [\n      1\n    ]\n  },\n  \"codeReview\": {\n    \"linkMode\": \"strict\"\n  }\n}\n";
        std::fs::write(&path, text).unwrap();
        let local = Local::load(dir.path()).unwrap();
        let plan = mode_plan(&local, Var::Absent, "local").unwrap();
        assert!(plan.config.changed() && plan.write_var);
        assert_eq!(
            plan.config.after,
            text.replace("\"mode\": \"actions\"", "\"mode\": \"local\"")
        );
        assert_eq!(
            plan.lines(),
            [
                "  .spec-wave.json: execution.mode actions → local",
                "  variable SPEC_WAVE_EXECUTION: set to `local` (now not set)"
            ]
        );
        // already there on both sides: nothing to do, and a file that is
        // not canonical is not rewritten for it
        std::fs::write(&path, "{\"owner\":\"acme\",\"repo\":\"hub\"}").unwrap();
        let local = Local::load(dir.path()).unwrap();
        let same = mode_plan(&local, Var::Absent, "actions").unwrap();
        assert!(same.nothing_to_do());
        // a file with no execution block gets one, last
        let add = mode_plan(&local, Var::Absent, "local").unwrap();
        assert_eq!(
            add.config.after,
            "{\n  \"owner\": \"acme\",\n  \"repo\": \"hub\",\n  \"execution\": {\n    \"mode\": \"local\"\n  }\n}\n"
        );
        assert!(parse_mode("LOCAL").is_ok() && parse_mode("ci").is_err());
    }

    #[test]
    fn a_link_refuses_what_the_label_would_make_irreversible() {
        let target = |s: &str| RepoRef::parse(s).unwrap();
        let mut c = value(
            r#"{"owner":"acme","repo":"hub","repositories":[{"slug":"api","owner":"acme","repo":"api","extra":true},{"slug":"BAD","owner":"x","repo":"y"}]}"#,
        );
        assert_eq!(code_repositories(&c).len(), 1);
        // the same link again: nothing to do
        assert_eq!(
            link_repository(&mut c, "api", &target("Acme/API")),
            Ok(false)
        );
        let moved = link_repository(&mut c, "api", &target("acme/other")).unwrap_err();
        assert!(moved.contains("never changes"), "{moved}");
        let twice = link_repository(&mut c, "api2", &target("acme/api")).unwrap_err();
        assert!(twice.contains("linked already as \"api\""), "{twice}");
        assert!(
            link_repository(&mut c, "hub", &target("acme/hub"))
                .unwrap_err()
                .contains("hub itself")
        );
        assert!(
            link_repository(&mut c, "Web", &target("acme/web"))
                .unwrap_err()
                .contains("not a slug")
        );
        assert_eq!(
            link_repository(&mut c, "web", &target("acme/web")),
            Ok(true)
        );
        // the entries that were there stay as written, the malformed one too
        let list = c.get("repositories").unwrap().as_array().unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].get("extra"), Some(&J::Bool(true)));
        assert_eq!(list[2].text("slug"), "web");

        assert!(unlink_repository(&mut c, "nope").is_err());
        unlink_repository(&mut c, "api").unwrap();
        assert_eq!(
            code_repositories(&c)
                .iter()
                .map(|l| l.slug.as_str())
                .collect::<Vec<_>>(),
            ["web"]
        );
        let mut code = value(r#"{"role":"code","owner":"acme","repo":"api"}"#);
        assert!(
            link_repository(&mut code, "web", &target("acme/web"))
                .unwrap_err()
                .contains("code repository")
        );
        assert!(valid_slug("a-1") && !valid_slug("-a") && !valid_slug(&"a".repeat(40)));
        assert_eq!(repo_label("api").name, "repo:api");
    }

    #[test]
    fn the_label_diff_knows_the_labels_the_file_derives() {
        let c = value(
            r#"{"ai":{"modelAliases":{"fast":"claude-haiku","":"x","empty":" "}},"devAgent":{"queues":["dev-agent","dev-agent-b","dev-agent-b"," "]}}"#,
        );
        let wanted = wanted_labels(&c);
        let flow = init::all_labels().len();
        assert_eq!(wanted.len(), flow + 2);
        assert_eq!(wanted[flow].name, "spec-wave:model:fast");
        assert_eq!(wanted[flow].description, "Gera esta issue com claude-haiku");
        assert_eq!(wanted[flow + 1].name, "spec-wave:dev-agent-b");

        let first = &wanted[0];
        let second = &wanted[1];
        let mut existing: Vec<Label> = wanted[2..].to_vec();
        // the API answers the color in lower case: not a change
        existing.push(label(
            &first.name,
            &first.color.to_lowercase(),
            &first.description,
        ));
        existing.push(label(&second.name, &second.color, "another description"));
        existing.push(label("spec-wave:force", "000000", "gone since 0.13"));
        existing.push(label("team:backend", "000000", "the team's"));
        let diff = diff_labels(&existing, &wanted);
        assert!(diff.missing.is_empty());
        assert_eq!(diff.changed, vec![second.clone()]);
        assert_eq!(diff.orphan, ["spec-wave:force"]);
        // without the file's blocks the derived labels would be orphans
        let bare = diff_labels(&existing, &wanted_labels(&value("{}")));
        assert!(bare.orphan.contains(&"spec-wave:model:fast".to_string()));
        assert_eq!(diff_labels(&[], &wanted).missing.len(), wanted.len());
    }

    #[test]
    fn an_orphan_in_use_or_not_counted_is_kept() {
        assert!(may_delete_orphan(Some(0), false).is_ok());
        assert!(
            may_delete_orphan(Some(3), false)
                .unwrap_err()
                .contains("3 open issue")
        );
        assert!(may_delete_orphan(None, false).unwrap_err().contains("kept"));
        assert!(may_delete_orphan(Some(3), true).is_ok());
        assert!(may_delete_orphan(None, true).is_ok());
    }

    #[test]
    fn a_stage_sync_adds_what_is_missing_and_every_option_keeps_its_id() {
        let current: Vec<(String, String)> = vec![
            (STAGE_ORDER[0].to_string(), "id-0".into()),
            ("Invented".to_string(), "id-x".into()),
            (STAGE_ORDER[2].to_string(), "id-2".into()),
        ];
        let plan = plan_stage_sync(&current);
        assert_eq!(plan.missing.len(), STAGE_ORDER.len() - 2);
        assert_eq!(plan.preserved, ["Invented"]);
        assert_eq!(plan.ordered.len(), STAGE_ORDER.len() + 1);
        assert_eq!(plan.ordered[0].id.as_deref(), Some("id-0"));
        assert_eq!(plan.ordered[1].id, None);
        assert_eq!(plan.ordered[2].id.as_deref(), Some("id-2"));
        let last = plan.ordered.last().unwrap();
        assert_eq!(
            (last.name.as_str(), last.color.as_str()),
            ("Invented", "GRAY")
        );
        assert_eq!(last.id.as_deref(), Some("id-x"));
        let literal = stage_options_literal(&plan.ordered[..2]);
        assert!(literal.starts_with("[{id:\"id-0\",name:\""), "{literal}");
        assert!(literal.contains("description:\"\"},{name:\""), "{literal}");

        // the check afterwards: an id that changed is the worst outcome
        let mut after: Vec<(String, String)> = plan
            .ordered
            .iter()
            .map(|o| (o.name.clone(), o.id.clone().unwrap_or_else(|| "new".into())))
            .collect();
        assert_eq!(check_sync(&current, &after), SyncCheck::default());
        after[0].1 = "another".into();
        assert_eq!(check_sync(&current, &after).recreated, [STAGE_ORDER[0]]);
        after.retain(|(n, _)| n != "Invented");
        after.pop();
        let bad = check_sync(&current, &after);
        assert_eq!(bad.lost, ["Invented"]);
        assert_eq!(bad.still_missing.len(), 1);
        // a board with every stage has nothing to add
        let full: Vec<(String, String)> = STAGE_ORDER
            .iter()
            .map(|s| (s.to_string(), format!("id-{s}")))
            .collect();
        assert!(plan_stage_sync(&full).missing.is_empty());
    }

    /// The expected text is what Node writes for spec-wave's own
    /// expression over the same input (`refresh.mjs`):
    /// `{...config, version, project: {...projectRest, title, url, id,
    /// number, fields}, refreshedAt}`.
    #[test]
    fn a_regenerated_file_is_the_one_spec_waves_refresh_writes() {
        let mut c = value(
            r#"{"version":"1.2.0","role":"hub","owner":"acme","repo":"hub","project":{"title":"Old","etapaFieldId":"F0","url":"u0","stageOptions":{"a":"1"},"id":"P1","number":3,"custom":true},"ai":{"provider":"anthropic"},"initializedAt":"2026-01-01T00:00:00.000Z"}"#,
        );
        let board = BoardRead {
            id: "P1".into(),
            number: 7,
            url: "https://github.com/orgs/acme/projects/7".into(),
            title: "Hub".into(),
            selects: vec![(
                "Etapa".into(),
                "F1".into(),
                vec![
                    ("Backlog".into(), "o1".into()),
                    ("Done".into(), "o2".into()),
                ],
            )],
            ..Default::default()
        };
        regenerate(&mut c, Some(&board), "2026-11-28T12:00:00.000Z");
        assert_eq!(
            cf::serialize(&c),
            "{\n  \"version\": \"1.7.6\",\n  \"role\": \"hub\",\n  \"owner\": \"acme\",\n  \"repo\": \"hub\",\n  \"project\": {\n    \"title\": \"Hub\",\n    \"url\": \"https://github.com/orgs/acme/projects/7\",\n    \"id\": \"P1\",\n    \"number\": 7,\n    \"custom\": true,\n    \"fields\": {\n      \"Etapa\": {\n        \"id\": \"F1\",\n        \"options\": {\n          \"Backlog\": \"o1\",\n          \"Done\": \"o2\"\n        }\n      }\n    }\n  },\n  \"ai\": {\n    \"provider\": \"anthropic\"\n  },\n  \"initializedAt\": \"2026-01-01T00:00:00.000Z\",\n  \"refreshedAt\": \"2026-11-28T12:00:00.000Z\"\n}\n"
        );
        // a code repository: only the version
        let mut code = value(r#"{"version":"1.0.0","role":"code","owner":"acme","repo":"api"}"#);
        regenerate(&mut code, None, "now");
        assert_eq!(
            cf::serialize(&code),
            "{\n  \"version\": \"1.7.6\",\n  \"role\": \"code\",\n  \"owner\": \"acme\",\n  \"repo\": \"api\"\n}\n"
        );
    }

    #[test]
    fn a_file_is_stale_by_its_version_or_its_older_format() {
        let dir = tempfile::tempdir().unwrap();
        let at = |text: &str| {
            std::fs::write(dir.path().join(CONFIG_FILE), text).unwrap();
            config_stale(&Local::load(dir.path()).unwrap())
        };
        let fresh = format!(
            r#"{{"version":"{CLI_VERSION}","owner":"a","repo":"b","project":{{"id":"P","fields":{{}}}}}}"#
        );
        assert_eq!(at(&fresh), None);
        let old =
            at(r#"{"version":"1.0.0","owner":"a","repo":"b","project":{"id":"P","fields":{}}}"#)
                .unwrap();
        assert!(old.reason.contains("1.0.0") && old.can_apply);
        let legacy = at(&format!(
            r#"{{"version":"{CLI_VERSION}","owner":"a","repo":"b","project":{{"etapaFieldId":"F"}}}}"#
        ))
        .unwrap();
        assert!(legacy.reason.contains("older format") && !legacy.can_apply);
        // a code repository has no board: only its version counts
        assert_eq!(
            at(&format!(r#"{{"version":"{CLI_VERSION}","role":"code"}}"#)),
            None
        );
        assert!(at(r#"{"role":"code"}"#).unwrap().can_apply);
    }
}
