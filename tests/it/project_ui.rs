//! The Project screens over a stand-in `gh`: a repository with
//! `.spec-wave.json` is opened, read on a thread, cached in a temporary
//! store and drawn. The stand-in records every call, so the test can say
//! that opening and browsing a Project asked GitHub only to read.

#![cfg(unix)]

use agent_mux::app::project::{Outcome, Row, Screen};
use agent_mux::app::{App, Mode};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const CONFIG: &str = r#"{
  "version": "1.7.6", "owner": "acme", "repo": "hub",
  "project": { "title": "hub — Spec Wave", "url": "https://github.com/orgs/acme/projects/2", "id": "PVT_x",
    "fields": { "Etapa": { "id": "F_STAGE", "options": { "✅ Ready": "o_ready", "🚧 Desenvolvimento": "o_dev" } },
                "Status": { "id": "F_STATUS", "options": { "Todo": "s_todo" } } } },
  "repositories": [ { "slug": "api", "owner": "acme", "repo": "api" } ]
}
"#;

const OPEN_ISSUES: &str = r#"{"data":{"repository":{"defaultBranchRef":{"name":"main"},"issues":{
 "pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[
 {"number":1,"title":"[FEATURE] Cadastro de Pedidos","state":"OPEN","body":"","updatedAt":"2026-11-18T10:00:00Z","closedAt":null,
  "labels":{"nodes":[{"name":"[FEATURE]"},{"name":"P1"}]},"milestone":{"title":"v1"},"assignees":{"nodes":[]},"parent":null,
  "subIssues":{"nodes":[{"number":2},{"number":3}]},"blockedBy":{"nodes":[]},"closedByPullRequestsReferences":{"nodes":[]},
  "projectItems":{"nodes":[{"id":"I1","project":{"id":"PVT_x"},"fieldValues":{"nodes":[
     {"name":"📋 Spec","field":{"name":"Etapa"}},{"name":"Todo","field":{"name":"Status"}}]}}]}},
 {"number":2,"title":"[STORY] ver pedidos","state":"OPEN","body":"","updatedAt":"2026-11-18T10:00:00Z","closedAt":null,
  "labels":{"nodes":[{"name":"[STORY]"}]},"milestone":null,"assignees":{"nodes":[]},"parent":{"number":1},
  "subIssues":{"nodes":[]},"blockedBy":{"nodes":[]},"closedByPullRequestsReferences":{"nodes":[]},
  "projectItems":{"nodes":[{"id":"I2","project":{"id":"PVT_x"},"fieldValues":{"nodes":[
     {"name":"✅ Ready","field":{"name":"Etapa"}}]}}]}},
 {"number":3,"title":"[STORY] cancelar pedido","state":"OPEN","body":"Depende de: #2","updatedAt":"2026-11-18T10:00:00Z","closedAt":null,
  "labels":{"nodes":[{"name":"[STORY]"}]},"milestone":null,"assignees":{"nodes":[]},"parent":{"number":1},
  "subIssues":{"nodes":[]},"blockedBy":{"nodes":[]},"closedByPullRequestsReferences":{"nodes":[]},
  "projectItems":{"nodes":[{"id":"I3","project":{"id":"PVT_x"},"fieldValues":{"nodes":[
     {"name":"✅ Ready","field":{"name":"Etapa"}}]}}]}},
 {"number":4,"title":"[BUG] Erro no PIX","state":"OPEN","body":"","updatedAt":"2026-11-18T10:00:00Z","closedAt":null,
  "labels":{"nodes":[{"name":"[BUG]"},{"name":"P2"},{"name":"spec-wave:bug-approved"}]},"milestone":null,"assignees":{"nodes":[]},"parent":null,
  "subIssues":{"nodes":[]},"blockedBy":{"nodes":[]},"closedByPullRequestsReferences":{"nodes":[]},
  "projectItems":{"nodes":[{"id":"I4","project":{"id":"PVT_x"},"fieldValues":{"nodes":[
     {"name":"🐞 Triagem","field":{"name":"Etapa"}}]}}]}}
 ]}}}}"#;

const NO_ISSUES: &str = r#"{"data":{"repository":{"defaultBranchRef":{"name":"main"},"issues":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]}}}}"#;

const DOCS: &str = r#"{"data":{"repository":{"features":{"entries":[
 {"name":"cadastro-de-pedidos","object":{"entries":[{"name":"spec.md"}]}}]},
 "bugs":{"entries":[{"name":"erro-no-pix","object":{"entries":[{"name":"bug.md"}]}}]},"rfcs":null}}}"#;

/// Story #2 as GitHub answers after it was moved to development. Before
/// the move the stand-in answers the same with Ready in its place.
const STORY_TWO_IN_DEVELOPMENT: &str = r#"{"data":{"repository":{"i2":
 {"id":"N2","number":2,"title":"[STORY] ver pedidos","state":"OPEN","body":"",
  "labels":{"nodes":[{"name":"[STORY]"}]},"parent":{"number":1},
  "projectItems":{"nodes":[{"id":"I2","project":{"id":"PVT_x"},"fieldValues":{"nodes":[
     {"name":"🚧 Desenvolvimento","field":{"name":"Etapa"}},{"name":"Todo","field":{"name":"Status"}}]}}]}}}}}"#;

const THREAD: &str = r#"{"author":{"login":"ana"},"createdAt":"2026-11-01T10:00:00Z","body":"Como cliente quero cancelar","comments":[]}"#;

struct Fixture {
    app: App,
    _temp: tempfile::TempDir,
    ws: PathBuf,
    db: PathBuf,
    calls: PathBuf,
}

fn fixture() -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let db = root.join("traces.db");
    let _ =
        agent_mux::tracing::store::open_rw(&db, agent_mux::tracing::store::OpenOptions::default())
            .unwrap();
    let ws = root.join("hub");
    std::fs::create_dir_all(ws.join("docs/features/cadastro-de-pedidos")).unwrap();
    std::fs::write(ws.join(".spec-wave.json"), CONFIG).unwrap();
    std::fs::write(
        ws.join("docs/features/cadastro-de-pedidos/spec.md"),
        "# Visão Geral\n",
    )
    .unwrap();
    let story_in_ready = STORY_TWO_IN_DEVELOPMENT.replace("🚧 Desenvolvimento", "✅ Ready");
    for (name, text) in [
        ("open.json", OPEN_ISSUES),
        ("none.json", NO_ISSUES),
        ("docs.json", DOCS),
        ("thread.json", THREAD),
        ("one.json", story_in_ready.as_str()),
        ("after.json", STORY_TWO_IN_DEVELOPMENT),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    let calls = root.join("calls");
    let gh = root.join("gh");
    std::fs::write(
        &gh,
        format!(
            r#"#!/bin/sh
d="{dir}"
printf '%s\n' "$(printf '%s ' "$@" | tr '\n' ' ')" >> "$d/calls"
case "$*" in
  *"issue(number:"*) cat "$d/one.json" ;;
  *"updateProjectV2ItemFieldValue"*) cp "$d/after.json" "$d/one.json"; echo '{{"data":{{"updateProjectV2ItemFieldValue":{{"projectV2Item":{{"id":"x"}}}}}}}}' ;;
  *"states:[OPEN]"*) cat "$d/open.json" ;;
  *"states:[CLOSED]"*) cat "$d/none.json" ;;
  *"object(expression"*) cat "$d/docs.json" ;;
  "api repos/acme/hub/milestones"*) echo '[{{"number":1,"title":"v1","state":"open","due_on":null,"open_issues":3,"closed_issues":1}}]' ;;
  "api repos/acme/hub/git/matching-refs"*) echo '[]' ;;
  "api repos/acme/hub/actions/variables"*) echo 'gh: Not Found (HTTP 404)' >&2; exit 1 ;;
  "api repos/acme/hub/contents"*) echo 'gh: Not Found (HTTP 404)' >&2; exit 1 ;;
  "pr list"*) echo '[]' ;;
  "label list"*) echo '[]' ;;
  "auth status"*) echo 'Logged in' ;;
  "issue view"*) cat "$d/thread.json" ;;
  "issue edit"*) echo ok ;;
  "api -X PATCH repos/acme/hub/issues/"*) echo '{{}}' ;;
  *) echo "unexpected: $*" >&2; exit 2 ;;
esac
"#,
            dir = root.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(vec![], None, tx);
    app.clipboard_enabled = false;
    app.set_pane_size(30, 120);
    app.library_root = Some(root.join("library"));
    app.runtime_dir = Some(root.join("runtime"));
    app.trace_db_path = Some(db.clone());
    app.project_gh = Some(gh.to_string_lossy().into_owned());
    app.project_dir_override = Some(ws.clone());
    app.history_sessions.clear();
    Fixture {
        app,
        _temp: temp,
        ws,
        db,
        calls,
    }
}

fn render(app: &App) -> String {
    let (width, height) = (130, 32);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| agent_mux::ui::draw(f, app, Instant::now()))
        .unwrap();
    let buf = terminal.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..height {
        for x in 0..width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// Ticks until `done` says so, for at most ten seconds.
fn wait(app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    while !done(app) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
        app.project_tick();
    }
}

fn view(app: &App) -> &agent_mux::app::project::ProjectView {
    match &app.mode {
        Mode::Project(v) => v,
        other => panic!("not on the Project screen: {other:?}"),
    }
}

#[test]
fn a_spec_wave_repository_opens_reads_and_draws() {
    let mut f = fixture();
    f.app.open_project();
    assert!(view(&f.app).syncing(), "a first open reads GitHub");
    assert!(render(&f.app).contains("reading"));
    wait(&mut f.app, "the read", |a| view(a).snap.is_some());
    wait(&mut f.app, "the checks", |a| view(a).checks.is_some());

    let v = view(&f.app);
    assert_eq!(v.hub(), "acme/hub");
    let snap = v.snap.as_ref().unwrap();
    assert_eq!(snap.items.len(), 4);
    assert_eq!(snap.item(1).unwrap().stage.as_deref(), Some("📋 Spec"));
    assert_eq!(snap.item(3).unwrap().depends_on, vec![2]);
    // Home: the Feature has its spec and no plan, so a step can run
    let home = render(&f.app);
    assert!(home.contains("project · acme/hub"), "{home}");
    assert!(home.contains("a step can run (1)"), "{home}");

    // the Board, onto the Feature, and its card
    f.app.handle_project_key(&key(KeyCode::Char(']')));
    assert_eq!(view(&f.app).screen, Screen::Board);
    let at = view(&f.app)
        .rows
        .iter()
        .position(|r| matches!(r, Row::Item { number: 1, .. }))
        .unwrap();
    for _ in 0..at {
        f.app.handle_project_key(&key(KeyCode::Down));
    }
    let board = render(&f.app);
    assert!(board.contains("Feature #1  Cadastro de Pedidos"), "{board}");
    assert!(board.contains("next: generate-plan"), "{board}");

    // Specification: the Feature's spec is merged, so the plan is next
    f.app.handle_project_key(&key(KeyCode::Char(']')));
    f.app.handle_project_key(&key(KeyCode::Char(']')));
    assert_eq!(view(&f.app).screen, Screen::Spec);
    let spec = render(&f.app);
    assert!(spec.contains("spec merged: the plan is next (1)"), "{spec}");

    // Ready: the Stories in execution order
    f.app.handle_project_key(&key(KeyCode::Char(']')));
    f.app.handle_project_key(&key(KeyCode::Char(']')));
    f.app.handle_project_key(&key(KeyCode::Char(']')));
    assert_eq!(view(&f.app).screen, Screen::Ready);
    let ready = render(&f.app);
    assert!(
        ready.contains("1. #2") && ready.contains("2. #3"),
        "{ready}"
    );

    // the item screen of Story #3, and its thread
    f.app.handle_project_key(&key(KeyCode::Down));
    f.app.handle_project_key(&key(KeyCode::Down));
    f.app.handle_project_key(&key(KeyCode::Enter));
    assert_eq!(view(&f.app).item.as_ref().map(|i| i.number), Some(3));
    f.app.handle_project_key(&key(KeyCode::Char('5')));
    wait(&mut f.app, "the thread", |a| view(a).thread.is_some());
    assert!(render(&f.app).contains("Como cliente quero cancelar"));
    f.app.handle_project_key(&key(KeyCode::Esc));

    // Health: the checklist, with what could not be checked said so
    // (the last screen, after Observability)
    for _ in 0..7 {
        f.app.handle_project_key(&key(KeyCode::Char(']')));
    }
    assert_eq!(view(&f.app).screen, Screen::Health);
    let health = render(&f.app);
    assert!(
        health.contains("configuration") && health.contains("execution mode"),
        "{health}"
    );

    // nothing was written: the file is byte for byte what it was
    assert_eq!(
        std::fs::read_to_string(f.ws.join(".spec-wave.json")).unwrap(),
        CONFIG
    );
    // and gh was only asked to read
    let calls = std::fs::read_to_string(&f.calls).unwrap();
    for line in calls.lines() {
        let read = line.starts_with("api graphql")
            || line.starts_with("api repos/")
            || line.starts_with("pr list")
            || line.starts_with("label list")
            || line.starts_with("auth status")
            || line.starts_with("issue view");
        assert!(
            read,
            "gh was asked for something that is not a read: {line}"
        );
        assert!(!line.contains("-X") && !line.contains("--method"), "{line}");
    }

    // the cache has the snapshot: a second open draws at once, with no read
    let conn = agent_mux::tracing::store::open_aux(&f.db).unwrap();
    assert!(
        agent_mux::project::store::load(&conn, "acme/hub")
            .unwrap()
            .is_some()
    );
    f.app.handle_project_key(&key(KeyCode::Esc));
    assert!(matches!(f.app.mode, Mode::Main));
    f.app.open_project();
    assert!(view(&f.app).snap.is_some());
    assert!(!view(&f.app).syncing(), "a young cache is not read again");
}

#[test]
fn a_document_on_the_default_branch_opens_in_the_markdown_viewer() {
    let mut f = fixture();
    f.app.open_project();
    wait(&mut f.app, "the read", |a| view(a).snap.is_some());
    let Mode::Project(v) = &mut f.app.mode else {
        panic!()
    };
    v.item = Some(agent_mux::app::project::ItemScreen {
        number: 1,
        tab: 1,
        cursor: 3,
        scroll: 0,
        back: vec![],
    });
    // documents sort by name: decomposition, plan, qa-plan, spec
    assert!(
        matches!(v.handle_key(&key(KeyCode::Enter)), Outcome::OpenDoc(p) if p.ends_with("spec.md"))
    );
    f.app.handle_project_key(&key(KeyCode::Enter));
    assert!(matches!(f.app.mode, Mode::Markdown(_)));
}

#[test]
fn a_folder_that_is_not_a_spec_wave_repository_reads_nothing() {
    let mut f = fixture();
    let other = f.ws.parent().unwrap().join("plain");
    std::fs::create_dir_all(&other).unwrap();
    f.app.project_dir_override = Some(other);
    f.app.open_project();
    assert!(!view(&f.app).syncing());
    assert!(render(&f.app).contains("not a spec-wave"));
    f.app
        .handle_project_key(&KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    assert!(
        !f.calls.exists(),
        "gh must not be called with no configuration"
    );
}

#[test]
fn the_command_overlay_opens_the_project() {
    let mut f = fixture();
    assert!(
        agent_mux::keymap::ACTIONS
            .iter()
            .any(|a| a.label == "Open project")
    );
    f.app.open_project();
    assert!(matches!(f.app.mode, Mode::Project(_)));
}

#[test]
fn a_confirmed_move_writes_the_board_and_the_screen_follows() {
    let mut f = fixture();
    f.app.open_project();
    wait(&mut f.app, "the read", |a| view(a).snap.is_some());
    wait(&mut f.app, "the checks", |a| view(a).checks.is_some());
    let before = std::fs::read_to_string(&f.calls).unwrap().lines().count();

    // the Board, onto Story #2 (in Ready), and `m`
    f.app.handle_project_key(&key(KeyCode::Char(']')));
    let at = view(&f.app)
        .rows
        .iter()
        .position(|r| matches!(r, Row::Item { number: 2, .. }))
        .unwrap();
    for _ in 0..at {
        f.app.handle_project_key(&key(KeyCode::Down));
    }
    f.app.handle_project_key(&key(KeyCode::Char('m')));
    let picker = render(&f.app);
    assert!(picker.contains("Move #2 to"), "{picker}");
    f.app.handle_project_key(&key(KeyCode::Enter));
    let confirm = render(&f.app);
    assert!(confirm.contains("This writes to GitHub"), "{confirm}");
    assert!(confirm.contains("Move #2 to"), "{confirm}");
    // nothing was written before the yes
    assert_eq!(
        std::fs::read_to_string(&f.calls).unwrap().lines().count(),
        before
    );

    f.app.handle_project_key(&key(KeyCode::Char('y')));
    assert!(view(&f.app).busy.is_some());
    wait(&mut f.app, "the move", |a| view(a).busy.is_none());

    // the board was written: the stage, then the status, on the item of #2
    let calls = std::fs::read_to_string(&f.calls).unwrap();
    let writes: Vec<&str> = calls
        .lines()
        .skip(before)
        .filter(|l| !l.contains("issue(number:"))
        .collect();
    assert_eq!(writes.len(), 2, "{writes:?}");
    // the screen shows what GitHub answers now, with no full read
    let v = view(&f.app);
    assert_eq!(
        v.snap.as_ref().unwrap().item(2).unwrap().stage.as_deref(),
        Some("🚧 Desenvolvimento")
    );
    assert!(!v.syncing());
    // and so does the cache
    let conn = agent_mux::tracing::store::open_aux(&f.db).unwrap();
    let cached = agent_mux::project::store::load(&conn, "acme/hub")
        .unwrap()
        .unwrap();
    assert_eq!(
        cached.item(2).unwrap().stage.as_deref(),
        Some("🚧 Desenvolvimento")
    );
    // its documents-less siblings are untouched
    assert_eq!(cached.item(3).unwrap().stage.as_deref(), Some("✅ Ready"));
    assert_eq!(
        std::fs::read_to_string(f.ws.join(".spec-wave.json")).unwrap(),
        CONFIG
    );
}

#[test]
fn what_waits_on_the_operator_is_in_the_inbox_and_opens_its_item() {
    let mut f = fixture();
    // nothing was read yet: the inbox has nothing of a Project
    assert!(f.app.project_inbox_items().is_empty());
    f.app.open_project();
    wait(&mut f.app, "the read", |a| view(a).snap.is_some());
    // the Bugs screen lists the Bug that waits for its triage
    for _ in 0..9 {
        f.app.handle_project_key(&key(KeyCode::Char(']')));
    }
    assert_eq!(view(&f.app).screen, Screen::Bugs);
    let bugs = render(&f.app);
    assert!(bugs.contains("to triage (1)"), "{bugs}");
    assert!(bugs.contains("Erro no PIX"), "{bugs}");
    f.app.handle_project_key(&key(KeyCode::Esc));

    // from the cache, with the screen closed
    let rows = f.app.project_inbox_items();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let agent_mux::app::inbox::InboxItem::Project(need) = &rows[0] else {
        panic!("{rows:?}")
    };
    assert_eq!((need.number, need.word()), (4, "bug to triage"));
    assert_eq!(need.hub, "acme/hub");
    assert_eq!(rows[0].group(), "Projects");
    let need = need.clone();
    f.app.open_project_on(&need);
    assert_eq!(view(&f.app).item.as_ref().map(|i| i.number), Some(4));
    let card = render(&f.app);
    assert!(card.contains("next: triage"), "{card}");
}

#[test]
fn the_next_step_is_confirmed_then_started_as_its_own_process() {
    use std::os::unix::fs::PermissionsExt;
    let mut f = fixture();
    // a stand-in for the binary: it records how it was started
    let root = f.ws.parent().unwrap().to_path_buf();
    let exe = root.join("fake-agent-mux");
    let started = root.join("started");
    std::fs::write(
        &exe,
        format!("#!/bin/sh\necho \"$*\" >> \"{}\"\n", started.display()),
    )
    .unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    f.app.project_exe = Some(exe);
    f.app.open_project();
    wait(&mut f.app, "the read", |a| view(a).snap.is_some());

    // Specification, onto the Feature whose spec is merged
    for _ in 0..3 {
        f.app.handle_project_key(&key(KeyCode::Char(']')));
    }
    assert_eq!(view(&f.app).screen, Screen::Spec);
    let at = view(&f.app)
        .rows
        .iter()
        .position(|r| matches!(r, Row::Item { number: 1, .. }))
        .unwrap();
    for _ in 0..at {
        f.app.handle_project_key(&key(KeyCode::Down));
    }
    f.app.handle_project_key(&key(KeyCode::Char('r')));
    let confirm = render(&f.app);
    assert!(confirm.contains("Run the next step of #1"), "{confirm}");
    assert!(confirm.contains("generate-plan"), "{confirm}");
    assert!(!started.exists(), "nothing starts before the yes");
    f.app.handle_project_key(&key(KeyCode::Char('y')));
    let start = Instant::now();
    while !started.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the step was not started"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(100));
    let said = std::fs::read_to_string(&started).unwrap();
    assert_eq!(
        said.trim(),
        format!("project run 1 --dir {}", f.ws.display())
    );

    // a Ready Story's step is its build: `r` asks first, and `n` starts nothing
    for _ in 0..3 {
        f.app.handle_project_key(&key(KeyCode::Char(']')));
    }
    assert_eq!(view(&f.app).screen, Screen::Ready);
    f.app.handle_project_key(&key(KeyCode::Down));
    f.app.handle_project_key(&key(KeyCode::Char('r')));
    let asked = render(&f.app);
    assert!(asked.contains("Build Story #2"), "{asked}");
    assert!(asked.contains("draft pull request"), "{asked}");
    f.app.handle_project_key(&key(KeyCode::Char('n')));
    assert!(view(&f.app).modal.is_none());
    // the next Story depends on that one, which is not merged: no build is offered
    f.app.handle_project_key(&key(KeyCode::Down));
    f.app.handle_project_key(&key(KeyCode::Char('r')));
    assert!(view(&f.app).modal.is_none());
    let said = std::fs::read_to_string(&started).unwrap();
    assert_eq!(said.lines().count(), 1, "a build was started: {said}");
}

#[test]
fn the_trace_tab_reads_the_items_sessions_from_the_store() {
    use agent_mux::project::ProjectLaunch;
    use agent_mux::tracing::store::model::{LaunchRow, StoreOp};
    let mut f = fixture();
    // two sessions of one build of Story #2, and a session of no step
    let mut store = agent_mux::tracing::store::open_rw(
        &f.db,
        agent_mux::tracing::store::OpenOptions::default(),
    )
    .unwrap();
    let step = ProjectLaunch {
        hub: "acme/hub".into(),
        item: 2,
        item_type: Some("Story".into()),
        step: "build".into(),
        attempt: 1,
        executor: "operator".into(),
        ..Default::default()
    };
    let row = |id: &str, at: i64, tag: Option<ProjectLaunch>| LaunchRow {
        id: id.into(),
        // the run the store opens with by default
        run_id: "default-run".into(),
        agent_mux_session: 1,
        profile: "Claude Code".into(),
        provider: "claude".into(),
        cwd: "/proj".into(),
        project_slug: "-proj".into(),
        content_mode: "full".into(),
        correlation_plan: "deterministic".into(),
        correlation: None,
        session_key: None,
        injected_session_id: true,
        attached: false,
        started_ns: at,
        ended_ns: Some(at + 5_000_000_000),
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
        metadata: Some(match tag {
            Some(t) => serde_json::json!({ "project": t.metadata() }),
            None => serde_json::json!({}),
        }),
    };
    let t0 = 1_700_000_000_000_000_000i64;
    let ops = [
        StoreOp::Launch(row(
            "L-work",
            t0,
            Some(step.for_session("wf-gone", "build")),
        )),
        StoreOp::Launch(row(
            "L-review",
            t0 + 10_000_000_000,
            Some(step.for_session("wf-gone", "build/review")),
        )),
        StoreOp::Launch(row("L-plain", t0 + 20_000_000_000, None)),
    ];
    assert_eq!(store.apply(&ops).unwrap(), 0);
    drop(store);

    f.app.open_project();
    wait(&mut f.app, "the read", |a| view(a).snap.is_some());
    let Mode::Project(v) = &mut f.app.mode else {
        panic!()
    };
    v.item = Some(agent_mux::app::project::ItemScreen {
        number: 2,
        tab: 0,
        cursor: 0,
        scroll: 0,
        back: vec![],
    });
    f.app.handle_project_key(&key(KeyCode::Char('6')));
    let trace = view(&f.app).trace.as_ref().expect("the trace was read");
    assert_eq!(trace.number, 2);
    assert_eq!(trace.runs.len(), 1);
    assert_eq!(trace.report.as_ref().unwrap().launches.len(), 2);
    let text = render(&f.app);
    assert!(text.contains("2 session(s) in 1 run(s)"), "{text}");
    assert!(text.contains("#2 build"), "{text}");
    assert!(text.contains("run wf-gone"), "{text}");
    assert!(text.contains("review · claude"), "{text}");

    // the run's own rows are gone from this store: the screen stays, and says why
    f.app.handle_project_key(&key(KeyCode::Enter));
    assert!(matches!(f.app.mode, Mode::Project(_)), "{:?}", f.app.mode);
    assert_eq!(view(&f.app).item.as_ref().unwrap().tab, 5);

    // reading the trace asked GitHub for nothing new
    let calls = std::fs::read_to_string(&f.calls).unwrap();
    assert!(!calls.contains("issue view"), "{calls}");
}

#[test]
fn a_milestones_trail_preflight_and_audit_are_read_into_its_tabs() {
    let mut f = fixture();
    f.app.open_project();
    wait(&mut f.app, "the read", |a| view(a).snap.is_some());
    wait(&mut f.app, "the checks", |a| view(a).checks.is_some());
    while view(&f.app).screen != Screen::Milestones {
        f.app.handle_project_key(&key(KeyCode::Char(']')));
    }
    assert!(matches!(
        view(&f.app).selected_row(),
        Some(Row::Milestone(Some(0)))
    ));
    let read = |a: &App, tab: usize| view(a).milestone_read(1, tab).is_some();

    // the first two tabs are the snapshot's: nothing is read for them
    f.app.project_tick();
    assert!(view(&f.app).milestone_pending.is_empty());

    // QA trail: where each Feature stands, and that no cycle ran
    f.app.handle_project_key(&key(KeyCode::Char('3')));
    wait(&mut f.app, "the trail", |a| read(a, 2));
    let trail = render(&f.app);
    assert!(trail.contains("QA trail of \"v1\""), "{trail}");
    assert!(trail.contains("before QA"), "{trail}");
    assert!(trail.contains("No cycle has run."), "{trail}");
    // with no Feature in QA, `Q` starts nothing and says why
    f.app.handle_project_key(&key(KeyCode::Char('Q')));
    assert!(view(&f.app).modal.is_none());

    // Preflight: the environment and the inventory
    f.app.handle_project_key(&key(KeyCode::Char('4')));
    assert!(render(&f.app).contains("Reading the environment"));
    wait(&mut f.app, "the preflight", |a| read(a, 3));
    let preflight = render(&f.app);
    assert!(preflight.contains("Preflight of acme/hub"), "{preflight}");
    assert!(
        preflight.contains("1 Feature(s), 0 to generate"),
        "{preflight}"
    );
    assert!(preflight.contains("#1"), "{preflight}");

    // Audit: the one open Feature, whose spec this folder cannot give
    f.app.handle_project_key(&key(KeyCode::Char('5')));
    wait(&mut f.app, "the audit", |a| read(a, 4));
    let audit = render(&f.app);
    assert!(audit.contains("1 Feature(s) audited"), "{audit}");
    // one Feature is no set: `C` starts nothing
    f.app.handle_project_key(&key(KeyCode::Char('C')));
    assert!(view(&f.app).modal.is_none());

    // `r` reads the tab again, once
    f.app.handle_project_key(&key(KeyCode::Char('r')));
    assert!(!read(&f.app, 4));
    wait(&mut f.app, "the second audit", |a| read(a, 4));
    assert_eq!(view(&f.app).milestone_reads.len(), 3);

    // gh was only asked to read
    let calls = std::fs::read_to_string(&f.calls).unwrap();
    for line in calls.lines() {
        let read = line.starts_with("api graphql")
            || line.starts_with("api repos/")
            || line.starts_with("pr list")
            || line.starts_with("label list")
            || line.starts_with("auth status");
        assert!(
            read,
            "gh was asked for something that is not a read: {line}"
        );
        assert!(!line.contains("-X") && !line.contains("--method"), "{line}");
    }
    assert_eq!(
        std::fs::read_to_string(f.ws.join(".spec-wave.json")).unwrap(),
        CONFIG
    );
}

/// The Board with the cursor on an item, after the first read.
fn on_board_item(f: &mut Fixture, number: u64) {
    f.app.open_project();
    wait(&mut f.app, "the read", |a| view(a).snap.is_some());
    wait(&mut f.app, "the checks", |a| view(a).checks.is_some());
    f.app.handle_key(&key(KeyCode::Char(']')), Instant::now());
    let at = view(&f.app)
        .rows
        .iter()
        .position(|r| matches!(r, Row::Item { number: n, .. } if *n == number))
        .unwrap();
    for _ in 0..at {
        f.app.handle_key(&key(KeyCode::Down), Instant::now());
    }
}

/// The calls after the first `skip` that are not reads of issues.
fn writes_after(f: &Fixture, skip: usize) -> Vec<String> {
    std::fs::read_to_string(&f.calls)
        .unwrap()
        .lines()
        .skip(skip)
        .filter(|l| !l.contains("issue(number:") && !l.starts_with("issue view"))
        .map(|l| l.trim().to_string())
        .collect()
}

#[test]
fn an_edit_is_confirmed_then_written_through_the_apps_own_keys() {
    use agent_mux::app::project::Modal;
    let mut f = fixture();
    on_board_item(&mut f, 2);
    let before = std::fs::read_to_string(&f.calls).unwrap().lines().count();
    let now = Instant::now();

    // the verbs of the Project screens reach it through the app's key
    // path, where the shared registry sees them first
    f.app.handle_key(&key(KeyCode::Char('e')), now);
    assert!(
        matches!(view(&f.app).modal, Some(Modal::Edit(_))),
        "{:?}",
        f.app.notice
    );
    let form = render(&f.app);
    assert!(form.contains("Edit #2"), "{form}");
    assert!(form.contains("ver pedidos"), "{form}");
    // letters are the title's while the form is open, verbs included
    for c in " de hoje".chars() {
        f.app.handle_key(&key(KeyCode::Char(c)), now);
    }
    // title, type, priority, area, milestone
    f.app.handle_key(&key(KeyCode::Tab), now);
    f.app.handle_key(&key(KeyCode::Tab), now);
    f.app.handle_key(&key(KeyCode::Right), now);
    f.app.handle_key(&key(KeyCode::Tab), now);
    f.app.handle_key(&key(KeyCode::Tab), now);
    f.app.handle_key(&key(KeyCode::Right), now);
    f.app.handle_key(&key(KeyCode::Enter), now);
    let confirm = render(&f.app);
    assert!(confirm.contains("This writes to GitHub"), "{confirm}");
    assert!(confirm.contains("Change #2:"), "{confirm}");
    assert!(confirm.contains("priority: none → P0"), "{confirm}");
    assert!(confirm.contains("milestone: none → v1"), "{confirm}");
    assert!(
        writes_after(&f, before).is_empty(),
        "nothing before the yes"
    );

    f.app.handle_key(&key(KeyCode::Char('y')), now);
    assert!(view(&f.app).busy.is_some());
    wait(&mut f.app, "the edit", |a| view(a).busy.is_none());
    // the title with its tag and the milestone in one call, then the
    // label; this board has no Priority field, which is said and not written
    assert_eq!(
        writes_after(&f, before),
        vec![
            "api repos/acme/hub/milestones?state=all&per_page=100",
            "api -X PATCH repos/acme/hub/issues/2 -f title=[STORY] ver pedidos de hoje -F milestone=1",
            "issue edit 2 -R acme/hub --add-label P0",
        ]
    );
    let said = f
        .app
        .notice
        .as_ref()
        .map(|n| n.text.clone())
        .unwrap_or_default();
    assert!(said.contains("#2: priority → P0"), "{said}");
    assert!(said.contains("the board has no `Priority` field"), "{said}");

    // the run key reaches the screen too: it answers, and is not refused
    // by the registry
    f.app.handle_key(&key(KeyCode::Char('r')), now);
    let refused = f
        .app
        .notice
        .as_ref()
        .is_some_and(|n| n.text.contains("Unavailable for this screen"));
    assert!(!refused, "{:?}", f.app.notice);
}

#[test]
fn a_description_is_edited_in_the_editor_and_written_only_after_the_yes() {
    use agent_mux::app::project::{BODY_EDITOR, Modal};
    let mut f = fixture();
    on_board_item(&mut f, 2);
    let before = std::fs::read_to_string(&f.calls).unwrap().lines().count();
    let now = Instant::now();
    let ctrl_o = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL);
    let open = |f: &mut Fixture| {
        f.app.handle_key(&key(KeyCode::Char('e')), now);
        f.app.handle_key(&ctrl_o, now);
        assert!(view(&f.app).modal.is_none());
        wait(&mut f.app, "the description", |a| {
            a.editor_request.is_some()
        });
        let request = f.app.take_editor_request().unwrap();
        assert_eq!(request.asset_id, BODY_EDITOR);
        // the file holds what GitHub has now
        assert_eq!(
            std::fs::read_to_string(&request.path).unwrap(),
            "Como cliente quero cancelar"
        );
        request
    };

    // closed with no change: nothing is asked and nothing is written
    let request = open(&mut f);
    let path = request.path.clone();
    f.app.editor_finished(request, Ok(()));
    assert!(view(&f.app).modal.is_none());
    let said = f
        .app
        .notice
        .as_ref()
        .map(|n| n.text.clone())
        .unwrap_or_default();
    assert!(said.contains("was not changed"), "{said}");
    assert!(!path.exists(), "the file is removed");

    // changed: a confirmation, and the write only after the yes
    let request = open(&mut f);
    std::fs::write(&request.path, "Como cliente quero cancelar o pedido\n").unwrap();
    f.app.editor_finished(request, Ok(()));
    let Some(Modal::Confirm { lines, .. }) = &view(&f.app).modal else {
        panic!("no confirmation: {:?}", view(&f.app).modal)
    };
    assert!(
        lines[0].contains("Replace the description of #2 (27 → 36 characters)"),
        "{lines:?}"
    );
    assert!(
        writes_after(&f, before).is_empty(),
        "nothing before the yes"
    );
    f.app.handle_key(&key(KeyCode::Char('y')), now);
    wait(&mut f.app, "the write", |a| view(a).busy.is_none());
    let writes = writes_after(&f, before);
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert!(
        writes[0].starts_with("issue edit 2 -R acme/hub --body-file "),
        "{writes:?}"
    );
    let said = f
        .app
        .notice
        .as_ref()
        .map(|n| n.text.clone())
        .unwrap_or_default();
    assert!(said.contains("the description was replaced"), "{said}");
}

/// The line of the drawn screen whose left side says `needle`.
fn line_of(app: &App, needle: &str) -> u16 {
    let text = render(app);
    text.lines()
        .position(|l| l.chars().take(45).collect::<String>().contains(needle))
        .unwrap_or_else(|| panic!("{needle:?} is not on the left:\n{text}")) as u16
}

#[test]
fn the_mouse_browses_the_screens_and_asks_github_for_nothing() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let mut f = fixture();
    f.app.open_project();
    wait(&mut f.app, "the read", |a| view(a).snap.is_some());
    wait(&mut f.app, "the checks", |a| view(a).checks.is_some());
    let before = std::fs::read_to_string(&f.calls).unwrap().lines().count();
    let now = Instant::now();
    let mouse = |app: &mut App, kind, row| {
        app.handle_mouse(
            MouseEvent {
                kind,
                column: 4,
                row,
                modifiers: KeyModifiers::NONE,
            },
            now,
        )
    };
    let left = MouseEventKind::Down(MouseButton::Left);

    // a screen, through the app's own mouse path
    let row = line_of(&f.app, "Board");
    mouse(&mut f.app, left, row);
    assert_eq!(view(&f.app).screen, Screen::Board);
    // a row: chosen, then opened by a second click
    let row = line_of(&f.app, "#2 ");
    mouse(&mut f.app, left, row);
    assert!(
        matches!(
            view(&f.app).selected_row(),
            Some(Row::Item { number: 2, .. })
        ),
        "{:?}",
        view(&f.app).selected_row()
    );
    assert!(view(&f.app).item.is_none());
    mouse(&mut f.app, left, row);
    assert_eq!(view(&f.app).item.as_ref().map(|i| i.number), Some(2));
    assert!(render(&f.app).contains("ver pedidos"));
    // the wheel over the rows moves nothing under an open item
    mouse(&mut f.app, MouseEventKind::ScrollDown, row);
    assert!(matches!(
        view(&f.app).selected_row(),
        Some(Row::Item { number: 2, .. })
    ));
    // another row closes the item
    let row = line_of(&f.app, "#1 ");
    mouse(&mut f.app, left, row);
    assert!(view(&f.app).item.is_none());

    // a key of the footer is pressed through the app's key path, where
    // the registry sees it first; then a key of the dialog it opened
    let spot = |app: &App, needle: &str| {
        let text = render(app);
        text.lines()
            .enumerate()
            .find_map(|(y, l)| {
                let at = l.find(needle)?;
                Some((l[..at].chars().count() as u16, y as u16))
            })
            .unwrap_or_else(|| panic!("{needle:?} is not drawn:\n{text}"))
    };
    let press = |app: &mut App, at: (u16, u16)| {
        app.handle_mouse(
            MouseEvent {
                kind: left,
                column: at.0,
                row: at.1,
                modifiers: KeyModifiers::NONE,
            },
            now,
        )
    };
    let at = spot(&f.app, "n new");
    press(&mut f.app, at);
    assert!(
        matches!(
            view(&f.app).modal,
            Some(agent_mux::app::project::Modal::New(_))
        ),
        "{:?}",
        f.app.notice
    );
    let at = spot(&f.app, "Esc cancel");
    press(&mut f.app, at);
    assert!(view(&f.app).modal.is_none());

    let after = std::fs::read_to_string(&f.calls).unwrap().lines().count();
    assert_eq!(after, before, "browsing with the mouse called gh");
}
