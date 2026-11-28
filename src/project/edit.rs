//! `agent-mux project edit <n>` and `e` on the Project screens: the
//! operator changes an issue's title, priority, milestone or description.
//!
//! spec-wave's CLI has no such command (an issue is edited on GitHub's
//! site), so the rules here are agent-mux's own, chosen so that what
//! spec-wave reads stays true:
//!
//! - **The title keeps its `[TYPE]` tag.** The tag is the item's type for
//!   both tools; a tag typed in the new title is dropped and the issue's
//!   own stays.
//! - **The priority is one label and the board's `Priority` field**, as
//!   `new_item` writes them: the other priority labels are removed, never
//!   added to. The board is best effort, as in every verb.
//! - **The milestone must exist.** It is named by number or by title and
//!   read from GitHub when the verb runs.
//! - **The description is replaced whole**, and never when it changed on
//!   GitHub after it was read (`body_base`). What tools read in it is
//!   shown as a warning when it changes: the `Depende de:` lines, which
//!   decide the order of a Feature's Stories, and HTML comments.
//!
//! Since spec §42 an edit also changes:
//!
//! - **The type.** The title's tag, the type label and the board's
//!   `Work Item Type` change together. The stage stays where it is, and
//!   the plan says so when the new type is born elsewhere.
//! - **The assignees**, as a whole list (`none` empties it).
//! - **The area**: the board's `Area` field, one of spec-wave's six.
//! - **Other labels**, added and removed by name. A type tag and a
//!   priority are refused here, since each has a field of its own.
//! - **A milestone that does not exist yet**, created only when asked.
//! - **The `Prioridade` and `Área` lines** of the description's
//!   `## Metadados` block follow the priority and the area when the
//!   block has them; a line is never added.
//!
//! [`Ops::edit_plan`] only reads, and says what would change; a field
//! that already has the value asked for is not a change.
//! [`Ops::edit_write`] writes a plan.

use super::assist::hash;
use super::contract::{
    AREAS, FIELD_AREA, FIELD_PRIORITY, FIELD_TYPE, PRIORITIES, parse_dependencies, strip_tag,
};
use super::ops::{Ops, Report};
use super::{Item, ItemType, Milestone, github, snapshot, write};

/// The word that empties a priority or a milestone.
pub const NONE: &str = "none";

/// What the operator asked for. A field left `None` is not touched.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Edit {
    pub title: Option<String>,
    /// `Some(None)` removes the priority.
    pub priority: Option<Option<String>>,
    /// A milestone's number or title; `Some(None)` takes the item out.
    pub milestone: Option<Option<String>>,
    pub body: Option<String>,
    /// The hash of the description the new one was written from. With it,
    /// a description that changed on GitHub since is never replaced.
    pub body_base: Option<String>,
    pub item_type: Option<ItemType>,
    /// The whole list of logins; empty takes everyone off.
    pub assignees: Option<Vec<String>>,
    /// `Some(None)` empties the board's field.
    pub area: Option<Option<String>>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    /// A milestone named by a title nobody has is created.
    pub create_milestone: bool,
}

impl Edit {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.priority.is_none()
            && self.milestone.is_none()
            && self.body.is_none()
            && self.item_type.is_none()
            && self.assignees.is_none()
            && self.area.is_none()
            && self.add_labels.is_empty()
            && self.remove_labels.is_empty()
    }

    /// A list typed with commas: the names, trimmed, none twice. `none`
    /// or nothing is the empty list.
    pub fn list(raw: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for name in raw.split(',').map(|n| n.trim().trim_start_matches('@')) {
            if !name.is_empty()
                && !name.eq_ignore_ascii_case(NONE)
                && !out.iter().any(|x| x == name)
            {
                out.push(name.to_string());
            }
        }
        out
    }

    /// `none` (any case) or nothing typed empties; anything else is a value.
    pub fn value(raw: &str) -> Option<String> {
        let t = raw.trim();
        (!t.is_empty() && !t.eq_ignore_ascii_case(NONE)).then(|| t.to_string())
    }
}

/// A priority change, resolved against the issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorityChange {
    pub to: Option<String>,
    /// Priority labels the issue has that must go.
    pub remove: Vec<String>,
    /// Whether the label of `to` is missing.
    pub add: bool,
    /// Whether the board's field differs from `to`.
    pub board: bool,
}

/// A type change, resolved against the issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeChange {
    pub to: ItemType,
    /// Type labels the issue has that must go.
    pub remove: Vec<String>,
    /// Whether the label of `to` is missing.
    pub add: bool,
    /// Whether the board's field differs.
    pub board: bool,
}

/// Names to add and names to remove: assignees, or labels.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Names {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

/// Sets the value of a `- **<key>:** …` line of a description, wherever
/// it is; `None` takes the line out. A description without the line is
/// answered as it is: a line is never added.
pub fn set_meta_line(body: &str, key: &str, value: Option<&str>) -> String {
    let prefix = format!("- **{key}:**");
    let mut out: Vec<String> = Vec::new();
    for line in body.lines() {
        if line.trim_start().starts_with(&prefix) {
            if let Some(v) = value {
                let indent = &line[..line.len() - line.trim_start().len()];
                out.push(format!("{indent}{prefix} {v}"));
            }
        } else {
            out.push(line.to_string());
        }
    }
    let mut text = out.join("\n");
    if body.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// What an edit changes, resolved against GitHub as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPlan {
    pub number: u64,
    /// The issue's place on the board, when it is there.
    pub board_item: Option<String>,
    /// The whole new title, tag included.
    pub title: Option<String>,
    pub priority: Option<PriorityChange>,
    /// The milestone's number and title; `Some(None)` takes the item out.
    pub milestone: Option<Option<(u64, String)>>,
    pub body: Option<String>,
    pub item_type: Option<TypeChange>,
    pub assignees: Option<Names>,
    /// The board's `Area`; `Some(None)` empties it.
    pub area: Option<Option<String>>,
    pub labels: Option<Names>,
    /// The title of a milestone to create before the issue is put in it.
    pub create_milestone: Option<String>,
    /// What would change, for a reader.
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
}

impl EditPlan {
    /// Nothing differs from what GitHub has.
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.priority.is_none()
            && self.milestone.is_none()
            && self.body.is_none()
            && self.item_type.is_none()
            && self.assignees.is_none()
            && self.area.is_none()
            && self.labels.is_none()
    }

    /// The plan as text: the changes, then the warnings.
    pub fn text(&self) -> Vec<String> {
        let mut out = self.lines.clone();
        out.extend(self.warnings.iter().map(|w| format!("! {w}")));
        out
    }
}

/// The `[TYPE]` tag a title starts with, when it has one.
fn tag_of(title: &str) -> Option<&str> {
    let t = title.trim_start();
    (t.starts_with('[')).then(|| t.find(']').map(|end| &t[..=end]))?
}

/// The title an issue gets from what was typed: its own tag, then the
/// text without any tag.
pub fn new_title(current: &str, typed: &str) -> Result<String, String> {
    let name = strip_tag(typed.trim()).trim();
    if name.is_empty() {
        return Err("a title is needed".into());
    }
    Ok(match tag_of(current) {
        Some(tag) => format!("{tag} {name}"),
        None => name.to_string(),
    })
}

/// The milestone a reference names: its number (`3`, `#3`) or its title,
/// whatever the case.
pub fn resolve_milestone<'a>(
    milestones: &'a [Milestone],
    reference: &str,
) -> Result<&'a Milestone, String> {
    let text = reference.trim();
    let have = || {
        if milestones.is_empty() {
            "the repository has none".to_string()
        } else {
            format!(
                "there are: {}",
                milestones
                    .iter()
                    .map(|m| format!("#{} \"{}\"", m.number, m.title))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    };
    let by_title: Vec<&Milestone> = milestones
        .iter()
        .filter(|m| m.title.to_lowercase() == text.to_lowercase())
        .collect();
    match by_title.as_slice() {
        [one] => return Ok(one),
        [] => {}
        many => {
            return Err(format!(
                "\"{text}\" names {} milestones: give its number ({})",
                many.len(),
                many.iter()
                    .map(|m| format!("#{}", m.number))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    let digits = text.strip_prefix('#').unwrap_or(text);
    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
        let n: u64 = digits.parse().unwrap_or(0);
        if let Some(m) = milestones.iter().find(|m| m.number == n) {
            return Ok(m);
        }
    }
    Err(format!("no milestone is \"{text}\": {}", have()))
}

/// What a new description changes that tools read.
pub fn body_warnings(old: &str, new: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (was, is) = (parse_dependencies(old), parse_dependencies(new));
    if was != is {
        let list = |n: &[u64]| {
            if n.is_empty() {
                "none".to_string()
            } else {
                n.iter()
                    .map(|n| format!("#{n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        };
        out.push(format!(
            "the `Depende de:` lines change ({} becomes {}): they decide the order the Stories are built in",
            list(&was),
            list(&is)
        ));
    }
    let comments = |t: &str| t.matches("<!--").count();
    if comments(new) < comments(old) {
        out.push(
            "the new description drops an HTML comment (`<!-- … -->`), which tools read".into(),
        );
    }
    out
}

fn show(v: Option<&str>) -> String {
    v.map_or_else(|| "none".to_string(), str::to_string)
}

impl<'a> Ops<'a> {
    /// Reads the issue (and, when asked about them, the milestones and
    /// the description) and says what the edit would change. Nothing is
    /// written.
    pub fn edit_plan(&self, number: u64, edit: &Edit) -> Result<EditPlan, String> {
        if edit.is_empty() {
            return Err(
                "nothing to change: give --title, --type, --priority, --area, --milestone, --assignee, --add-label, --remove-label or --body-file".into(),
            );
        }
        if let Some(Some(a)) = &edit.area
            && !AREAS.contains(&a.as_str())
        {
            return Err(format!(
                "\"{a}\" is not an area; one of: {}, or {NONE}",
                AREAS.join(", ")
            ));
        }
        for l in edit.add_labels.iter().chain(&edit.remove_labels) {
            if ItemType::ALL.iter().any(|t| t.tag() == l) {
                return Err(format!(
                    "{l} is the item's type: change it with --type, not as a label"
                ));
            }
            if PRIORITIES.contains(&l.as_str()) {
                return Err(format!(
                    "{l} is a priority: change it with --priority, not as a label"
                ));
            }
        }
        if let Some(l) = edit
            .add_labels
            .iter()
            .find(|l| edit.remove_labels.contains(l))
        {
            return Err(format!("the label \"{l}\" is both added and removed"));
        }
        if let Some(Some(p)) = &edit.priority
            && !PRIORITIES.contains(&p.as_str())
        {
            return Err(format!(
                "\"{p}\" is not a priority; one of: {}, or {NONE}",
                PRIORITIES.join(", ")
            ));
        }
        if let Some(b) = &edit.body
            && b.trim().is_empty()
        {
            return Err(
                "the new description is empty: nothing was written (an issue is emptied on GitHub)"
                    .into(),
            );
        }
        let item: Item = self.read(number)?;
        let mut plan = EditPlan {
            number,
            board_item: item.board_item.clone(),
            title: None,
            priority: None,
            milestone: None,
            body: None,
            item_type: None,
            assignees: None,
            area: None,
            labels: None,
            create_milestone: None,
            lines: vec![format!("#{number} {}", item.title)],
            warnings: Vec::new(),
        };

        // the type first: the title's tag follows it
        let mut current_title = item.title.clone();
        if let Some(to) = edit.item_type {
            let have: Vec<String> = item
                .labels
                .iter()
                .filter(|l| ItemType::ALL.iter().any(|t| t.tag() == l.as_str()))
                .cloned()
                .collect();
            let remove: Vec<String> = have.iter().filter(|l| *l != to.tag()).cloned().collect();
            let add = !have.iter().any(|l| l == to.tag());
            let board = item.board_item.is_some()
                && item.fields.get(FIELD_TYPE).map(String::as_str) != Some(to.as_str());
            let retitled = format!("{} {}", to.tag(), strip_tag(item.title.trim()).trim());
            if !remove.is_empty() || add || board || item.item_type != Some(to) {
                plan.lines.push(format!(
                    "  type         {} → {} (the title's tag, the label and the board's {FIELD_TYPE})",
                    item.item_type.map_or("none", ItemType::as_str),
                    to.as_str()
                ));
                if let Some(stage) = &item.stage {
                    plan.warnings.push(format!(
                        "its stage stays {stage}: a type change moves nothing on the board"
                    ));
                }
                if item.parent.is_some() || !item.children.is_empty() {
                    plan.warnings.push(
                        "its parent and its children stay as they are: check that the hierarchy still makes sense"
                            .into(),
                    );
                }
                if retitled != item.title {
                    plan.title = Some(retitled.clone());
                }
                current_title = retitled;
                plan.item_type = Some(TypeChange {
                    to,
                    remove,
                    add,
                    board,
                });
            }
        }

        if let Some(typed) = &edit.title {
            let title = new_title(&current_title, typed)?;
            if title != item.title {
                plan.lines
                    .push(format!("  title        «{}» → «{title}»", item.title));
                if edit.item_type.is_none()
                    && tag_of(typed.trim()).is_some_and(|t| Some(t) != tag_of(&item.title))
                {
                    plan.warnings.push(
                        "the tag typed in the title was dropped: the type changes with --type"
                            .into(),
                    );
                }
                plan.title = Some(title);
            }
        }

        if let Some(want) = &edit.assignees {
            let names = Names {
                add: want
                    .iter()
                    .filter(|w| !item.assignees.iter().any(|h| h.eq_ignore_ascii_case(w)))
                    .cloned()
                    .collect(),
                remove: item
                    .assignees
                    .iter()
                    .filter(|h| !want.iter().any(|w| w.eq_ignore_ascii_case(h)))
                    .cloned()
                    .collect(),
            };
            if !names.add.is_empty() || !names.remove.is_empty() {
                let list = |n: &[String]| {
                    if n.is_empty() {
                        "none".to_string()
                    } else {
                        n.iter()
                            .map(|x| format!("@{x}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                };
                plan.lines.push(format!(
                    "  assignees    {} → {}",
                    list(&item.assignees),
                    list(want)
                ));
                plan.assignees = Some(names);
            }
        }

        if let Some(to) = &edit.area {
            let on_board = item.fields.get(FIELD_AREA);
            if on_board != to.as_ref() {
                let mut line = format!(
                    "  area         {} → {}",
                    show(on_board.map(String::as_str)),
                    show(to.as_deref())
                );
                if item.board_item.is_none() {
                    line.push_str(" (only the description's line: the issue is not on the board, or the board was not read)");
                }
                plan.lines.push(line);
                plan.area = Some(to.clone());
            }
        }

        if !edit.add_labels.is_empty() || !edit.remove_labels.is_empty() {
            let names = Names {
                add: edit
                    .add_labels
                    .iter()
                    .filter(|l| !item.has_label(l))
                    .cloned()
                    .collect(),
                remove: edit
                    .remove_labels
                    .iter()
                    .filter(|l| item.has_label(l))
                    .cloned()
                    .collect(),
            };
            if !names.add.is_empty() || !names.remove.is_empty() {
                let mut parts = Vec::new();
                if !names.add.is_empty() {
                    parts.push(format!("+ {}", names.add.join(", ")));
                }
                if !names.remove.is_empty() {
                    parts.push(format!("− {}", names.remove.join(", ")));
                }
                plan.lines
                    .push(format!("  labels       {}", parts.join("  ")));
                for l in names.add.iter().chain(&names.remove) {
                    if l.starts_with("spec-wave:") {
                        plan.warnings.push(format!(
                            "`{l}` is a label the flow reads: the next step of the item may change, and the repository's own Actions may start"
                        ));
                    }
                }
                plan.labels = Some(names);
            }
        }

        if let Some(to) = &edit.priority {
            let have: Vec<String> = item
                .labels
                .iter()
                .filter(|l| PRIORITIES.contains(&l.as_str()))
                .cloned()
                .collect();
            let remove: Vec<String> = have
                .iter()
                .filter(|l| Some(*l) != to.as_ref())
                .cloned()
                .collect();
            let add = to.as_ref().is_some_and(|p| !have.contains(p));
            let on_board = item.fields.get(FIELD_PRIORITY);
            let board = item.board_item.is_some() && on_board != to.as_ref();
            if !remove.is_empty() || add || board {
                let from = if have.is_empty() {
                    show(on_board.map(String::as_str))
                } else {
                    have.join(", ")
                };
                let mut line = format!("  priority     {from} → {}", show(to.as_deref()));
                if item.board_item.is_none() {
                    line.push_str(" (the label only: the issue is not on the board, or the board was not read)");
                } else if remove.is_empty() && !add {
                    line.push_str(" (the board's field only: the label is right)");
                }
                plan.lines.push(line);
                plan.priority = Some(PriorityChange {
                    to: to.clone(),
                    remove,
                    add,
                    board,
                });
            }
        }

        if let Some(to) = &edit.milestone {
            let target = match to {
                None => None,
                Some(reference) => {
                    let raw = github::milestones(
                        self.tools,
                        self.cfg.root(),
                        &self.cfg.hub_repo().slug(),
                    )?;
                    let all: Vec<Milestone> =
                        raw.iter().filter_map(snapshot::milestone_of).collect();
                    match resolve_milestone(&all, reference) {
                        Ok(m) => {
                            if !m.open {
                                plan.warnings
                                    .push(format!("the milestone \"{}\" is closed", m.title));
                            }
                            Some((m.number, m.title.clone()))
                        }
                        // a title nobody has, and the operator asked for it
                        Err(_)
                            if edit.create_milestone
                                && !reference.trim().trim_start_matches('#').is_empty()
                                && !reference
                                    .trim()
                                    .trim_start_matches('#')
                                    .chars()
                                    .all(|c| c.is_ascii_digit()) =>
                        {
                            let title = reference.trim().to_string();
                            plan.lines.push(format!(
                                "  new          the milestone \"{title}\" is created, open and with no due date"
                            ));
                            plan.create_milestone = Some(title.clone());
                            Some((0, title))
                        }
                        Err(e) if edit.create_milestone => return Err(e),
                        Err(e) => {
                            return Err(format!("{e}. --create-milestone creates it"));
                        }
                    }
                }
            };
            if target.as_ref().map(|(_, t)| t) != item.milestone.as_ref() {
                plan.lines.push(format!(
                    "  milestone    {} → {}",
                    show(item.milestone.as_deref()),
                    show(target.as_ref().map(|(_, t)| t.as_str()))
                ));
                plan.milestone = Some(target);
            }
        }

        // the description: the operator's new text, and the lines of its
        // metadata block that say the priority and the area
        let meta_priority = plan.priority.as_ref().map(|p| p.to.clone());
        let meta_area = plan.area.clone();
        if edit.body.is_some() || meta_priority.is_some() || meta_area.is_some() {
            // what is on GitHub now, never the cache
            let now = github::issue_detail(self.tools, self.cfg, number)?;
            if let (Some(_), Some(base)) = (&edit.body, &edit.body_base)
                && &hash(&now.body) != base
            {
                return Err(format!(
                    "the description of #{number} changed on GitHub since it was read: nothing was written. Edit it again"
                ));
            }
            let mut text = edit.body.clone().unwrap_or_else(|| now.body.clone());
            let before = text.clone();
            if let Some(p) = &meta_priority {
                text = set_meta_line(&text, "Prioridade", p.as_deref());
            }
            if let Some(a) = &meta_area {
                text = set_meta_line(&text, "Área", a.as_deref());
            }
            let lines_changed = text != before;
            if now.body.trim() != text.trim() {
                if edit.body.is_some() {
                    plan.lines.push(format!(
                        "  description  replaced ({} → {} characters)",
                        now.body.trim().chars().count(),
                        text.trim().chars().count()
                    ));
                    plan.warnings.extend(body_warnings(&now.body, &text));
                }
                if lines_changed {
                    plan.lines.push(
                        "  description  its `## Metadados` lines follow (Prioridade, Área)".into(),
                    );
                }
                plan.body = Some(text);
            }
        }

        if plan.is_empty() {
            plan.lines
                .push("  it already has all of that: nothing to change".into());
        }
        Ok(plan)
    }

    /// Writes a plan: the title and the milestone in one call, then the
    /// description, then the priority's labels and the board's field. An
    /// error says what was written before it.
    pub fn edit_write(&self, plan: &EditPlan) -> Result<Report, String> {
        let mut r = Report::default();
        if plan.is_empty() {
            r.say(format!("#{}: nothing to change", plan.number));
            return Ok(r);
        }
        let (tools, cfg, n) = (self.tools, self.cfg, plan.number);
        r.touch(n);
        let after = |r: &Report, e: String| -> String {
            if r.lines.is_empty() {
                format!("{e}: nothing was written")
            } else {
                format!("{e}. Written before it: {}", r.lines.join("; "))
            }
        };

        // a milestone that does not exist yet is made first
        let mut created: Option<u64> = None;
        if let Some(title) = &plan.create_milestone {
            let number = write::create_milestone(tools, cfg, title).map_err(|e| after(&r, e))?;
            r.say(format!("the milestone \"{title}\" was created (#{number})"));
            created = Some(number);
        }

        if plan.title.is_some() || plan.milestone.is_some() {
            write::patch_issue(
                tools,
                cfg,
                n,
                plan.title.as_deref(),
                plan.milestone
                    .as_ref()
                    .map(|m| m.as_ref().map(|(number, _)| created.unwrap_or(*number))),
            )
            .map_err(|e| after(&r, e))?;
            if let Some(t) = &plan.title {
                r.say(format!("#{n}: title → «{t}»"));
            }
            if let Some(m) = &plan.milestone {
                r.say(format!(
                    "#{n}: milestone → {}",
                    show(m.as_ref().map(|(_, t)| t.as_str()))
                ));
            }
        }

        if let Some(body) = &plan.body {
            let file = std::env::temp_dir().join(format!(
                "agent-mux-edit-{}-{n}-{}.md",
                std::process::id(),
                super::now_ns()
            ));
            std::fs::write(&file, body)
                .map_err(|e| after(&r, format!("{}: {e}", file.display())))?;
            let wrote = write::set_body(tools, cfg, n, &file);
            let _ = std::fs::remove_file(&file);
            wrote.map_err(|e| after(&r, e))?;
            r.say(format!("#{n}: the description was replaced"));
        }

        if let Some(t) = &plan.item_type {
            if t.add {
                write::add_label(tools, cfg, n, t.to.tag()).map_err(|e| after(&r, e))?;
            }
            // the new tag is on before an old one goes: never without a type
            for old in &t.remove {
                write::remove_label(tools, cfg, n, old).map_err(|e| after(&r, e))?;
            }
            r.say(format!("#{n}: type → {}", t.to.as_str()));
            if t.board
                && let Some(id) = &plan.board_item
            {
                match self
                    .board()
                    .and_then(|b| write::set_field(tools, cfg, &b, id, FIELD_TYPE, t.to.as_str()))
                {
                    Ok(true) => r.say(format!("#{n}: the board's {FIELD_TYPE} → {}", t.to.as_str())),
                    Ok(false) => r.say(format!(
                        "! the board has no `{FIELD_TYPE}` field or option for {}: the label and the title were changed",
                        t.to.as_str()
                    )),
                    Err(e) => r.say(format!("! the board's {FIELD_TYPE} was not changed: {e}")),
                }
            }
        }

        if let Some(a) = &plan.assignees {
            write::set_assignees(tools, cfg, n, &a.add, &a.remove).map_err(|e| after(&r, e))?;
            let mut parts = Vec::new();
            if !a.add.is_empty() {
                parts.push(format!("+ {}", a.add.join(", ")));
            }
            if !a.remove.is_empty() {
                parts.push(format!("− {}", a.remove.join(", ")));
            }
            r.say(format!("#{n}: assignees {}", parts.join("  ")));
        }

        if let Some(l) = &plan.labels {
            for name in &l.add {
                write::add_label(tools, cfg, n, name).map_err(|e| after(&r, e))?;
                r.say(format!("#{n}: label + {name}"));
            }
            for name in &l.remove {
                write::remove_label(tools, cfg, n, name).map_err(|e| after(&r, e))?;
                r.say(format!("#{n}: label − {name}"));
            }
        }

        if let Some(to) = &plan.area {
            match &plan.board_item {
                Some(id) => {
                    let done = self.board().and_then(|b| match to {
                        Some(a) => write::set_field(tools, cfg, &b, id, FIELD_AREA, a),
                        None => write::clear_field(tools, cfg, &b, id, FIELD_AREA),
                    });
                    match done {
                        Ok(true) => r.say(format!(
                            "#{n}: the board's {FIELD_AREA} → {}",
                            show(to.as_deref())
                        )),
                        Ok(false) => r.say(format!(
                            "! the board has no `{FIELD_AREA}` field or option for {}",
                            show(to.as_deref())
                        )),
                        Err(e) => r.say(format!("! the board's {FIELD_AREA} was not changed: {e}")),
                    }
                }
                None => r.say(format!(
                    "! #{n} is not on the board: its {FIELD_AREA} field was not changed"
                )),
            }
        }

        if let Some(p) = &plan.priority {
            if p.add
                && let Some(to) = &p.to
            {
                write::add_label(tools, cfg, n, to).map_err(|e| after(&r, e))?;
            }
            // the new label is on before an old one goes: never without one
            for old in &p.remove {
                write::remove_label(tools, cfg, n, old).map_err(|e| after(&r, e))?;
            }
            if p.add || !p.remove.is_empty() {
                r.say(format!("#{n}: priority → {}", show(p.to.as_deref())));
            }
            if p.board
                && let Some(id) = &plan.board_item
            {
                let done = self.board().and_then(|b| match &p.to {
                    Some(to) => write::set_field(tools, cfg, &b, id, FIELD_PRIORITY, to),
                    None => write::clear_field(tools, cfg, &b, id, FIELD_PRIORITY),
                });
                match done {
                    Ok(true) => r.say(format!(
                        "#{n}: the board's {FIELD_PRIORITY} → {}",
                        show(p.to.as_deref())
                    )),
                    Ok(false) => r.say(format!(
                        "! the board has no `{FIELD_PRIORITY}` field or option for {}: only the label was changed",
                        show(p.to.as_deref())
                    )),
                    Err(e) => r.say(format!(
                        "! the board's {FIELD_PRIORITY} was not changed: {e}"
                    )),
                }
            }
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factory::deliver::Tools;
    use crate::project::config::{self, ProjectConfig};
    use crate::project::ops::tests::{CONFIG, fake_gh, node, nodes};
    use std::path::PathBuf;

    const MILESTONES: &str = r#"[{"number":1,"title":"v1","state":"open"},
        {"number":2,"title":"v2","state":"open"},{"number":3,"title":"v0","state":"closed"}]"#;

    struct Fx {
        _dir: tempfile::TempDir,
        root: PathBuf,
        tools: Tools,
        cfg: ProjectConfig,
    }

    /// One issue #5, with a body of its own, and three milestones.
    fn fx(issue: String, body: &str) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("milestones.json"), MILESTONES).unwrap();
        std::fs::write(
            root.join("detail.json"),
            serde_json::json!({"title": "t", "body": body, "url": "u", "comments": []}).to_string(),
        )
        .unwrap();
        let arms = format!(
            r#"  "api repos/acme/hub/milestones"*) cat "{d}/milestones.json" ;;
  "issue view 5 "*) cat "{d}/detail.json" ;;
  "api -X POST repos/acme/hub/milestones"*) echo '{{"number":7,"title":"x"}}' ;;
  *"clearProjectV2ItemFieldValue"*) echo '{{"data":{{"clearProjectV2ItemFieldValue":{{"projectV2Item":{{"id":"x"}}}}}}}}' ;;
  "issue edit 5 -R acme/hub --body-file"*) eval "last=\${{$#}}"; cp "$last" "{d}/body-written" ;;"#,
            d = root.display()
        );
        let tools = fake_gh(&root, &nodes(&[issue]), &arms);
        let cfg = config::parse(CONFIG, root.join(".spec-wave.json")).unwrap();
        Fx {
            _dir: dir,
            root,
            tools,
            cfg,
        }
    }

    impl Fx {
        fn ops(&self) -> Ops<'_> {
            Ops {
                tools: &self.tools,
                cfg: &self.cfg,
                seen_board: None,
            }
        }

        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.root.join("calls"))
                .unwrap_or_default()
                .lines()
                .map(|l| l.trim().to_string())
                .collect()
        }

        /// The calls that change something.
        fn writes(&self) -> Vec<String> {
            self.calls()
                .into_iter()
                .filter(|l| {
                    !l.contains("issue(number:")
                        && !l.starts_with("api repos/acme/hub/milestones")
                        && !l.starts_with("issue view")
                })
                .collect()
        }
    }

    fn feature() -> String {
        node(
            5,
            "[FEATURE] Pedidos",
            &["[FEATURE]", "P1"],
            Some("📋 Spec"),
            r#",{"name":"P1","field":{"name":"Priority"}}"#,
        )
    }

    #[test]
    fn a_title_keeps_the_issues_own_tag() {
        assert_eq!(
            new_title("[FEATURE] Pedidos", " Cadastro de Pedidos ").unwrap(),
            "[FEATURE] Cadastro de Pedidos"
        );
        assert_eq!(
            new_title("[FEATURE] Pedidos", "[BUG] Cadastro").unwrap(),
            "[FEATURE] Cadastro"
        );
        assert_eq!(new_title("sem tag", "outro").unwrap(), "outro");
        assert!(new_title("[STORY] x", "  ").is_err());
        assert!(new_title("[STORY] x", "[STORY]").is_err());
    }

    #[test]
    fn a_milestone_is_named_by_title_or_number() {
        let all: Vec<Milestone> = serde_json::from_str::<Vec<serde_json::Value>>(MILESTONES)
            .unwrap()
            .iter()
            .filter_map(snapshot::milestone_of)
            .collect();
        assert_eq!(resolve_milestone(&all, "V2").unwrap().number, 2);
        assert_eq!(resolve_milestone(&all, "#1").unwrap().title, "v1");
        assert_eq!(resolve_milestone(&all, "3").unwrap().title, "v0");
        let e = resolve_milestone(&all, "v9").unwrap_err();
        assert!(
            e.contains("no milestone is \"v9\"") && e.contains("#2 \"v2\""),
            "{e}"
        );
        assert!(
            resolve_milestone(&[], "v1")
                .unwrap_err()
                .contains("the repository has none")
        );
        // a title made of digits wins over the number
        let mut numeric = all.clone();
        numeric[1].title = "1".into();
        assert_eq!(resolve_milestone(&numeric, "1").unwrap().number, 2);
        numeric[0].title = "1".into();
        assert!(
            resolve_milestone(&numeric, "1")
                .unwrap_err()
                .contains("names 2 milestones")
        );
    }

    #[test]
    fn what_tools_read_in_a_description_is_a_warning_when_it_changes() {
        let old = "Texto\n\nDepende de: #2\n<!-- spec-wave:x -->";
        assert!(
            body_warnings(old, "Outro texto\n\nDepende de: #2\n<!-- spec-wave:x -->").is_empty()
        );
        let w = body_warnings(old, "Outro texto");
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].contains("#2 becomes none"), "{w:?}");
        assert!(w[1].contains("HTML comment"), "{w:?}");
    }

    #[test]
    fn the_plan_reads_and_writes_nothing_and_says_what_changes() {
        let f = fx(feature(), "Texto antigo");
        let plan = f
            .ops()
            .edit_plan(
                5,
                &Edit {
                    title: Some("Cadastro de Pedidos".into()),
                    priority: Some(Some("P0".into())),
                    milestone: Some(Some("v2".into())),
                    body: Some("Texto novo\n".into()),
                    body_base: None,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(f.writes().is_empty(), "{:?}", f.writes());
        assert_eq!(
            plan.text(),
            vec![
                "#5 [FEATURE] Pedidos",
                "  title        «[FEATURE] Pedidos» → «[FEATURE] Cadastro de Pedidos»",
                "  priority     P1 → P0",
                "  milestone    none → v2",
                "  description  replaced (12 → 10 characters)",
            ]
        );
        assert_eq!(plan.milestone, Some(Some((2, "v2".into()))));
        assert_eq!(
            plan.priority,
            Some(PriorityChange {
                to: Some("P0".into()),
                remove: vec!["P1".into()],
                add: true,
                board: true,
            })
        );
    }

    #[test]
    fn writing_makes_exactly_the_calls_of_the_plan() {
        let f = fx(
            node(
                5,
                "[FEATURE] Pedidos",
                &["[FEATURE]", "P2"],
                Some("📋 Spec"),
                r#",{"name":"P2","field":{"name":"Priority"}}"#,
            ),
            "Texto antigo",
        );
        let ops = f.ops();
        let plan = ops
            .edit_plan(
                5,
                &Edit {
                    title: Some("Cadastro de Pedidos".into()),
                    priority: Some(Some("P1".into())),
                    milestone: Some(Some("v2".into())),
                    body: Some("Texto novo\n".into()),
                    body_base: Some(hash("Texto antigo")),
                    ..Default::default()
                },
            )
            .unwrap();
        let r = ops.edit_write(&plan).unwrap();
        assert_eq!(r.touched, vec![5]);
        assert_eq!(
            r.lines,
            vec![
                "#5: title → «[FEATURE] Cadastro de Pedidos»",
                "#5: milestone → v2",
                "#5: the description was replaced",
                "#5: priority → P1",
                "#5: the board's Priority → P1",
            ]
        );
        let w = f.writes();
        assert_eq!(w.len(), 5, "{w:#?}");
        assert_eq!(
            w[0],
            "api -X PATCH repos/acme/hub/issues/5 -f title=[FEATURE] Cadastro de Pedidos -F milestone=2"
        );
        assert!(
            w[1].starts_with("issue edit 5 -R acme/hub --body-file "),
            "{w:#?}"
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("body-written")).unwrap(),
            "Texto novo\n"
        );
        assert_eq!(w[2], "issue edit 5 -R acme/hub --add-label P1");
        assert_eq!(w[3], "issue edit 5 -R acme/hub --remove-label P2");
        assert!(
            w[4].contains("updateProjectV2ItemFieldValue")
                && w[4].contains("itemId=PVTI_5")
                && w[4].contains("fieldId=F_PRIO"),
            "{w:#?}"
        );
    }

    #[test]
    fn a_priority_the_board_has_no_option_for_changes_only_the_label() {
        let f = fx(feature(), "");
        let ops = f.ops();
        let plan = ops
            .edit_plan(
                5,
                &Edit {
                    priority: Some(Some("P0".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let r = ops.edit_write(&plan).unwrap();
        assert_eq!(r.lines[0], "#5: priority → P0");
        assert!(r.lines[1].starts_with("! the board has no `Priority` field or option for P0"));
        assert_eq!(f.writes().len(), 2, "{:?}", f.writes());
    }

    #[test]
    fn what_is_already_so_is_no_change_and_no_call() {
        let f = fx(feature(), "Texto antigo");
        let ops = f.ops();
        let plan = ops
            .edit_plan(
                5,
                &Edit {
                    title: Some("[FEATURE] Pedidos".into()),
                    priority: Some(Some("P1".into())),
                    milestone: Some(None),
                    body: Some("Texto antigo\n".into()),
                    body_base: None,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(plan.is_empty(), "{plan:?}");
        assert!(plan.text()[1].contains("nothing to change"));
        let r = ops.edit_write(&plan).unwrap();
        assert!(r.touched.is_empty());
        assert!(f.writes().is_empty());
    }

    #[test]
    fn removing_a_priority_clears_the_label_and_the_boards_field() {
        let f = fx(feature(), "");
        let ops = f.ops();
        let plan = ops
            .edit_plan(
                5,
                &Edit {
                    priority: Some(None),
                    milestone: Some(None),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(plan.text()[1], "  priority     P1 → none");
        assert_eq!(plan.milestone, None);
        ops.edit_write(&plan).unwrap();
        let w = f.writes();
        assert_eq!(w.len(), 2, "{w:#?}");
        assert_eq!(w[0], "issue edit 5 -R acme/hub --remove-label P1");
        assert!(
            w[1].contains("clearProjectV2ItemFieldValue") && w[1].contains("fieldId=F_PRIO"),
            "{w:#?}"
        );
    }

    #[test]
    fn an_issue_off_the_board_changes_only_its_label() {
        let f = fx(node(5, "[STORY] ver pedidos", &["[STORY]"], None, ""), "");
        let ops = f.ops();
        let plan = ops
            .edit_plan(
                5,
                &Edit {
                    priority: Some(Some("P2".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            plan.text()[1],
            "  priority     none → P2 (the label only: the issue is not on the board, or the board was not read)"
        );
        ops.edit_write(&plan).unwrap();
        assert_eq!(f.writes(), vec!["issue edit 5 -R acme/hub --add-label P2"]);
    }

    #[test]
    fn what_is_refused_is_refused_before_any_write() {
        let f = fx(feature(), "Mudou no GitHub");
        let ops = f.ops();
        let refused = |e: &Edit| ops.edit_plan(5, e).unwrap_err();
        assert!(refused(&Edit::default()).contains("nothing to change"));
        assert!(
            refused(&Edit {
                priority: Some(Some("P9".into())),
                ..Default::default()
            })
            .contains("is not a priority")
        );
        assert!(
            refused(&Edit {
                body: Some("  \n".into()),
                ..Default::default()
            })
            .contains("is empty")
        );
        assert!(
            refused(&Edit {
                milestone: Some(Some("v9".into())),
                ..Default::default()
            })
            .contains("no milestone is \"v9\"")
        );
        assert!(
            refused(&Edit {
                title: Some("[FEATURE]".into()),
                ..Default::default()
            })
            .contains("a title is needed")
        );
        // a description that changed since it was read
        assert!(
            refused(&Edit {
                body: Some("Texto novo".into()),
                body_base: Some(hash("Texto antigo")),
                ..Default::default()
            })
            .contains("changed on GitHub since it was read")
        );
        assert!(f.writes().is_empty(), "{:?}", f.writes());
    }

    #[test]
    fn a_closed_milestone_and_a_dropped_dependency_are_warnings() {
        let f = fx(feature(), "Texto\n\nDepende de: #2");
        let plan = f
            .ops()
            .edit_plan(
                5,
                &Edit {
                    title: Some("[BUG] Pedidos novos".into()),
                    milestone: Some(Some("#3".into())),
                    body: Some("Texto".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(plan.title.as_deref(), Some("[FEATURE] Pedidos novos"));
        let w = plan.warnings.join("\n");
        assert!(w.contains("the type changes with --type"), "{w}");
        assert!(w.contains("\"v0\" is closed"), "{w}");
        assert!(w.contains("`Depende de:` lines change"), "{w}");
    }

    #[test]
    fn a_metadata_line_follows_its_value_and_is_never_added() {
        let body = "Texto\n\n## Metadados\n- **Área:** Backend\n  - **Prioridade:** P2\n";
        assert_eq!(
            set_meta_line(body, "Prioridade", Some("P0")),
            "Texto\n\n## Metadados\n- **Área:** Backend\n  - **Prioridade:** P0\n"
        );
        assert_eq!(
            set_meta_line(body, "Área", None),
            "Texto\n\n## Metadados\n  - **Prioridade:** P2\n"
        );
        // no such line: the text is answered as it is
        assert_eq!(set_meta_line("Texto", "Prioridade", Some("P1")), "Texto");
        assert_eq!(Edit::list(" @ana, bia ,ana,, none"), ["ana", "bia"]);
        assert!(Edit::list("none").is_empty());
    }

    #[test]
    fn the_type_the_people_the_area_the_labels_and_a_new_milestone_are_written() {
        let f = fx(
            node(
                5,
                "[FEATURE] Pedidos",
                &["[FEATURE]", "P1", "stale"],
                Some("📋 Spec"),
                r#",{"name":"P1","field":{"name":"Priority"}},{"name":"Feature","field":{"name":"Work Item Type"}}"#,
            ),
            "Texto\n\n## Metadados\n- **Área:** Frontend\n- **Prioridade:** P1\n",
        );
        let ops = f.ops();
        let edit = Edit {
            item_type: Some(ItemType::Bug),
            assignees: Some(vec!["ana".into(), "bia".into()]),
            area: Some(Some("Backend".into())),
            add_labels: vec!["spec-wave:bug-approved".into(), "stale".into()],
            remove_labels: vec!["stale-not-there".into()],
            milestone: Some(Some("v3 nova".into())),
            create_milestone: true,
            ..Default::default()
        };
        let plan = ops.edit_plan(5, &edit).unwrap();
        assert!(f.writes().is_empty(), "a plan writes nothing");
        let text = plan.text().join("\n");
        for want in [
            "type         Feature → Bug",
            "assignees    none → @ana, @bia",
            "area         none → Backend",
            // `stale` is there already, `stale-not-there` is not
            "labels       + spec-wave:bug-approved",
            "the milestone \"v3 nova\" is created",
            "milestone    none → v3 nova",
            "its `## Metadados` lines follow",
            "! its stage stays 📋 Spec",
            "! `spec-wave:bug-approved` is a label the flow reads",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert_eq!(plan.title.as_deref(), Some("[BUG] Pedidos"));

        let r = ops.edit_write(&plan).unwrap();
        let w = f.writes();
        assert_eq!(
            w[0],
            "api -X POST repos/acme/hub/milestones -f title=v3 nova"
        );
        assert_eq!(
            w[1],
            "api -X PATCH repos/acme/hub/issues/5 -f title=[BUG] Pedidos -F milestone=7"
        );
        assert!(w[2].starts_with("issue edit 5 -R acme/hub --body-file "));
        assert_eq!(
            std::fs::read_to_string(f.root.join("body-written")).unwrap(),
            "Texto\n\n## Metadados\n- **Área:** Backend\n- **Prioridade:** P1\n"
        );
        assert_eq!(w[3], "issue edit 5 -R acme/hub --add-label [BUG]");
        assert_eq!(w[4], "issue edit 5 -R acme/hub --remove-label [FEATURE]");
        assert!(
            w[5].contains("fieldId=F_TYPE") && w[5].contains("t_bug"),
            "{w:#?}"
        );
        assert_eq!(w[6], "issue edit 5 -R acme/hub --add-assignee ana,bia");
        assert_eq!(
            w[7],
            "issue edit 5 -R acme/hub --add-label spec-wave:bug-approved"
        );
        assert!(
            w[8].contains("fieldId=F_AREA") && w[8].contains("a_backend"),
            "{w:#?}"
        );
        assert_eq!(w.len(), 9, "{w:#?}");
        assert!(
            r.lines[0].contains("\"v3 nova\" was created (#7)"),
            "{:?}",
            r.lines
        );

        // what is refused, before any read
        for (edit, why) in [
            (
                Edit {
                    add_labels: vec!["[BUG]".into()],
                    ..Default::default()
                },
                "change it with --type",
            ),
            (
                Edit {
                    remove_labels: vec!["P1".into()],
                    ..Default::default()
                },
                "change it with --priority",
            ),
            (
                Edit {
                    area: Some(Some("Cozinha".into())),
                    ..Default::default()
                },
                "is not an area",
            ),
            (
                Edit {
                    add_labels: vec!["x".into()],
                    remove_labels: vec!["x".into()],
                    ..Default::default()
                },
                "both added and removed",
            ),
        ] {
            let e = ops.edit_plan(5, &edit).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        // a milestone nobody has is created only when asked
        let e = ops
            .edit_plan(
                5,
                &Edit {
                    milestone: Some(Some("v9".into())),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(e.contains("--create-milestone creates it"), "{e}");
    }
}
