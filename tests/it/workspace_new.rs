//! A new folder and its GitHub repository at once (`workspace::new_repo`):
//! `agent-mux workspace new` run as a process, and the form on the
//! Workspaces Explorer driven by keys, both over a stand-in `gh`. No test
//! reaches GitHub.
#![cfg(unix)]

use agent_mux::app::{App, Mode};
use agent_mux::factory::deliver::Tools;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@example.com"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@example.com"),
];

/// A `gh` that records its calls: the login is `octo`, no repository
/// exists, and `repo create` prints the repository's page.
fn fake_gh(dir: &Path) -> PathBuf {
    let script = dir.join("gh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$@\" >> {log}\n\
             case \"$1 $2\" in\n\
             'api user') echo octo ;;\n\
             'repo view') echo 'not found' >&2; exit 1 ;;\n\
             'repo create') echo \"https://github.com/$3\" ;;\n\
             esac\n",
            log = dir.join("gh.log").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

fn calls(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("gh.log"))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn cli(dir: &Path, gh: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_agent-mux"))
        .args(["workspace", "new"])
        .args(args)
        .current_dir(dir)
        .env("AGENT_MUX_GH", gh)
        .env("HOME", dir)
        .envs(IDENTITY)
        .output()
        .unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[test]
fn the_command_shows_a_plan_and_creates_only_on_yes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let gh = fake_gh(&root);

    let (ok, out) = cli(&root, &gh, &["app", "--description", "A thing"]);
    assert!(ok, "{out}");
    assert!(out.contains("octo/app (private)"), "{out}");
    assert!(out.contains("nothing was created"), "{out}");
    assert!(!root.join("app").exists(), "a plan creates no folder");
    assert!(
        !calls(&root).iter().any(|c| c.starts_with("repo create")),
        "a plan creates no repository"
    );

    let (ok, out) = cli(
        &root,
        &gh,
        &[
            "my-org/app",
            "--public",
            "--description",
            "A thing",
            "--yes",
        ],
    );
    assert!(ok, "{out}");
    assert!(out.contains("https://github.com/my-org/app"), "{out}");
    let app = root.join("app");
    assert_eq!(
        std::fs::read_to_string(app.join("README.md")).unwrap(),
        "# app\n\nA thing\n"
    );
    assert!(app.join(".git").is_dir());
    assert_eq!(
        calls(&root).last().unwrap(),
        &format!(
            "repo create my-org/app --public --description A thing --source {} --remote origin --push",
            app.display()
        )
    );

    // a second run finds the folder taken and changes nothing
    let before = calls(&root).len();
    let (ok, out) = cli(&root, &gh, &["app", "--yes"]);
    assert!(!ok, "{out}");
    assert!(out.contains("not empty"), "{out}");
    assert_eq!(calls(&root).len(), before, "refused before any call");
}

/// Ticks the app until `done` says so.
fn until(app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(app) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
        app.on_tick(Instant::now());
    }
}

#[tokio::test]
async fn the_form_plans_then_creates_on_yes_and_offers_a_session_there() {
    for (k, v) in IDENTITY {
        // the creation's `git commit` runs in this process's environment
        unsafe { std::env::set_var(k, v) };
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let gh = fake_gh(&root);
    let ws = root.join("ws");
    std::fs::create_dir(&ws).unwrap();

    let (tx, _rx) = tokio::sync::mpsc::channel(1024);
    let mut app = App::new(Vec::new(), None, tx);
    app.clipboard_enabled = false;
    let now = Instant::now();
    app.execute_command(agent_mux::keymap::ActionId::NewRepo, now);
    let Mode::Workspaces(view) = &mut app.mode else {
        panic!("the Workspaces Explorer did not open");
    };
    view.tools = Tools {
        gh: gh.display().to_string(),
    };
    let form = view.new_repo.as_mut().expect("the form is open");
    form.parent = ws.display().to_string();

    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    // letters are the name, not the screen's verbs
    for c in "notes".chars() {
        app.handle_key(&key(KeyCode::Char(c)), now);
    }
    // Tab, Tab: Owner, then Visibility; Space makes it public
    app.handle_key(&key(KeyCode::Tab), now);
    app.handle_key(&key(KeyCode::Tab), now);
    app.handle_key(&key(KeyCode::Char(' ')), now);
    app.handle_key(&key(KeyCode::Enter), now);

    let stage = |app: &App| match &app.mode {
        Mode::Workspaces(v) => v.new_repo.as_ref().map(|f| f.stage.clone()),
        _ => None,
    };
    use agent_mux::app::workspaces_view::RepoStage;
    until(&mut app, "the plan", |a| {
        matches!(stage(a), Some(RepoStage::Confirm(_)))
    });
    assert!(!ws.join("notes").exists(), "nothing is made before the yes");
    assert_eq!(
        calls(&root),
        ["api user --jq .login", "repo view octo/notes --json name"]
    );

    app.handle_key(&key(KeyCode::Char('y')), now);
    until(&mut app, "the New session dialog", |a| {
        matches!(a.mode, Mode::NewSession(_))
    });
    let dir = ws.join("notes");
    assert!(dir.join(".git").is_dir());
    assert!(dir.join("README.md").is_file());
    assert_eq!(
        calls(&root).last().unwrap(),
        &format!(
            "repo create octo/notes --public --source {} --remote origin --push",
            dir.display()
        )
    );
    let Mode::NewSession(dialog) = &app.mode else {
        unreachable!()
    };
    assert_eq!(dialog.dir, dir.display().to_string());
}
