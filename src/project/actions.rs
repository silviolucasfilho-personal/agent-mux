//! `[project] engine = "actions"`: a document step is the repository's
//! own Action (spec §6.1, §42.12).
//!
//! agent-mux's flows run every step by default. A team that wants its
//! spec-wave workflows to write the documents sets the engine to
//! `actions`: then a document step is **started by applying its trigger
//! label**, as a person would on GitHub's site, and followed through the
//! workflow run the label started. agent-mux runs no session, publishes
//! nothing and comments nothing for that step: the Action does.
//! Development, review, merge, QA, triage and moves are agent-mux's in
//! either setting.
//!
//! The command lines were probed with `gh run list --help` on
//! 2026-11-28: `--event`, `--limit`, `--json` with the fields
//! `databaseId, status, conclusion, workflowName, url, createdAt, event`.

use super::config::ProjectConfig;
use super::contract::*;
use super::critique::Kind;
use super::run::Planned;
use crate::factory::deliver::Tools;
use serde_json::Value;
use std::time::{Duration, Instant};

/// Who runs a document step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Engine {
    /// agent-mux's own flows.
    #[default]
    Own,
    /// The repository's Actions, by trigger label.
    Actions,
}

impl Engine {
    pub fn parse(raw: &str) -> Result<Engine, String> {
        match raw.trim() {
            "" | "own" => Ok(Engine::Own),
            "actions" => Ok(Engine::Actions),
            other => Err(format!("engine = {other:?}: use \"own\" or \"actions\"")),
        }
    }
}

/// The label that fires spec-wave's workflow for a planned step, and
/// what the step is, for a reader. `None`: the step has no Action of its
/// own (a build, the audit of a spec), and agent-mux runs it.
pub fn trigger_of(planned: &Planned) -> Option<(&'static str, String)> {
    match planned {
        Planned::Generate(g) => {
            let label = match g.doc {
                "spec" => LABEL_SPEC,
                "plan" => LABEL_PLAN,
                "bug" => LABEL_BUG,
                "decomposition" => LABEL_DECOMPOSE,
                "qa-plan" => LABEL_QA,
                _ => return None,
            };
            Some((label, format!("write {}", g.path)))
        }
        Planned::Critique(job) => {
            let label = match job.kind {
                // `critique.yml` audits the plan as it is
                Kind::Plan => LABEL_CRITIQUE,
                // these workflows audit the document that is there
                Kind::Stories => LABEL_DECOMPOSE,
                Kind::Bug => LABEL_BUG,
                Kind::Qa => LABEL_QA,
                // no workflow audits a spec on its own
                Kind::Spec => return None,
            };
            Some((label, format!("audit {}", job.kind.document())))
        }
        // `validate.yml` answers `spec-wave:ready`
        Planned::Validate => Some((LABEL_READY, "validate the documents".to_string())),
        // `decompose.yml` answers `spec-wave:decompose-apply`: it creates
        // the Stories and Tasks of the reviewed draft. The label is the
        // approval, so the caller applies it only on `--apply`
        Planned::Apply => Some((
            LABEL_DECOMPOSE_APPLY,
            "apply the reviewed draft".to_string(),
        )),
        _ => None,
    }
}

/// A workflow run, as `gh run list` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub id: u64,
    /// `queued`, `in_progress`, `completed`, …
    pub status: String,
    /// `success`, `failure`, `skipped`, `cancelled`, …; empty while it runs.
    pub conclusion: String,
    pub workflow: String,
    pub url: String,
    pub event: String,
    /// What GitHub shows as the run's title: for a run an issue event
    /// started, the issue's title (the flow's workflows set no
    /// `run-name`).
    pub title: String,
    /// When it was created, as GitHub writes it.
    pub created: String,
}

impl Run {
    pub fn done(&self) -> bool {
        self.status == "completed"
    }
}

/// The runs of a `gh run list --json …` answer.
pub fn parse_runs(json: &str) -> Result<Vec<Run>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("gh run list: {e}"))?;
    let text = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Ok(v.as_array()
        .ok_or("gh run list answered no list")?
        .iter()
        .filter_map(|r| {
            Some(Run {
                id: r.get("databaseId")?.as_u64()?,
                status: text(r, "status"),
                conclusion: text(r, "conclusion"),
                workflow: text(r, "workflowName"),
                url: text(r, "url"),
                event: text(r, "event"),
                title: text(r, "displayTitle"),
                created: text(r, "createdAt"),
            })
        })
        .collect())
}

/// The last runs an issue event started in the hub.
pub fn runs(tools: &Tools, cfg: &ProjectConfig) -> Result<Vec<Run>, String> {
    let slug = cfg.hub_repo().slug();
    let out = std::process::Command::new(&tools.gh)
        .args([
            "run",
            "list",
            "-R",
            &slug,
            "--event",
            "issues",
            "--limit",
            "30",
            "--json",
            "databaseId,status,conclusion,workflowName,url,createdAt,event,displayTitle",
        ])
        .current_dir(cfg.root())
        .output()
        .map_err(|e| format!("gh run list: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "gh run list: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    parse_runs(&String::from_utf8_lossy(&out.stdout))
}

/// How many runs of an item its card shows.
pub const CARD_RUNS: usize = 3;

/// The runs an issue's events started, newest first as GitHub lists
/// them, whoever put the label: the screen, another tool or a person on
/// GitHub's site (spec §44.6). A run is tied to its issue by its title,
/// the only thing `gh run list` says of the event; one that was skipped
/// answered another label and is left out.
pub fn runs_of(runs: &[Run], issue_title: &str) -> Vec<Run> {
    let title = issue_title.trim();
    if title.is_empty() {
        return Vec::new();
    }
    runs.iter()
        .filter(|r| r.title.trim() == title && r.conclusion != "skipped")
        .take(CARD_RUNS)
        .cloned()
        .collect()
}

/// One run as a line of the card.
pub fn run_line(r: &Run) -> String {
    let state = if r.done() {
        format!("ended {}", r.conclusion)
    } else {
        r.status.replace('_', " ")
    };
    format!("{} · {state} · {} · {}", r.workflow, r.created, r.url)
}

/// How the runs a label started ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// No run appeared: no workflow listens for issue labels here.
    NoRun,
    /// Runs appeared and every one was skipped: none answers this label.
    NoAnswer(Vec<Run>),
    /// Still going when the wait ended.
    Running(Vec<Run>),
    Passed(Vec<Run>),
    Failed(Vec<Run>),
}

/// Pure: what the runs that are new since the label say. A workflow that
/// listens for labels and is not this label's ends as `skipped`, so the
/// verdict is of the runs that were not.
pub fn verdict(new: &[Run]) -> Verdict {
    if new.is_empty() {
        return Verdict::NoRun;
    }
    if new.iter().any(|r| !r.done()) {
        return Verdict::Running(new.to_vec());
    }
    let answered: Vec<Run> = new
        .iter()
        .filter(|r| r.conclusion != "skipped")
        .cloned()
        .collect();
    if answered.is_empty() {
        return Verdict::NoAnswer(new.to_vec());
    }
    if answered.iter().all(|r| r.conclusion == "success") {
        Verdict::Passed(answered)
    } else {
        Verdict::Failed(answered)
    }
}

/// The runs of `now` that were not there before the label.
pub fn new_runs(now: &[Run], before: &[u64]) -> Vec<Run> {
    now.iter()
        .filter(|r| !before.contains(&r.id))
        .cloned()
        .collect()
}

/// Follows the runs the label started: waits `appear` for one to show
/// up, then up to `wait` for all of them to end, asking every `poll`.
/// `say` gets a line when a run appears and when one ends.
pub fn follow(
    tools: &Tools,
    cfg: &ProjectConfig,
    before: &[u64],
    appear: Duration,
    wait: Duration,
    poll: Duration,
    mut say: impl FnMut(String),
) -> Result<Verdict, String> {
    let start = Instant::now();
    let mut seen: Vec<u64> = Vec::new();
    let mut ended: Vec<u64> = Vec::new();
    loop {
        let new = new_runs(&runs(tools, cfg)?, before);
        for r in &new {
            if !seen.contains(&r.id) {
                seen.push(r.id);
                say(format!("run started: {} ({})", r.workflow, r.url));
            }
            if r.done() && !ended.contains(&r.id) {
                ended.push(r.id);
                if r.conclusion != "skipped" {
                    say(format!("run ended {}: {}", r.conclusion, r.workflow));
                }
            }
        }
        let v = verdict(&new);
        match &v {
            Verdict::NoRun if start.elapsed() < appear => {}
            Verdict::Running(_) if start.elapsed() < wait => {}
            _ => return Ok(v),
        }
        std::thread::sleep(poll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_validation_and_an_apply_have_their_trigger_and_a_stop_has_none() {
        assert_eq!(
            trigger_of(&Planned::Validate).map(|t| t.0),
            Some("spec-wave:ready")
        );
        assert_eq!(
            trigger_of(&Planned::Apply).map(|t| t.0),
            Some("spec-wave:decompose-apply")
        );
        assert!(
            trigger_of(&Planned::NeedsHuman {
                kind: Kind::Plan,
                attempt: 3,
                max: 3
            })
            .is_none()
        );
    }

    fn run(id: u64, status: &str, conclusion: &str) -> Run {
        Run {
            id,
            status: status.into(),
            conclusion: conclusion.into(),
            workflow: format!("wf-{id}"),
            url: format!("u{id}"),
            event: "issues".into(),
            title: String::new(),
            created: String::new(),
        }
    }

    #[test]
    fn the_engine_is_own_unless_the_setting_says_actions() {
        assert_eq!(Engine::parse("").unwrap(), Engine::Own);
        assert_eq!(Engine::parse(" own ").unwrap(), Engine::Own);
        assert_eq!(Engine::parse("actions").unwrap(), Engine::Actions);
        assert!(
            Engine::parse("github")
                .unwrap_err()
                .contains("\"own\" or \"actions\"")
        );
    }

    #[test]
    fn gh_runs_are_read_and_only_the_new_ones_count() {
        let json = r#"[
          {"databaseId": 9, "status": "completed", "conclusion": "skipped", "workflowName": "critique", "url": "u9", "event": "issues", "createdAt": "x"},
          {"databaseId": 8, "status": "in_progress", "conclusion": "", "workflowName": "generate-spec", "url": "u8", "event": "issues"},
          {"databaseId": 3, "status": "completed", "conclusion": "success", "workflowName": "old", "url": "u3", "event": "issues"},
          {"status": "completed"}
        ]"#;
        let all = parse_runs(json).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[1].workflow, "generate-spec");
        let new = new_runs(&all, &[3]);
        assert_eq!(new.iter().map(|r| r.id).collect::<Vec<_>>(), [9, 8]);
        assert!(parse_runs("{}").is_err());
        assert!(parse_runs("nope").is_err());
    }

    #[test]
    fn the_verdict_is_of_the_runs_that_answered_the_label() {
        assert_eq!(verdict(&[]), Verdict::NoRun);
        // one still going: nothing is known yet
        assert!(matches!(
            verdict(&[run(1, "completed", "skipped"), run(2, "in_progress", "")]),
            Verdict::Running(_)
        ));
        // every workflow skipped: none listens for this label
        assert!(matches!(
            verdict(&[run(1, "completed", "skipped")]),
            Verdict::NoAnswer(_)
        ));
        // the skipped ones are not the answer
        let passed = verdict(&[
            run(1, "completed", "skipped"),
            run(2, "completed", "success"),
        ]);
        assert_eq!(
            passed,
            Verdict::Passed(vec![run(2, "completed", "success")])
        );
        assert!(matches!(
            verdict(&[run(2, "completed", "success"), run(3, "completed", "failure")]),
            Verdict::Failed(r) if r.len() == 2
        ));
        assert!(matches!(
            verdict(&[run(3, "completed", "cancelled")]),
            Verdict::Failed(_)
        ));
    }

    #[test]
    fn the_runs_of_an_issue_are_told_by_its_title() {
        let mut a = run(3, "in_progress", "");
        a.title = "[FEATURE] Pedidos".into();
        a.workflow = "Generate Spec".into();
        a.created = "2026-12-03T10:00:00Z".into();
        a.url = "https://github.com/acme/hub/actions/runs/3".into();
        let mut skipped = run(2, "completed", "skipped");
        skipped.title = "[FEATURE] Pedidos".into();
        let mut other = run(1, "completed", "success");
        other.title = "[FEATURE] Outra".into();
        let mut done = run(0, "completed", "failure");
        done.title = " [FEATURE] Pedidos ".into();
        done.workflow = "Critique Plan".into();
        let all = vec![a.clone(), skipped, other, done.clone()];
        assert_eq!(
            runs_of(&all, "[FEATURE] Pedidos"),
            vec![a.clone(), done.clone()]
        );
        assert!(runs_of(&all, "").is_empty());
        assert_eq!(
            run_line(&a),
            "Generate Spec · in progress · 2026-12-03T10:00:00Z · https://github.com/acme/hub/actions/runs/3"
        );
        assert!(run_line(&done).starts_with("Critique Plan · ended failure · "));
        // gh's answer carries the title
        let parsed = parse_runs(
            r#"[{"databaseId":9,"status":"queued","conclusion":"","workflowName":"W","url":"u","event":"issues","displayTitle":"T","createdAt":"c"}]"#,
        )
        .unwrap();
        assert_eq!(
            (parsed[0].title.as_str(), parsed[0].created.as_str()),
            ("T", "c")
        );
    }
}
