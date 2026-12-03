//! `agent-mux project mode|repo|refresh|update|uninstall` and
//! `project files --update` run as a process (spec §43) over a stand-in
//! `gh`. No test reaches GitHub.
#![cfg(unix)]

use agent_mux::project::contract::STAGE_ORDER;
use agent_mux::project::init;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

struct Fx {
    _temp: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
}

/// The hub's file as an older spec-wave wrote it, with keys agent-mux
/// does not know.
const OLD_FILE: &str = "{\n  \"version\": \"1.2.0\",\n  \"role\": \"hub\",\n  \"owner\": \"acme\",\n  \"repo\": \"hub\",\n  \"project\": {\n    \"title\": \"Old title\",\n    \"url\": \"https://github.com/orgs/acme/projects/7\",\n    \"id\": \"PVT_1\",\n    \"number\": 7,\n    \"etapaFieldId\": \"F_etapa\",\n    \"stageOptions\": {\n      \"📥 Backlog\": \"e1\"\n    }\n  },\n  \"ai\": {\n    \"provider\": \"anthropic\",\n    \"modelAliases\": {\n      \"fast\": \"claude-haiku\"\n    }\n  },\n  \"codeReview\": {\n    \"linkMode\": \"strict\"\n  },\n  \"initializedAt\": \"2026-01-01T00:00:00.000Z\"\n}\n";

fn label(name: &str, color: &str, description: &str) -> String {
    serde_json::json!({ "name": name, "color": color, "description": description }).to_string()
}

/// A checkout of `acme/hub` with its file, and a `gh` that keeps the
/// repository variable, the labels and the board in files.
fn fx() -> Fx {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("hub");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join(".spec-wave.json"), OLD_FILE).unwrap();
    // every label of the flow but one, one with an old description, the
    // model's, and three under `spec-wave:` the flow no longer knows
    let all = init::all_labels();
    let mut labels: Vec<String> = all
        .iter()
        .skip(2)
        .map(|(n, c, d)| label(n, &c.to_lowercase(), d))
        .collect();
    labels.push(label(all[1].0, all[1].1, "an older description"));
    labels.push(label(
        "spec-wave:model:fast",
        "5319E7",
        "Gera esta issue com claude-haiku",
    ));
    labels.push(label("spec-wave:force", "000000", "gone"));
    labels.push(label("spec-wave:in-use", "000000", "gone, on an issue"));
    labels.push(label(
        "spec-wave:uncounted",
        "000000",
        "gone, not countable",
    ));
    labels.push(label("team:backend", "000000", "the team's"));
    std::fs::write(root.join("labels.json"), format!("[{}]", labels.join(","))).unwrap();
    std::fs::write(
        root.join("board.json"),
        r#"{"id":"PVT_1","number":7,"title":"hub — Spec Wave","url":"https://github.com/orgs/acme/projects/7","closed":false,"fields":{"nodes":[
          {"id":"F_etapa","name":"Etapa","options":[{"id":"e1","name":"📥 Backlog"},{"id":"ex","name":"Invented"},{"id":"e2","name":"✅ Ready"}]},
          {"id":"F_type","name":"Work Item Type","options":[{"id":"t1","name":"Feature"}]},
          {"id":"F_release","name":"Release","dataType":"TEXT"}]}}"#,
    )
    .unwrap();
    // what the board is after a sync: every stage, the old ids kept
    let mut after: Vec<String> = STAGE_ORDER
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let id = match *name {
                "📥 Backlog" => "e1".to_string(),
                "✅ Ready" => "e2".to_string(),
                _ => format!("n{i}"),
            };
            format!(r#"{{"id":"{id}","name":"{name}"}}"#)
        })
        .collect();
    after.push(r#"{"id":"ex","name":"Invented"}"#.to_string());
    std::fs::write(
        root.join("board-after.json"),
        format!(
            r#"{{"id":"PVT_1","number":7,"title":"hub — Spec Wave","url":"https://github.com/orgs/acme/projects/7","closed":false,"fields":{{"nodes":[
          {{"id":"F_etapa","name":"Etapa","options":[{}]}},
          {{"id":"F_type","name":"Work Item Type","options":[{{"id":"t1","name":"Feature"}}]}}]}}}}"#,
            after.join(",")
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let gh = root.join("bin/gh");
    std::fs::write(
        &gh,
        format!(
            r#"#!/bin/sh
d='{}'
printf '%s\n' "$(printf '%s ' "$@" | tr '\n' ' ')" >> "$d/gh-calls"
case "$*" in
  "api repos/acme/hub/actions/variables/SPEC_WAVE_EXECUTION")
    if [ -f "$d/var-forbidden" ]; then echo "gh: Resource not accessible by integration (HTTP 403)" >&2; exit 1; fi
    if [ -f "$d/var" ]; then printf '{{"name":"SPEC_WAVE_EXECUTION","value":"%s"}}' "$(cat "$d/var")"; else echo "gh: Not Found (HTTP 404)" >&2; exit 1; fi ;;
  "variable set SPEC_WAVE_EXECUTION -R acme/hub --body "*)
    if [ -f "$d/var-forbidden" ]; then echo "HTTP 403: Resource not accessible" >&2; exit 1; fi
    printf '%s' "$7" > "$d/var" ;;
  "variable delete SPEC_WAVE_EXECUTION -R acme/hub")
    if [ -f "$d/var-forbidden" ]; then echo "HTTP 403: Resource not accessible" >&2; exit 1; fi
    rm -f "$d/var" ;;
  "pr list"*) if [ -f "$d/pr-open" ]; then echo '[{{"url":"https://github.com/acme/hub/pull/12"}}]'; else echo '[]'; fi ;;
  "pr create"*) touch "$d/pr-open"; echo 'https://github.com/acme/hub/pull/12' ;;
  "label list"*) cat "$d/labels.json" ;;
  "label create"*|"label edit"*|"label delete"*) echo ok ;;
  "issue list -R acme/hub --label spec-wave:in-use "*) echo '[{{"number":4}},{{"number":9}}]' ;;
  "issue list -R acme/hub --label spec-wave:uncounted "*) echo "HTTP 502" >&2; exit 1 ;;
  "issue list"*) echo '[]' ;;
  "api repos/acme/api") echo '{{"permissions":{{"push":true}}}}' ;;
  "api repos/acme/"*) echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
  *"updateProjectV2Field"*) cp "$d/board-after.json" "$d/board.json"; echo '{{"data":{{"updateProjectV2Field":{{"projectV2Field":{{"id":"F_etapa","name":"Etapa"}}}}}}}}' ;;
  *"node(id:"*) printf '{{"data":{{"node":%s}}}}' "$(cat "$d/board.json")" ;;
  *) echo "unexpected: $*" >&2; exit 2 ;;
esac
"#,
            root.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    Fx {
        _temp: temp,
        root,
        repo,
    }
}

fn run(f: &Fx, args: &[&str]) -> (Option<i32>, String) {
    let path = format!(
        "{}:{}",
        f.root.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new(env!("CARGO_BIN_EXE_agent-mux"))
        .arg("project")
        .args(args)
        .env("HOME", f.root.join("home"))
        .env("USERPROFILE", f.root.join("home"))
        .env("PATH", path)
        .env("AGENT_MUX_TRACE_DB", f.root.join("traces.db"))
        .env("AGENT_MUX_RUNTIME_DIR", f.root.join("runtime"))
        .env("AGENT_MUX_LIBRARY_DIR", f.root.join("library"))
        .env("AGENT_MUX_MEMORY_FEED", "off")
        // none of these commands runs spec-wave's CLI: one that did would fail
        .env("AGENT_MUX_SPEC_WAVE", "/nonexistent/spec-wave")
        .current_dir(&f.repo)
        .output()
        .unwrap();
    (
        out.status.code(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn calls(f: &Fx) -> Vec<String> {
    std::fs::read_to_string(f.root.join("gh-calls"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim_end().to_string())
        .collect()
}

fn writes(f: &Fx) -> Vec<String> {
    calls(f)
        .into_iter()
        .filter(|c| {
            c.contains("mutation")
                || c.starts_with("variable ")
                || ["label create", "label edit", "label delete"]
                    .iter()
                    .any(|w| c.starts_with(w))
        })
        .collect()
}

fn file(f: &Fx) -> String {
    std::fs::read_to_string(f.repo.join(".spec-wave.json")).unwrap()
}

#[test]
fn mode_writes_both_sides_of_the_switch_and_says_when_one_is_left() {
    let f = fx();
    // the report: actions, the variable absent
    let (code, out) = run(&f, &["mode"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("Execution on GitHub Actions"), "{out}");
    assert!(out.contains("is not set, as it must be"), "{out}");

    // a target without --yes is a plan
    let (code, out) = run(&f, &["mode", "local"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("execution.mode actions → local"), "{out}");
    assert!(out.contains("set to `local` (now not set)"), "{out}");
    assert!(out.contains("Nothing was written"), "{out}");
    assert_eq!(file(&f), OLD_FILE);
    assert!(writes(&f).is_empty());

    let (code, out) = run(&f, &["mode", "local", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    assert_eq!(
        writes(&f),
        ["variable set SPEC_WAVE_EXECUTION -R acme/hub --body local"]
    );
    // one key added, last, and every other byte as it was
    assert_eq!(
        file(&f),
        OLD_FILE.replace(
            "\"initializedAt\": \"2026-01-01T00:00:00.000Z\"\n",
            "\"initializedAt\": \"2026-01-01T00:00:00.000Z\",\n  \"execution\": {\n    \"mode\": \"local\"\n  }\n"
        )
    );
    let (code, out) = run(&f, &["mode", "local", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("Already `local`"), "{out}");
    assert_eq!(writes(&f).len(), 1);

    // the file says local and the variable is gone: the case that costs money
    std::fs::remove_file(f.root.join("var")).unwrap();
    let (code, out) = run(&f, &["mode"]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("STILL fire"), "{out}");

    // back to actions with a variable nobody here may read or write: the
    // file is written, and the command does not say it worked
    std::fs::write(f.root.join("var"), "local").unwrap();
    std::fs::write(f.root.join("var-forbidden"), "").unwrap();
    let (code, out) = run(&f, &["mode", "actions", "--yes"]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("no permission to read it"), "{out}");
    assert!(
        out.contains("! the variable SPEC_WAVE_EXECUTION was not written"),
        "{out}"
    );
    assert!(file(&f).contains("\"mode\": \"actions\""));
    let (code, out) = run(&f, &["mode", "nonsense"]);
    assert_ne!(code, Some(0));
    assert!(out.contains("is not a mode"), "{out}");
}

#[test]
fn repo_links_and_unlinks_a_code_repository_in_the_file() {
    let f = fx();
    let (code, out) = run(&f, &["repo", "list"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("No code repository is linked"), "{out}");

    // a repository gh cannot read is refused before anything is written
    let (code, out) = run(&f, &["repo", "link", "web", "acme/nope", "--yes"]);
    assert_ne!(code, Some(0));
    assert!(
        out.contains("does not exist, or gh's login does not see it"),
        "{out}"
    );
    let (code, out) = run(&f, &["repo", "link", "API", "acme/api", "--yes"]);
    assert_ne!(code, Some(0));
    assert!(out.contains("is not a slug"), "{out}");
    assert_eq!(file(&f), OLD_FILE);

    let (code, out) = run(&f, &["repo", "link", "api", "acme/api"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("Nothing was written"), "{out}");
    assert_eq!(file(&f), OLD_FILE);

    let (code, out) = run(&f, &["repo", "link", "api", "acme/api", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("label repo:api created on acme/hub"), "{out}");
    assert!(
        out.contains("agent-mux project init --role code --repo acme/api --hub acme/hub --yes"),
        "{out}"
    );
    assert_eq!(
        writes(&f),
        [
            "label create repo:api -R acme/hub --color 0e8a16 --description Story toca o repositório api"
        ]
    );
    assert!(
        file(&f).ends_with(
            "  \"initializedAt\": \"2026-01-01T00:00:00.000Z\",\n  \"repositories\": [\n    {\n      \"slug\": \"api\",\n      \"owner\": \"acme\",\n      \"repo\": \"api\"\n    }\n  ]\n}\n"
        ),
        "{}",
        file(&f)
    );
    // the same link again changes nothing; the slug never moves
    let (_, out) = run(&f, &["repo", "link", "api", "acme/api", "--yes"]);
    assert!(out.contains("is linked already. Nothing to do"), "{out}");
    let (code, out) = run(&f, &["repo", "link", "api", "acme/other", "--yes"]);
    assert_ne!(code, Some(0));
    assert!(out.contains("never changes"), "{out}");

    let (_, out) = run(&f, &["repo", "list", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hub"]["repo"], "hub");
    assert_eq!(v["repositories"][0]["slug"], "api");

    let (code, out) = run(&f, &["repo", "unlink", "api", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(
        file(&f).ends_with("  \"repositories\": []\n}\n"),
        "{}",
        file(&f)
    );
    let (code, _) = run(&f, &["repo", "unlink", "api", "--yes"]);
    assert_ne!(code, Some(0));
    // no label is ever removed by an unlink
    assert!(!calls(&f).iter().any(|c| c.starts_with("label delete")));
}

#[test]
fn refresh_adds_the_missing_stages_with_every_id_kept_and_rewrites_the_boards_ids() {
    let f = fx();
    let (code, out) = run(&f, &["refresh"]);
    assert_ne!(code, Some(0));
    assert!(
        out.contains("--config") && out.contains("--stages"),
        "{out}"
    );

    let (code, out) = run(&f, &["refresh", "--stages"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(
        out.contains("= keep (outside the canonical flow): Invented"),
        "{out}"
    );
    assert!(out.contains("Nothing was sent to GitHub"), "{out}");
    assert!(writes(&f).is_empty());

    let (code, out) = run(&f, &["refresh", "--stages", "--config", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    let sent = writes(&f);
    assert_eq!(sent.len(), 1, "{sent:?}");
    // the options that were there travel with their ids; the new ones have none
    assert!(
        sent[0].contains(r#"{id:"e1",name:"📥 Backlog","#),
        "{}",
        sent[0]
    );
    assert!(
        sent[0].contains(r#"{id:"e2",name:"✅ Ready","#),
        "{}",
        sent[0]
    );
    assert!(
        sent[0].contains(r#"{id:"ex",name:"Invented",color:GRAY"#),
        "{}",
        sent[0]
    );
    assert_eq!(sent[0].matches("{id:").count(), 3, "{}", sent[0]);
    assert_eq!(sent[0].matches("name:").count(), STAGE_ORDER.len() + 1);
    assert!(sent[0].contains("field=F_etapa"), "{}", sent[0]);

    // the file: the version, the board as it is now, the older loose keys
    // gone, and the keys agent-mux does not know where they were
    let text = file(&f);
    assert!(
        text.starts_with("{\n  \"version\": \"1.7.6\",\n  \"role\": \"hub\","),
        "{text}"
    );
    assert!(
        text.contains("    \"title\": \"hub — Spec Wave\","),
        "{text}"
    );
    assert!(
        !text.contains("etapaFieldId") && !text.contains("stageOptions"),
        "{text}"
    );
    assert!(text.contains("\"Invented\": \"ex\""), "{text}");
    assert!(
        text.contains("  \"codeReview\": {\n    \"linkMode\": \"strict\"\n  },"),
        "{text}"
    );
    assert!(text.contains("\"refreshedAt\": \"20"), "{text}");
    let cfg = agent_mux::project::config::load(&f.repo).unwrap();
    assert_eq!(
        cfg.board.unwrap().fields["Etapa"].options.len(),
        STAGE_ORDER.len() + 1
    );
    // again: every stage is there, and nothing is sent
    let (code, out) = run(&f, &["refresh", "--stages", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("canonical stages already"), "{out}");
    assert_eq!(writes(&f).len(), 1);
}

#[test]
fn update_brings_the_file_the_files_and_the_labels_up_and_keeps_a_label_in_use() {
    let f = fx();
    // a workflow that is not the template, and the team's own file
    std::fs::create_dir_all(f.repo.join(".github/workflows")).unwrap();
    std::fs::create_dir_all(f.repo.join(".github/config")).unwrap();
    std::fs::write(f.repo.join(".github/workflows/qa.yml"), "name: old\n").unwrap();
    std::fs::write(
        f.repo.join(".github/config/tech_context.yml"),
        "stack: ours\n",
    )
    .unwrap();

    let (code, out) = run(&f, &["update"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(
        out.contains("update    the older format (no project.fields)"),
        "{out}"
    );
    assert!(
        out.contains("replace   .github/workflows/qa.yml (not the template)"),
        "{out}"
    );
    assert!(
        out.contains("write     .github/workflows/generate-spec.yml (absent)"),
        "{out}"
    );
    let all = init::all_labels();
    assert!(out.contains(&format!("create    {}", all[0].0)), "{out}");
    assert!(out.contains(&format!("update    {}", all[1].0)), "{out}");
    assert!(
        out.contains("remove    spec-wave:force, spec-wave:in-use, spec-wave:uncounted"),
        "{out}"
    );
    assert!(out.contains("Nothing was written"), "{out}");
    assert_eq!(file(&f), OLD_FILE);
    assert!(writes(&f).is_empty());
    assert_eq!(
        std::fs::read_to_string(f.repo.join(".github/workflows/qa.yml")).unwrap(),
        "name: old\n"
    );

    let (code, out) = run(&f, &["update", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    let sent = writes(&f);
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(sent[0].starts_with(&format!("label create {} -R acme/hub", all[0].0)));
    assert!(sent[1].starts_with(&format!("label edit {} -R acme/hub --color", all[1].0)));
    assert_eq!(sent[2], "label delete spec-wave:force -R acme/hub --yes");
    // a label on an open issue, or one that could not be counted, stays;
    // the model's label is the file's own and is never an orphan
    assert!(
        out.contains("label spec-wave:in-use: it is on 2 open issue(s): NOT removed"),
        "{out}"
    );
    assert!(
        out.contains("label spec-wave:uncounted: its use could not be confirmed"),
        "{out}"
    );
    assert!(!out.contains("spec-wave:model:fast"), "{out}");
    assert!(!out.contains("team:backend"), "{out}");
    // the files, in the checkout; the team's own file untouched
    let qa = std::fs::read_to_string(f.repo.join(".github/workflows/qa.yml")).unwrap();
    assert!(qa.contains("vars.SPEC_WAVE_EXECUTION != 'local'"), "{qa}");
    assert!(
        f.repo
            .join(".github/ISSUE_TEMPLATE/spec-template.md")
            .is_file()
    );
    assert_eq!(
        std::fs::read_to_string(f.repo.join(".github/config/tech_context.yml")).unwrap(),
        "stack: ours\n"
    );
    assert!(file(&f).contains("\"version\": \"1.7.6\""));
    assert!(file(&f).contains("\"fields\": {"));
    // nothing was pushed: no call wrote a file through the API
    assert!(!calls(&f).iter().any(|c| c.contains("contents")));

    // --force-labels removes the ones kept, without counting
    let before = calls(&f).len();
    let (code, out) = run(
        &f,
        &[
            "update",
            "--yes",
            "--force-labels",
            "--skip-files",
            "--skip-config",
        ],
    );
    assert_eq!(code, Some(0), "{out}");
    let after: Vec<String> = calls(&f)[before..].to_vec();
    assert!(after.contains(&"label delete spec-wave:in-use -R acme/hub --yes".to_string()));
    assert!(
        !after.iter().any(|c| c.starts_with("issue list")),
        "{after:?}"
    );
}

#[test]
fn files_update_replaces_only_what_is_spec_waves() {
    let f = fx();
    let (code, out) = run(&f, &["files", "--workflows", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    std::fs::write(f.repo.join(".github/workflows/qa.yml"), "name: edited\n").unwrap();
    std::fs::write(
        f.repo.join(".github/config/tech_context.yml"),
        "stack: ours\n",
    )
    .unwrap();
    let (code, out) = run(&f, &["files", "--workflows", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(
        out.contains("--update replaces the ones that differ"),
        "{out}"
    );
    let (code, out) = run(&f, &["files", "--workflows", "--update"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(
        out.contains("to write 1 file(s), replacing the ones that differ"),
        "{out}"
    );
    let (code, out) = run(&f, &["files", "--workflows", "--update", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("wrote     .github/workflows/qa.yml"), "{out}");
    assert_ne!(
        std::fs::read_to_string(f.repo.join(".github/workflows/qa.yml")).unwrap(),
        "name: edited\n"
    );
    assert_eq!(
        std::fs::read_to_string(f.repo.join(".github/config/tech_context.yml")).unwrap(),
        "stack: ours\n"
    );
    assert!(calls(&f).is_empty(), "{:?}", calls(&f));
}

#[test]
fn uninstall_removes_the_labels_the_files_and_the_file_only_on_yes() {
    let f = fx();
    let (code, out) = run(&f, &["files", "--workflows", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    std::fs::write(f.repo.join(".github/workflows/qa.yml"), "name: edited\n").unwrap();

    let (code, out) = run(&f, &["uninstall"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("takes it off EVERY issue"), "{out}");
    assert!(
        out.contains("remove    .github/workflows/qa.yml (edited since it was installed)"),
        "{out}"
    );
    assert!(
        out.contains("The GitHub Project (the board) is NOT deleted"),
        "{out}"
    );
    assert!(out.contains("Nothing was removed"), "{out}");
    assert!(f.repo.join(".spec-wave.json").is_file());
    assert!(writes(&f).is_empty());

    // keeping the labels and the file: only the files go
    let (code, out) = run(
        &f,
        &["uninstall", "--skip-labels", "--keep-config", "--yes"],
    );
    assert_eq!(code, Some(0), "{out}");
    assert!(!f.repo.join(".github/workflows/qa.yml").exists());
    assert!(
        f.repo.join(".github/config/tech_context.yml").is_file(),
        "the team's file stays"
    );
    assert!(f.repo.join(".spec-wave.json").is_file());
    assert!(writes(&f).is_empty());

    let (code, out) = run(&f, &["uninstall", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    let deleted = writes(&f);
    // the flow's labels the repository has: all but the one it lacks; never
    // the model's, a discontinued one or the team's
    assert_eq!(deleted.len(), init::all_labels().len() - 1, "{deleted:?}");
    assert!(
        deleted
            .iter()
            .all(|c| c.starts_with("label delete ") && c.ends_with("-R acme/hub --yes"))
    );
    assert!(
        !deleted
            .iter()
            .any(|c| c.contains("team:backend") || c.contains("spec-wave:model"))
    );
    assert!(!f.repo.join(".spec-wave.json").exists());
    assert!(!calls(&f).iter().any(|c| c.contains("deleteProjectV2")));
}

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Makes the fixture's folder a clone of a bare `origin` whose `main`
/// holds what is in it now.
fn with_origin(f: &Fx) -> PathBuf {
    let origin = f.root.join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "main", "."]);
    git(&f.repo, &["init", "-q", "-b", "main", "."]);
    for (k, v) in [("user.email", "t@example.com"), ("user.name", "T")] {
        git(&f.repo, &["config", k, v]);
    }
    git(
        &f.repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&f.repo, &["add", "-A"]);
    git(&f.repo, &["commit", "-q", "-m", "first"]);
    git(&f.repo, &["push", "-q", "origin", "HEAD:main"]);
    git(&f.repo, &["fetch", "-q", "origin"]);
    origin
}

#[test]
fn update_by_pull_request_sends_one_commit_and_leaves_the_checkout() {
    let f = fx();
    std::fs::create_dir_all(f.repo.join(".github/workflows")).unwrap();
    std::fs::write(f.repo.join(".github/workflows/qa.yml"), "name: old\n").unwrap();
    // the base versions Claude's copy of the skill and the shared file
    std::fs::create_dir_all(f.repo.join(".claude/skills/spec-wave")).unwrap();
    std::fs::write(f.repo.join(".claude/skills/spec-wave/SKILL.md"), "old\n").unwrap();
    std::fs::write(f.repo.join("AGENTS.md"), "# Projeto\n").unwrap();
    let origin = with_origin(&f);
    // Cursor is in use here and its rule is nobody's to version; the
    // shared file has an edit that was never committed
    std::fs::create_dir_all(f.repo.join(".cursor")).unwrap();
    std::fs::write(f.repo.join("AGENTS.md"), "# Projeto\n\nrascunho local\n").unwrap();

    let (code, out) = run(&f, &["update", "--branch", "a b"]);
    assert_ne!(code, Some(0), "{out}");
    assert!(out.contains("is not a branch name"), "{out}");
    let (code, out) = run(&f, &["update", "--branch", "main", "--yes"]);
    assert_ne!(code, Some(0), "{out}");
    assert!(out.contains("default branch"), "{out}");
    assert!(writes(&f).is_empty(), "a refusal writes nothing");

    let (code, out) = run(&f, &["update", "--pr"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(
        out.contains("Pull request (spec-wave/update-v1.7.6 → main):"),
        "{out}"
    );
    for line in [
        "send      .github/workflows/qa.yml (desatualizado)",
        "send      .github/workflows/generate-spec.yml (ausente)",
        "send      .claude/skills/spec-wave/SKILL.md (versionada na base e divergente do local — skill Claude Code)",
        "send      AGENTS.md (versionada na base e divergente do local — skill AGENTS.md (genérico))",
        "send      .spec-wave.json (versionado na base e divergente do local)",
    ] {
        assert!(out.contains(line), "{line}\n{out}");
    }
    // Cursor's rule is written here and is not one of the files sent
    assert!(
        out.contains(".cursor/rules/spec-wave.mdc (absent)\n"),
        "{out}"
    );
    assert!(!out.contains("send      .cursor"), "{out}");
    assert!(out.contains("Nothing was written"), "{out}");
    assert_eq!(git(&origin, &["branch", "--list"]).lines().count(), 1);
    assert_eq!(file(&f), OLD_FILE);
    assert!(writes(&f).is_empty());

    let (code, out) = run(&f, &["update", "--pr", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(
        out.contains("pull request opened: https://github.com/acme/hub/pull/12"),
        "{out}"
    );
    let branch = "spec-wave/update-v1.7.6";
    assert_eq!(
        git(
            &origin,
            &["rev-list", "--count", &format!("main..{branch}")]
        ),
        "1"
    );
    assert_eq!(git(&origin, &["rev-list", "--count", "main"]), "1");
    let show = |path: &str| git(&origin, &["show", &format!("{branch}:{path}")]);
    assert!(show(".github/workflows/qa.yml").starts_with("name: QA"));
    assert!(show(".claude/skills/spec-wave/SKILL.md").contains("**spec-wave skill v1.7.6**"));
    // the block went into what the base has, not into the local draft
    let shared = show("AGENTS.md");
    assert!(
        shared.starts_with("# Projeto\n\n<!-- spec-wave:start -->"),
        "{shared}"
    );
    assert!(!shared.contains("rascunho local"));
    let local = std::fs::read_to_string(f.repo.join("AGENTS.md")).unwrap();
    assert!(local.contains("rascunho local") && local.contains("<!-- spec-wave:start -->"));
    // Cursor's rule was written here and is not in the commit
    assert!(f.repo.join(".cursor/rules/spec-wave.mdc").is_file());
    assert!(
        !git(&origin, &["ls-tree", "-r", "--name-only", branch]).contains(".cursor"),
        "an unversioned copy stays local"
    );
    // the checkout's workflow is as it was; the file is the commit's
    assert_eq!(
        std::fs::read_to_string(f.repo.join(".github/workflows/qa.yml")).unwrap(),
        "name: old\n"
    );
    assert_eq!(format!("{}\n", show(".spec-wave.json")), file(&f));
    assert!(file(&f).contains("\"version\": \"1.7.6\""));
    assert!(
        out.contains("git switch main && git checkout -- .spec-wave.json")
            || out.contains("before `git pull`"),
        "{out}"
    );
    let message = git(&origin, &["log", "-1", "--format=%B", branch]);
    assert!(
        message.starts_with("chore(spec-wave): atualiza arquivos do repo para v1.7.6\n\n- "),
        "{message}"
    );
    assert!(message.contains("- .spec-wave.json (versionado na base e divergente do local)"));
    let create = calls(&f)
        .into_iter()
        .find(|c| c.starts_with("pr create"))
        .expect("a pull request was opened");
    assert!(
        create.contains("--base main --head spec-wave/update-v1.7.6"),
        "{create}"
    );
    assert!(!create.contains("--draft"));
    assert!(
        create.contains("## Labels — JÁ aplicadas em `main`, fora deste PR"),
        "{create}"
    );
    assert!(
        create.contains(
            "Incluída neste PR, nos arquivos listados acima: `Claude Code`, `AGENTS.md (genérico)`"
        ),
        "{create}"
    );
    assert!(
        create.contains("Atualizada só na máquina local: `Cursor`"),
        "{create}"
    );

    // again: the branch holds it, the pull request is open, nothing is forced
    let (code, out) = run(&f, &["update", "--pr", "--skip-labels", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    assert!(
        out.contains("already holds these changes: no new commit"),
        "{out}"
    );
    assert!(out.contains("pull request already open"), "{out}");
    assert_eq!(
        git(
            &origin,
            &["rev-list", "--count", &format!("main..{branch}")]
        ),
        "1"
    );
    assert_eq!(
        calls(&f)
            .iter()
            .filter(|c| c.starts_with("pr create"))
            .count(),
        1
    );
}

#[test]
fn update_refreshes_the_skill_copies_of_the_agents_in_use() {
    let f = fx();
    std::fs::create_dir_all(f.repo.join(".claude")).unwrap();
    std::fs::create_dir_all(f.repo.join(".agents")).unwrap();
    let args = ["update", "--skip-config", "--skip-files", "--skip-labels"];
    let (code, out) = run(&f, &args);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("spec-wave's skill, on this machine:"), "{out}");
    assert!(
        out.contains(".claude/skills/spec-wave/SKILL.md (absent)"),
        "{out}"
    );
    assert!(out.contains(".agents/skills (absent)"), "{out}");
    assert!(!f.repo.join(".claude/skills").exists());

    let (code, out) = run(&f, &[&args[..], &["--yes"]].concat());
    assert_eq!(code, Some(0), "{out}");
    let copy = std::fs::read_to_string(f.repo.join(".claude/skills/spec-wave/SKILL.md")).unwrap();
    assert!(copy.starts_with("---\nname: spec-wave\n"));
    assert!(copy.contains("Bash(npx @spec-wave/cli@1 *)") && !copy.contains("cli@latest"));
    assert!(f.repo.join(".agents/skills/spec/SKILL.md").is_file());
    assert!(
        f.repo
            .join(".agents/skills/plan/reference/tech-context.md")
            .is_file()
    );
    assert!(calls(&f).is_empty(), "the skill is a local matter");

    let (code, out) = run(&f, &args);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("Everything is up to date"), "{out}");
    // without it: --skip-skill leaves an old copy alone
    std::fs::write(f.repo.join(".claude/skills/spec-wave/SKILL.md"), "old\n").unwrap();
    let (_, out) = run(&f, &[&args[..], &["--skip-skill", "--yes"]].concat());
    assert!(out.contains("Everything is up to date"), "{out}");
}

#[test]
fn uninstall_by_pull_request_removes_the_files_on_the_base_not_in_the_checkout() {
    let f = fx();
    let (code, out) = run(&f, &["files", "--workflows", "--yes"]);
    assert_eq!(code, Some(0), "{out}");
    std::fs::create_dir_all(f.repo.join(".github/config")).unwrap();
    std::fs::write(
        f.repo.join(".github/config/tech_context.yml"),
        "stack: ours\n",
    )
    .unwrap();
    let origin = with_origin(&f);
    let args = ["uninstall", "--pr", "--skip-labels", "--keep-config"];

    let (code, out) = run(&f, &args);
    assert_eq!(code, Some(0), "{out}");
    assert!(
        out.contains("Pull request (spec-wave/uninstall → main):"),
        "{out}"
    );
    assert!(out.contains("remove    .github/workflows/qa.yml"), "{out}");
    assert!(!out.contains("Files, in the checkout"), "{out}");
    assert!(out.contains("Nothing was removed"), "{out}");
    assert_eq!(git(&origin, &["branch", "--list"]).lines().count(), 1);

    let (code, out) = run(&f, &[&args[..], &["--yes"]].concat());
    assert_eq!(code, Some(0), "{out}");
    assert!(
        out.contains("pull request opened: https://github.com/acme/hub/pull/12"),
        "{out}"
    );
    let tree = git(
        &origin,
        &["ls-tree", "-r", "--name-only", "spec-wave/uninstall"],
    );
    assert_eq!(
        tree.lines().collect::<Vec<_>>(),
        vec![".github/config/tech_context.yml", ".spec-wave.json"],
        "the team's file and the file itself stay"
    );
    assert_eq!(git(&origin, &["rev-list", "--count", "main"]), "1");
    // the checkout keeps its files until the merge is pulled
    assert!(f.repo.join(".github/workflows/qa.yml").is_file());
    assert!(f.repo.join(".spec-wave.json").is_file());
    let create = calls(&f)
        .into_iter()
        .find(|c| c.starts_with("pr create"))
        .unwrap();
    assert!(
        create.contains("chore(spec-wave): remove os arquivos do fluxo"),
        "{create}"
    );
    assert!(
        writes(&f).is_empty(),
        "no label and no variable was touched"
    );
}
