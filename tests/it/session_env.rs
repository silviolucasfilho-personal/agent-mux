//! Variables the operator adds to sessions (`session_env`): saved ones
//! reach every launch, a profile's win over `[env]`, the dialog's win
//! over both, travel with the session's saved entry, and are written to
//! `profiles.toml` only when Remember says so.

use std::time::{Duration, Instant};

use agent_mux::app::{App, Mode, RememberEnv};
use agent_mux::config::Profile;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn profile() -> Profile {
    Profile {
        name: "probe".into(),
        command: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            "echo \"OUT:$SAVED_ALL:$SAVED_OWN:$TYPED:$NEWVAR:END\"; sleep 30".into(),
        ],
        default_dir: None,
        tracing: None,
        model: None,
        bypass_approvals: None,
    }
}

/// Opens the New session dialog, lets `edit` fill it, and launches.
fn launch(app: &mut App, edit: impl FnOnce(&mut agent_mux::app::DialogState)) {
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.open_new_session_dialog(Some(0));
    let Mode::NewSession(dialog) = &mut app.mode else {
        panic!("dialog did not open");
    };
    edit(dialog);
    app.handle_key(&key(KeyCode::Enter), Instant::now());
    assert!(
        !matches!(app.mode, Mode::NewSession(_)),
        "launch failed: {:?} {:?}",
        app.notice,
        match &app.mode {
            Mode::NewSession(d) => d.error.clone(),
            _ => None,
        }
    );
}

/// What session `id` printed, once it printed its line.
async fn output_of(
    rx: &mut tokio::sync::mpsc::Receiver<agent_mux::events::AppEvent>,
    id: usize,
) -> String {
    let mut out = String::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !out.contains(":END") {
        if let Ok(Some(agent_mux::events::AppEvent::PtyOutput { id: from, bytes })) =
            tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            && from == id
        {
            out.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    out
}

#[cfg(unix)]
#[tokio::test]
async fn saved_profile_and_typed_variables_reach_the_session_and_remember_saves_them() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("profiles.toml");
    std::fs::write(
        &file,
        "# mine\n[env]\nSAVED_ALL = \"a\"\nSAVED_OWN = \"from-all\"\n\n[profile_env.probe]\nSAVED_OWN = \"b\"\n",
    )
    .unwrap();
    let sessions = temp.path().join("sessions.json");
    let (tx, mut rx) = tokio::sync::mpsc::channel(1024);
    let mut app = App::new(vec![profile()], None, tx);
    app.clipboard_enabled = false;
    app.session_env_file = Some(file.clone());
    app.set_sessions_file(&sessions);

    // typed for this session only
    launch(&mut app, |d| d.env = "TYPED='c d'".into());
    let first = app.sessions[0].id;
    let out = output_of(&mut rx, first).await;
    assert!(out.contains("OUT:a:b:c d::END"), "{out}");
    assert_eq!(
        app.sessions[0].launch_env.get("TYPED").map(String::as_str),
        Some("c d")
    );
    // the file is not touched, and the session's saved entry keeps them
    assert!(!std::fs::read_to_string(&file).unwrap().contains("TYPED"));
    let saved = agent_mux::persistence::load_saved_sessions(&sessions);
    assert_eq!(saved[0].env.get("TYPED").map(String::as_str), Some("c d"));

    // remembered for every session: written to the file, read from there
    launch(&mut app, |d| {
        d.env = "NEWVAR=x".into();
        d.remember_env = RememberEnv::All;
    });
    let second = app.sessions[1].id;
    let out = output_of(&mut rx, second).await;
    assert!(out.contains("OUT:a:b::x:END"), "{out}");
    assert!(app.sessions[1].launch_env.is_empty());
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("# mine\n[env]\n"), "{text}");
    assert!(text.contains("NEWVAR = \"x\""), "{text}");

    // and the next session gets it without being asked
    launch(&mut app, |_| {});
    let third = app.sessions[2].id;
    let out = output_of(&mut rx, third).await;
    assert!(out.contains("OUT:a:b::x:END"), "{out}");

    // a name agent-mux keeps for itself stops the launch with a reason
    app.open_new_session_dialog(Some(0));
    if let Mode::NewSession(d) = &mut app.mode {
        d.env = "AGENT_MUX_WORKSPACE=/tmp".into();
    }
    app.handle_key(
        &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        Instant::now(),
    );
    let Mode::NewSession(d) = &app.mode else {
        panic!("the dialog closed");
    };
    assert!(
        d.error.as_deref().unwrap_or("").contains("agent-mux's own"),
        "{:?}",
        d.error
    );
    assert_eq!(app.sessions.len(), 3);
    for s in app.sessions.iter_mut() {
        s.kill();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_restored_session_gets_its_typed_variables_again() {
    let temp = tempfile::tempdir().unwrap();
    let sessions = temp.path().join("sessions.json");
    let entry = agent_mux::persistence::SavedSession {
        env: [("TYPED".to_string(), "kept".to_string())].into(),
        profile: profile(),
        dir: temp.path().to_path_buf(),
        skill_id: None,
        agent: None,
        conversation: None,
        continued_from: None,
        swarm: None,
        launch: None,
    };
    agent_mux::persistence::save_sessions(&sessions, &[entry]).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1024);
    let mut app = App::new(vec![profile()], None, tx);
    app.clipboard_enabled = false;
    app.set_sessions_file(&sessions);
    app.restore_saved_sessions();
    assert_eq!(app.sessions.len(), 1);
    let out = output_of(&mut rx, app.sessions[0].id).await;
    assert!(out.contains("OUT:::kept::END"), "{out}");
    assert_eq!(
        app.sessions[0].launch_env.get("TYPED").map(String::as_str),
        Some("kept")
    );
    app.sessions[0].kill();
}
