//! Every write a Project makes on GitHub, all through `gh`. Nothing else
//! in `project` changes anything there, and a model never calls these:
//! they are run by a verb the operator gave (`project::ops`).
//!
//! The mutations are the ones spec-wave's GitHub plugin uses
//! (`spec-wave-cli` `src/api/github-graphql.mjs`, read on 2026-11-18):
//! `addProjectV2ItemById`, `updateProjectV2ItemFieldValue` with a
//! `singleSelectOptionId`, and `addSubIssue`.

use super::config::{self, ProjectConfig, Role};
use super::contract::FIELD_STAGE;
use super::github::{self, FieldIds, gh, graphql, json};
use crate::factory::deliver::Tools;
use serde_json::Value;
use std::collections::BTreeMap;

/// The ids a board write needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    pub project_id: String,
    pub fields: BTreeMap<String, FieldIds>,
}

impl Board {
    /// The board's ids: from `.spec-wave.json` when it has them (the
    /// hub's own file, or the hub's checkout beside a code repository),
    /// else read from the board itself by its id.
    pub fn resolve(
        tools: &Tools,
        cfg: &ProjectConfig,
        seen_board: Option<&str>,
    ) -> Result<Board, String> {
        let from_file = |c: &ProjectConfig| -> Option<Board> {
            let b = c.board.as_ref()?;
            let stage = b.fields.get(FIELD_STAGE)?;
            if b.id.is_empty() || stage.id.is_empty() || stage.options.is_empty() {
                return None;
            }
            Some(Board {
                project_id: b.id.clone(),
                fields: b
                    .fields
                    .iter()
                    .map(|(name, f)| {
                        (
                            name.clone(),
                            FieldIds {
                                id: f.id.clone(),
                                options: f.options.clone(),
                            },
                        )
                    })
                    .collect(),
            })
        };
        if let Some(b) = from_file(cfg) {
            return Ok(b);
        }
        let beside = (cfg.role == Role::Code)
            .then(|| cfg.root().parent().map(|p| p.join(&cfg.hub_repo().repo)))
            .flatten()
            .and_then(|dir| config::load(&dir).ok())
            .filter(|c| c.role == Role::Hub);
        if let Some(b) = beside.as_ref().and_then(from_file) {
            return Ok(b);
        }
        let id = cfg
            .board
            .as_ref()
            .map(|b| b.id.clone())
            .filter(|id| !id.is_empty())
            .or_else(|| {
                beside
                    .as_ref()
                    .and_then(|c| c.board.as_ref())
                    .map(|b| b.id.clone())
            })
            .or_else(|| seen_board.map(str::to_string))
            .ok_or_else(|| {
                "the board is not known: .spec-wave.json names no Project, and no issue read so far is on one"
                    .to_string()
            })?;
        let fields = github::board_fields(tools, cfg.root(), &id)?;
        if !fields.contains_key(FIELD_STAGE) {
            return Err(format!(
                "the board has no `{FIELD_STAGE}` field: it is not a spec-wave board"
            ));
        }
        Ok(Board {
            project_id: id,
            fields,
        })
    }
}

/// An issue just created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    pub number: u64,
    pub node_id: String,
    /// GitHub's database id, which the blocked-by relation asks for.
    pub id: u64,
    pub url: String,
}

pub fn create_issue(
    tools: &Tools,
    cfg: &ProjectConfig,
    title: &str,
    body: &str,
    labels: &[String],
    milestone: Option<u64>,
) -> Result<Created, String> {
    let what = "gh api (create issue)";
    let path = format!("repos/{}/issues", cfg.hub_repo().slug());
    let mut args: Vec<String> = vec![
        "api".into(),
        "-X".into(),
        "POST".into(),
        path,
        "-f".into(),
        format!("title={title}"),
        "-f".into(),
        format!("body={body}"),
    ];
    for l in labels {
        args.push("-f".into());
        args.push(format!("labels[]={l}"));
    }
    if let Some(m) = milestone {
        args.push("-F".into());
        args.push(format!("milestone={m}"));
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let v = json(&gh(tools, cfg.root(), &refs, what)?, what)?;
    Ok(Created {
        number: v
            .get("number")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("{what}: no issue number in the answer"))?,
        id: v.get("id").and_then(Value::as_u64).unwrap_or(0),
        node_id: v
            .get("node_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        url: v
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    })
}

fn issue_edit(
    tools: &Tools,
    cfg: &ProjectConfig,
    number: u64,
    flag: &str,
    label: &str,
) -> Result<(), String> {
    gh(
        tools,
        cfg.root(),
        &[
            "issue",
            "edit",
            &number.to_string(),
            "-R",
            &cfg.hub_repo().slug(),
            flag,
            label,
        ],
        "gh issue edit",
    )
    .map(|_| ())
}

pub fn add_label(
    tools: &Tools,
    cfg: &ProjectConfig,
    number: u64,
    label: &str,
) -> Result<(), String> {
    issue_edit(tools, cfg, number, "--add-label", label)
}

pub fn remove_label(
    tools: &Tools,
    cfg: &ProjectConfig,
    number: u64,
    label: &str,
) -> Result<(), String> {
    issue_edit(tools, cfg, number, "--remove-label", label)
}

/// Replaces an issue's description with the text of `file`.
pub fn set_body(
    tools: &Tools,
    cfg: &ProjectConfig,
    number: u64,
    file: &std::path::Path,
) -> Result<(), String> {
    gh(
        tools,
        cfg.root(),
        &[
            "issue",
            "edit",
            &number.to_string(),
            "-R",
            &cfg.hub_repo().slug(),
            "--body-file",
            &file.to_string_lossy(),
        ],
        "gh issue edit",
    )
    .map(|_| ())
}

pub fn comment(tools: &Tools, cfg: &ProjectConfig, number: u64, body: &str) -> Result<(), String> {
    gh(
        tools,
        cfg.root(),
        &[
            "issue",
            "comment",
            &number.to_string(),
            "-R",
            &cfg.hub_repo().slug(),
            "--body",
            body,
        ],
        "gh issue comment",
    )
    .map(|_| ())
}

/// Replaces a milestone's description.
pub fn set_milestone_description(
    tools: &Tools,
    cfg: &ProjectConfig,
    number: u64,
    description: &str,
) -> Result<(), String> {
    gh(
        tools,
        cfg.root(),
        &[
            "api",
            "-X",
            "PATCH",
            &format!("repos/{}/milestones/{number}", cfg.hub_repo().slug()),
            "-f",
            &format!("description={description}"),
        ],
        "gh api (milestone description)",
    )
    .map(|_| ())
}

/// Closes an issue. `reason` is GitHub's: `completed`, `not_planned` or
/// `duplicate`.
pub fn close(tools: &Tools, cfg: &ProjectConfig, number: u64, reason: &str) -> Result<(), String> {
    gh(
        tools,
        cfg.root(),
        &[
            "api",
            "-X",
            "PATCH",
            &format!("repos/{}/issues/{number}", cfg.hub_repo().slug()),
            "-f",
            "state=closed",
            "-f",
            &format!("state_reason={reason}"),
        ],
        "gh api (close issue)",
    )
    .map(|_| ())
}

/// Changes an issue's title, its milestone or both in one call.
/// `milestone`: `Some(None)` takes the issue out of its milestone.
/// Probed with `gh api --help` on 2026-11-25: `-F` sends an integer and
/// the literal `null` as JSON, which is what GitHub's REST
/// `PATCH /repos/{owner}/{repo}/issues/{n}` takes for `milestone`.
pub fn patch_issue(
    tools: &Tools,
    cfg: &ProjectConfig,
    number: u64,
    title: Option<&str>,
    milestone: Option<Option<u64>>,
) -> Result<(), String> {
    let mut args: Vec<String> = vec![
        "api".into(),
        "-X".into(),
        "PATCH".into(),
        format!("repos/{}/issues/{number}", cfg.hub_repo().slug()),
    ];
    if let Some(t) = title {
        args.push("-f".into());
        args.push(format!("title={t}"));
    }
    if let Some(m) = milestone {
        args.push("-F".into());
        args.push(match m {
            Some(n) => format!("milestone={n}"),
            None => "milestone=null".into(),
        });
    }
    if args.len() == 4 {
        return Ok(());
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    gh(tools, cfg.root(), &refs, "gh api (edit issue)").map(|_| ())
}

/// Creates an open milestone and answers its number.
/// `POST /repos/{owner}/{repo}/milestones` with `title` (probed with
/// `gh api --help` on 2026-11-28: `-f` sends a string field).
pub fn create_milestone(tools: &Tools, cfg: &ProjectConfig, title: &str) -> Result<u64, String> {
    let what = "gh api (create milestone)";
    let out = gh(
        tools,
        cfg.root(),
        &[
            "api",
            "-X",
            "POST",
            &format!("repos/{}/milestones", cfg.hub_repo().slug()),
            "-f",
            &format!("title={title}"),
        ],
        what,
    )?;
    serde_json::from_str::<serde_json::Value>(&out)
        .ok()
        .and_then(|v| v.get("number").and_then(serde_json::Value::as_u64))
        .ok_or_else(|| format!("{what}: the answer names no milestone number"))
}

/// Adds and removes assignees in one call. Probed with
/// `gh issue edit --help` on 2026-11-28: `--add-assignee` and
/// `--remove-assignee` each take logins separated by commas.
pub fn set_assignees(
    tools: &Tools,
    cfg: &ProjectConfig,
    number: u64,
    add: &[String],
    remove: &[String],
) -> Result<(), String> {
    let slug = cfg.hub_repo().slug();
    let n = number.to_string();
    let (plus, minus) = (add.join(","), remove.join(","));
    let mut args = vec!["issue", "edit", n.as_str(), "-R", slug.as_str()];
    if !add.is_empty() {
        args.extend(["--add-assignee", plus.as_str()]);
    }
    if !remove.is_empty() {
        args.extend(["--remove-assignee", minus.as_str()]);
    }
    if args.len() == 5 {
        return Ok(());
    }
    gh(tools, cfg.root(), &args, "gh issue edit (assignees)").map(|_| ())
}

/// GitHub's database id of an issue.
pub fn issue_id(tools: &Tools, cfg: &ProjectConfig, number: u64) -> Result<u64, String> {
    let what = "gh api (issue id)";
    let out = gh(
        tools,
        cfg.root(),
        &[
            "api",
            &format!("repos/{}/issues/{number}", cfg.hub_repo().slug()),
            "--jq",
            ".id",
        ],
        what,
    )?;
    out.trim()
        .parse()
        .map_err(|_| format!("{what}: #{number} answered no id"))
}

/// Records that `number` is blocked by the issue with database id
/// `blocker_id`: GitHub's native dependency, which takes neither a number
/// nor a node id.
pub fn add_blocked_by(
    tools: &Tools,
    cfg: &ProjectConfig,
    number: u64,
    blocker_id: u64,
) -> Result<(), String> {
    gh(
        tools,
        cfg.root(),
        &[
            "api",
            "-X",
            "POST",
            &format!(
                "repos/{}/issues/{number}/dependencies/blocked_by",
                cfg.hub_repo().slug()
            ),
            "-F",
            &format!("issue_id={blocker_id}"),
        ],
        "gh api (blocked by)",
    )
    .map(|_| ())
}

pub fn add_sub_issue(
    tools: &Tools,
    cfg: &ProjectConfig,
    parent_node: &str,
    child_node: &str,
) -> Result<(), String> {
    graphql(
        tools,
        cfg.root(),
        "mutation($issueId:ID!,$subIssueId:ID!){addSubIssue(input:{issueId:$issueId,subIssueId:$subIssueId}){subIssue{id number}}}",
        &[("issueId", parent_node), ("subIssueId", child_node)],
    )
    .map(|_| ())
}

/// Puts an issue on the board and answers its item id. Adding one that
/// is there already answers the item it has.
pub fn add_to_board(
    tools: &Tools,
    cfg: &ProjectConfig,
    board: &Board,
    issue_node: &str,
) -> Result<String, String> {
    let v = graphql(
        tools,
        cfg.root(),
        "mutation($projectId:ID!,$contentId:ID!){addProjectV2ItemById(input:{projectId:$projectId,contentId:$contentId}){item{id}}}",
        &[("projectId", &board.project_id), ("contentId", issue_node)],
    )?;
    v.pointer("/data/addProjectV2ItemById/item/id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "the board did not answer an item id".to_string())
}

/// Sets a single-select field of a board item. `Ok(false)`: the board has
/// no such field or option, and nothing was written.
pub fn set_field(
    tools: &Tools,
    cfg: &ProjectConfig,
    board: &Board,
    item_id: &str,
    field: &str,
    option: &str,
) -> Result<bool, String> {
    let Some(f) = board.fields.get(field) else {
        return Ok(false);
    };
    let Some(option_id) = f.options.get(option) else {
        return Ok(false);
    };
    graphql(
        tools,
        cfg.root(),
        "mutation($projectId:ID!,$itemId:ID!,$fieldId:ID!,$optionId:String!){updateProjectV2ItemFieldValue(input:{projectId:$projectId,itemId:$itemId,fieldId:$fieldId,value:{singleSelectOptionId:$optionId}}){projectV2Item{id}}}",
        &[
            ("projectId", &board.project_id),
            ("itemId", item_id),
            ("fieldId", &f.id),
            ("optionId", option_id),
        ],
    )?;
    Ok(true)
}

/// Empties a field of a board item. `Ok(false)`: the board has no such
/// field, and nothing was written. The input's keys (`projectId`,
/// `itemId`, `fieldId`) were read from GitHub's schema on 2026-11-25.
pub fn clear_field(
    tools: &Tools,
    cfg: &ProjectConfig,
    board: &Board,
    item_id: &str,
    field: &str,
) -> Result<bool, String> {
    let Some(f) = board.fields.get(field) else {
        return Ok(false);
    };
    graphql(
        tools,
        cfg.root(),
        "mutation($projectId:ID!,$itemId:ID!,$fieldId:ID!){clearProjectV2ItemFieldValue(input:{projectId:$projectId,itemId:$itemId,fieldId:$fieldId}){projectV2Item{id}}}",
        &[
            ("projectId", &board.project_id),
            ("itemId", item_id),
            ("fieldId", &f.id),
        ],
    )?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn the_boards_ids_come_from_the_file_when_it_has_them() {
        let cfg = config::parse(
            r#"{"owner":"acme","repo":"hub","project":{"id":"PVT_x","fields":{
                "Etapa":{"id":"F1","options":{"✅ Ready":"o1"}},
                "Status":{"id":"F2","options":{"Todo":"s1"}}}}}"#,
            PathBuf::from("/w/hub/.spec-wave.json"),
        )
        .unwrap();
        // a `gh` that cannot run: resolving must not need it
        let tools = Tools {
            gh: "/nonexistent/gh".into(),
        };
        let b = Board::resolve(&tools, &cfg, None).unwrap();
        assert_eq!(b.project_id, "PVT_x");
        assert_eq!(b.fields["Etapa"].options["✅ Ready"], "o1");
        assert_eq!(b.fields["Status"].id, "F2");
    }

    #[test]
    fn with_no_board_named_anywhere_it_says_so() {
        let cfg = config::parse(
            r#"{"owner":"acme","repo":"hub"}"#,
            PathBuf::from("/w/hub/.spec-wave.json"),
        )
        .unwrap();
        let tools = Tools {
            gh: "/nonexistent/gh".into(),
        };
        let e = Board::resolve(&tools, &cfg, None).unwrap_err();
        assert!(e.contains("the board is not known"), "{e}");
        // an id seen on an issue is used, and then the board is asked
        assert!(
            Board::resolve(&tools, &cfg, Some("PVT_seen"))
                .unwrap_err()
                .contains("gh")
        );
    }
}
