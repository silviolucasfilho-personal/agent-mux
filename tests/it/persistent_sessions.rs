use agent_mux::app::{App, Mode, SidebarSection};
use agent_mux::config::Profile;
use agent_mux::history::SessionSummary;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::path::PathBuf;
use std::time::Instant;
use tokio::sync::mpsc;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn make_echo_profile(name: &str) -> Profile {
    Profile {
        name: name.into(),
        command: "sh".into(),
        args: vec!["-c".into(), "sleep 30".into()],
        default_dir: None,
        tracing: None,
        model: None,
        bypass_approvals: None,
    }
}

#[tokio::test]
async fn test_persistence_roundtrip_across_restarts() {
    let temp_dir = tempfile::tempdir().unwrap();
    let sessions_path = temp_dir.path().join("saved_sessions.json");

    let (tx, _rx) = mpsc::channel(32);
    let mut app1 = App::new(vec![make_echo_profile("test-agent")], None, tx.clone());
    app1.set_pane_size(24, 80);
    app1.set_sessions_file(&sessions_path);

    // Dialog submit simulation or resume
    let dialog_key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    app1.mode = Mode::NewSession(agent_mux::app::DialogState::new(&app1.profiles));
    app1.handle_key(&dialog_key, Instant::now());

    assert_eq!(app1.sessions.len(), 1);
    assert_eq!(app1.sessions[0].profile.name, "test-agent");

    // Save active sessions (as done on exit)
    app1.save_active_sessions().unwrap();
    app1.kill_all();

    // Now simulate restarting agent-mux
    let mut app2 = App::new(vec![make_echo_profile("test-agent")], None, tx);
    app2.set_pane_size(24, 80);
    app2.set_sessions_file(&sessions_path);
    assert_eq!(app2.sessions.len(), 0);

    // Call restore_saved_sessions (as done in main on startup)
    app2.restore_saved_sessions();

    assert_eq!(app2.sessions.len(), 1);
    assert_eq!(app2.sessions[0].profile.name, "test-agent");
    assert_eq!(app2.selected, 0);
    assert_eq!(app2.sidebar_section, SidebarSection::Active);

    app2.kill_all();
}

/// A stand-in `agy` on disk: `Harness::detect` goes by the program name,
/// so an absolute path ending in `agy` is launched with agy's flags.
#[cfg(unix)]
fn fake_agy(dir: &std::path::Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("agy");
    std::fs::write(&path, "#!/bin/sh\nsleep 30\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

#[cfg(unix)]
#[tokio::test]
async fn restoring_a_saved_antigravity_session_resumes_its_conversation() {
    let temp_dir = tempfile::tempdir().unwrap();
    let sessions_path = temp_dir.path().join("saved_sessions.json");
    let agy = Profile {
        name: "Antigravity".into(),
        command: fake_agy(temp_dir.path()),
        args: vec!["--dangerously-skip-permissions".into()],
        default_dir: None,
        tracing: None,
        model: None,
        bypass_approvals: None,
    };
    agent_mux::persistence::save_sessions(
        &sessions_path,
        &[agent_mux::persistence::SavedSession {
            env: Default::default(),
            swarm: None,
            launch: None,
            profile: agy.clone(),
            dir: temp_dir.path().to_path_buf(),
            skill_id: None,
            agent: None,
            conversation: Some("8fcec510-6f3b-44c9-aca5-830f7a9eeeb5".into()),
            continued_from: None,
        }],
    )
    .unwrap();

    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(vec![agy], None, tx);
    app.set_pane_size(24, 80);
    app.set_sessions_file(&sessions_path);
    app.restore_saved_sessions();

    assert_eq!(app.sessions.len(), 1);
    assert_eq!(
        app.sessions[0].profile.args,
        vec![
            "--dangerously-skip-permissions",
            "--conversation",
            "8fcec510-6f3b-44c9-aca5-830f7a9eeeb5"
        ],
        "the profile's own flags stay, the conversation is resumed"
    );
    // restore rewrites the file right away, before the trace store can
    // have correlated the new launch: the id must survive that save
    let saved = agent_mux::persistence::load_saved_sessions(&sessions_path);
    assert_eq!(
        saved[0].conversation.as_deref(),
        Some("8fcec510-6f3b-44c9-aca5-830f7a9eeeb5")
    );
    // and a second restart resumes it once, not twice
    app.kill_all();
    let (tx, _rx) = mpsc::channel(32);
    let mut again = App::new(vec![], None, tx);
    again.set_pane_size(24, 80);
    again.set_sessions_file(&sessions_path);
    again.restore_saved_sessions();
    assert_eq!(
        again.sessions[0].profile.args,
        vec![
            "--dangerously-skip-permissions",
            "--conversation",
            "8fcec510-6f3b-44c9-aca5-830f7a9eeeb5"
        ]
    );
    again.kill_all();
}

/// A stand-in `claude` that has conversation `ee2525b2-…` running in the
/// background, as `claude agents --json` reports it, and writes the
/// command line it was launched with to `argv`.
#[cfg(unix)]
fn fake_claude(dir: &std::path::Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("claude");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = agents ]; then
  echo '[{{"pid":6080,"id":"ee2525b2","kind":"background","sessionId":"ee2525b2-7f7e"}}]'
  exit 0
fi
echo "$@" > {argv}
sleep 30
"#,
        argv = dir.join("argv").display()
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

#[cfg(unix)]
#[tokio::test]
async fn a_conversation_running_in_claudes_background_is_attached_not_resumed() {
    let temp_dir = tempfile::tempdir().unwrap();
    let sessions_path = temp_dir.path().join("saved_sessions.json");
    let claude = Profile {
        name: "Claude Code".into(),
        command: fake_claude(temp_dir.path()),
        args: vec!["--dangerously-skip-permissions".into()],
        default_dir: None,
        tracing: None,
        model: None,
        bypass_approvals: None,
    };
    let saved = |conversation: &str| agent_mux::persistence::SavedSession {
        env: Default::default(),
        swarm: None,
        launch: None,
        profile: claude.clone(),
        dir: temp_dir.path().to_path_buf(),
        skill_id: None,
        agent: None,
        conversation: Some(conversation.into()),
        continued_from: None,
    };
    agent_mux::persistence::save_sessions(&sessions_path, &[saved("ee2525b2-7f7e")]).unwrap();

    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(vec![claude.clone()], None, tx);
    app.set_pane_size(24, 80);
    app.set_sessions_file(&sessions_path);
    app.restore_saved_sessions();

    assert_eq!(app.sessions.len(), 1);
    let argv = temp_dir.path().join("argv");
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    while !argv.is_file() && Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::read_to_string(&argv).unwrap().trim(),
        "attach ee2525b2",
        "Claude refuses --resume of a background session"
    );
    // the save still names the conversation, as a resume
    let back = agent_mux::persistence::load_saved_sessions(&sessions_path);
    assert_eq!(back[0].conversation.as_deref(), Some("ee2525b2-7f7e"));
    assert_eq!(
        back[0].profile.args,
        vec![
            "--dangerously-skip-permissions",
            "--resume",
            "ee2525b2-7f7e"
        ]
    );
    app.kill_all();
}

#[cfg(unix)]
#[tokio::test]
async fn a_restored_session_that_exits_at_once_stays_saved() {
    use std::os::unix::fs::PermissionsExt;
    let temp_dir = tempfile::tempdir().unwrap();
    let sessions_path = temp_dir.path().join("saved_sessions.json");
    let agy = temp_dir.path().join("agy");
    std::fs::write(&agy, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).unwrap();
    let entry = agent_mux::persistence::SavedSession {
        env: Default::default(),
        swarm: None,
        launch: None,
        profile: Profile {
            name: "Antigravity".into(),
            command: agy.display().to_string(),
            args: vec!["--conversation".into(), "c-1".into()],
            default_dir: None,
            tracing: None,
            model: None,
            bypass_approvals: None,
        },
        dir: temp_dir.path().to_path_buf(),
        skill_id: None,
        agent: None,
        conversation: Some("c-1".into()),
        continued_from: None,
    };
    agent_mux::persistence::save_sessions(&sessions_path, std::slice::from_ref(&entry)).unwrap();

    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(vec![], None, tx);
    app.set_pane_size(24, 80);
    app.set_sessions_file(&sessions_path);
    app.restore_saved_sessions();
    assert_eq!(app.sessions.len(), 1);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let id = app.sessions[0].id;
    app.handle_pty_exit(id);

    assert_eq!(
        agent_mux::persistence::load_saved_sessions(&sessions_path),
        vec![entry],
        "a failed restore is not forgotten"
    );
    // removing it is the user's word that it is gone
    app.sessions.clear();
    app.save_active_sessions().unwrap();
    assert!(agent_mux::persistence::load_saved_sessions(&sessions_path).is_empty());
}

#[tokio::test]
async fn a_session_resumed_from_history_is_saved_with_its_conversation() {
    let temp_dir = tempfile::tempdir().unwrap();
    let sessions_path = temp_dir.path().join("saved_sessions.json");
    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(vec![make_echo_profile("claude")], None, tx);
    app.set_pane_size(24, 80);
    app.set_sessions_file(&sessions_path);
    app.history_sessions = vec![SessionSummary {
        session_id: "uuid-abc".into(),
        title: "Fix compiler bug".into(),
        modified: std::time::SystemTime::UNIX_EPOCH,
        file_path: PathBuf::from("/tmp/conv.jsonl"),
        turn_count: 10,
        project_slug: "-test".into(),
        timestamp_str: "2026-09-01".into(),
        provider: agent_mux::history::AgentProvider::Claude,
        cwd: Some(std::env::current_dir().unwrap()),
    }];
    app.sidebar_section = SidebarSection::History;
    app.selected_history = 0;
    app.handle_key(&key(KeyCode::Enter), Instant::now());
    assert_eq!(app.sessions.len(), 1);

    app.save_active_sessions().unwrap();
    let saved = agent_mux::persistence::load_saved_sessions(&sessions_path);
    assert_eq!(saved[0].conversation.as_deref(), Some("uuid-abc"));
    app.kill_all();
}

#[tokio::test]
async fn uppercase_x_removes_every_exited_session_and_keeps_running_sessions() {
    let temp_dir = tempfile::tempdir().unwrap();
    let sessions_path = temp_dir.path().join("saved_sessions.json");
    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(vec![make_echo_profile("test-agent")], None, tx);
    app.set_pane_size(24, 80);
    app.set_sessions_file(&sessions_path);

    for _ in 0..3 {
        app.mode = Mode::NewSession(agent_mux::app::DialogState::new(&app.profiles));
        app.handle_key(&key(KeyCode::Enter), Instant::now());
    }
    let running_id = app.sessions[1].id;
    for index in [0, 2] {
        app.sessions[index].kill();
        app.sessions[index].tracker.on_exit(Some(0));
    }
    app.selected = 2;
    app.focus_list();

    app.handle_key(&key(KeyCode::Char('X')), Instant::now());

    assert_eq!(app.sessions.len(), 1);
    assert_eq!(app.sessions[0].id, running_id);
    assert_eq!(app.selected, 0);
    let saved = agent_mux::persistence::load_saved_sessions(&sessions_path);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].profile.name, "test-agent");

    app.handle_key(&key(KeyCode::Char('X')), Instant::now());
    assert_eq!(app.sessions.len(), 1);
    assert_eq!(app.sessions[0].id, running_id);
    assert_eq!(app.selected, 0);
    app.kill_all();
}

#[tokio::test]
async fn test_sidebar_split_navigation() {
    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(vec![make_echo_profile("echo1")], None, tx);
    app.set_pane_size(24, 80);

    // Mock 1 active session
    let dialog_key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    app.mode = Mode::NewSession(agent_mux::app::DialogState::new(&app.profiles));
    app.handle_key(&dialog_key, Instant::now());

    // Mock history sessions
    app.history_sessions = vec![
        SessionSummary {
            session_id: "hist-1".into(),
            title: "First history task".into(),
            modified: std::time::SystemTime::UNIX_EPOCH,
            file_path: PathBuf::from("/tmp/hist1.jsonl"),
            turn_count: 5,
            project_slug: "-test".into(),
            timestamp_str: "2026-09-01 12:00".into(),
            provider: agent_mux::history::AgentProvider::Claude,
            cwd: Some(PathBuf::from("/tmp")),
        },
        SessionSummary {
            session_id: "hist-2".into(),
            title: "Second history task".into(),
            modified: std::time::SystemTime::UNIX_EPOCH,
            file_path: PathBuf::from("/tmp/hist2.jsonl"),
            turn_count: 8,
            project_slug: "-test".into(),
            timestamp_str: "2026-09-02 14:00".into(),
            provider: agent_mux::history::AgentProvider::Antigravity,
            cwd: Some(PathBuf::from("/tmp")),
        },
    ];

    // The cursor starts on the session, under its harness
    app.focus_list();
    assert_eq!(app.sidebar_section, SidebarSection::Active);
    assert!(matches!(
        app.agent_row(),
        Some(agent_mux::app::agents_list::AgentKind::Session(0))
    ));

    // Tab focuses the pane; returning to Agents preserves the row.
    app.handle_key(&key(KeyCode::Tab), Instant::now());
    assert_eq!(app.focus, agent_mux::app::Focus::Pane);
    app.execute_command(agent_mux::keymap::ActionId::FocusAgents, Instant::now());
    assert_ne!(app.sidebar_section, SidebarSection::History);
    assert!(matches!(
        app.agent_row(),
        Some(agent_mux::app::agents_list::AgentKind::Session(0))
    ));

    // Up from the session is its harness; Down walks every agent row
    // (the machine's own skills and flows among them) and then History
    app.handle_key(&key(KeyCode::Up), Instant::now());
    assert!(matches!(
        app.agent_row(),
        Some(agent_mux::app::agents_list::AgentKind::Harness(0))
    ));
    let mut seen = std::collections::HashSet::new();
    for _ in 0..500 {
        if app.sidebar_section == SidebarSection::History {
            break;
        }
        seen.insert(app.sidebar_section);
        app.handle_key(&key(KeyCode::Down), Instant::now());
    }
    assert_eq!(app.sidebar_section, SidebarSection::History);
    // flows are not rows of this list any more: they are Library rows
    assert!(
        !seen.contains(&SidebarSection::Workflows),
        "flows are not rows"
    );
    app.open_library(agent_mux::app::library::Section::Flows);
    match &app.mode {
        agent_mux::app::Mode::Library(st) => assert!(
            app.library_rows(st)
                .iter()
                .any(|r| matches!(r, agent_mux::app::library::Row::Flow(_))),
            "flows are rows of the Library"
        ),
        other => panic!("not in the library: {other:?}"),
    }
    app.mode = agent_mux::app::Mode::Main;
    assert_eq!(app.selected_history, 0);

    // Down in History navigates history items
    app.handle_key(&key(KeyCode::Down), Instant::now());
    assert_eq!(app.selected_history, 1);
    app.handle_key(&key(KeyCode::Up), Instant::now());
    assert_eq!(app.selected_history, 0);

    // Up at the top of History is the last agent row
    app.handle_key(&key(KeyCode::Up), Instant::now());
    assert_ne!(app.sidebar_section, SidebarSection::History);

    app.kill_all();
}

#[tokio::test]
async fn test_restart_history_session_from_sidebar() {
    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(vec![make_echo_profile("claude")], None, tx);
    app.set_pane_size(24, 80);

    app.history_sessions = vec![SessionSummary {
        session_id: "uuid-abc".into(),
        title: "Fix compiler bug".into(),
        modified: std::time::SystemTime::UNIX_EPOCH,
        file_path: PathBuf::from("/tmp/conv.jsonl"),
        turn_count: 10,
        project_slug: "-test".into(),
        timestamp_str: "2026-09-01".into(),
        provider: agent_mux::history::AgentProvider::Claude,
        cwd: Some(std::env::current_dir().unwrap()),
    }];

    app.sidebar_section = SidebarSection::History;
    app.selected_history = 0;

    // Pressing 'r' or 'Enter' in History restarts/resumes the session
    app.handle_key(&key(KeyCode::Enter), Instant::now());

    assert_eq!(app.sessions.len(), 1);
    assert_eq!(app.sidebar_section, SidebarSection::Active);
    assert_eq!(app.selected, 0);
    // Profile args for claude resume should contain --resume
    assert!(
        app.sessions[0]
            .profile
            .args
            .contains(&"--resume".to_string())
    );
    assert!(
        app.sessions[0]
            .profile
            .args
            .contains(&"uuid-abc".to_string())
    );

    app.kill_all();
}

#[tokio::test]
async fn test_sidebar_mouse_click_selection() {
    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(vec![make_echo_profile("echo1")], None, tx);
    app.set_pane_size(24, 80);

    // Spawn 1 active session
    let dialog_key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    app.mode = Mode::NewSession(agent_mux::app::DialogState::new(&app.profiles));
    app.handle_key(&dialog_key, Instant::now());

    app.history_sessions = vec![
        SessionSummary {
            session_id: "hist-1".into(),
            title: "Task 1".into(),
            modified: std::time::SystemTime::UNIX_EPOCH,
            file_path: PathBuf::from("/tmp/1.jsonl"),
            turn_count: 1,
            project_slug: "-test".into(),
            timestamp_str: "2026".into(),
            provider: agent_mux::history::AgentProvider::Claude,
            cwd: None,
        },
        SessionSummary {
            session_id: "hist-2".into(),
            title: "Task 2".into(),
            modified: std::time::SystemTime::UNIX_EPOCH,
            file_path: PathBuf::from("/tmp/2.jsonl"),
            turn_count: 2,
            project_slug: "-test".into(),
            timestamp_str: "2026".into(),
            provider: agent_mux::history::AgentProvider::Antigravity,
            cwd: None,
        },
    ];

    let (agents_rect, history_rect) =
        agent_mux::ui::sidebar_areas(app.pane_size.0 + 3, app.history_sessions.len());

    // Click in history area
    let click_hist = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: history_rect.y + 2, // second item
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse(click_hist, Instant::now());
    assert_eq!(app.sidebar_section, SidebarSection::History);
    assert_eq!(app.selected_history, 1);

    // The Agents list: the harness first, its session under it
    let click_harness = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: agents_rect.y + 1,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse(click_harness, Instant::now());
    assert!(matches!(
        app.agent_row(),
        Some(agent_mux::app::agents_list::AgentKind::Harness(0))
    ));
    let click_session = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: agents_rect.y + 2,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse(click_session, Instant::now());
    assert_eq!(app.sidebar_section, SidebarSection::Active);
    assert_eq!(app.selected, 0);
    assert!(matches!(
        app.agent_row(),
        Some(agent_mux::app::agents_list::AgentKind::Session(0))
    ));

    app.kill_all();
}

#[tokio::test]
async fn test_toggle_sidebar_and_fullscreen_harness() {
    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(vec![make_echo_profile("echo1")], None, tx);
    app.set_pane_size(24, 80);

    assert!(!app.sidebar_hidden);
    assert_eq!(app.pane_size, (24, 80));

    // Press 'b' in Control mode to hide the sidebar
    app.handle_key(&key(KeyCode::Char('b')), Instant::now());
    assert!(app.sidebar_hidden);
    // When sidebar is hidden, pane columns expand by SIDEBAR_WIDTH (30)
    assert_eq!(app.pane_size.1, 80 + agent_mux::ui::SIDEBAR_WIDTH);

    // Hiding transfers focus to the pane; sidebar remains reachable by command.
    app.execute_command(agent_mux::keymap::ActionId::ToggleSidebar, Instant::now());
    assert!(!app.sidebar_hidden);
    assert_eq!(app.pane_size.1, 80);

    // Now test while in Attached mode with Ctrl+Shift+B chord
    let dialog_key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    app.mode = Mode::NewSession(agent_mux::app::DialogState::new(&app.profiles));
    app.handle_key(&dialog_key, Instant::now());
    app.mode = Mode::Main;
    app.focus_pane();

    let toggle_chord = KeyEvent::new(
        KeyCode::Char('b'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    );
    app.handle_key(&toggle_chord, Instant::now());
    assert!(app.sidebar_hidden);
    assert_eq!(app.pane_size.1, 80 + agent_mux::ui::SIDEBAR_WIDTH);

    // Toggle back in Attached mode
    app.handle_key(&toggle_chord, Instant::now());
    assert!(!app.sidebar_hidden);
    assert_eq!(app.pane_size.1, 80);

    app.kill_all();
}

#[tokio::test]
async fn test_sidebar_hidden_navigation_and_mouse_click() {
    let (tx, _rx) = mpsc::channel(32);
    let mut app = App::new(
        vec![make_echo_profile("agent1"), make_echo_profile("agent2")],
        None,
        tx,
    );
    app.set_pane_size(24, 80);

    // Spawn 2 sessions
    app.mode = Mode::NewSession(agent_mux::app::DialogState::new(&app.profiles));
    app.handle_key(&key(KeyCode::Enter), Instant::now());

    app.mode = Mode::NewSession(agent_mux::app::DialogState::new(&app.profiles));
    app.handle_key(&key(KeyCode::Enter), Instant::now());

    assert_eq!(app.sessions.len(), 2);
    // a new session takes the keyboard; the list keys need the list
    app.focus_list();

    // Hide sidebar
    app.toggle_sidebar();
    assert!(app.sidebar_hidden);

    // Ordinary pane keys are forwarded, while named session commands navigate.
    app.selected = 0;
    for code in [KeyCode::Tab, KeyCode::Down, KeyCode::Up, KeyCode::Char('2')] {
        app.handle_key(&key(code), Instant::now());
        assert_eq!(app.selected, 0);
    }
    app.execute_command(agent_mux::keymap::ActionId::NextSession, Instant::now());
    assert_eq!(app.selected, 1);
    app.execute_command(agent_mux::keymap::ActionId::PrevSession, Instant::now());
    assert_eq!(app.selected, 0);
    app.execute_command(agent_mux::keymap::ActionId::FocusAgents, Instant::now());
    assert!(!app.sidebar_hidden);
    assert_eq!(app.focus, agent_mux::app::Focus::List);

    app.kill_all();
}

/// A session's exit rescans History off the main thread: the list comes
/// back as an event and is applied with the cursor kept in range.
#[tokio::test]
async fn the_history_rescan_after_an_exit_comes_back_as_an_event() {
    let (tx, mut rx) = mpsc::channel(32);
    let mut app = App::new(vec![make_echo_profile("test-agent")], None, tx);
    app.selected_history = 99;
    app.reload_history_sessions_async();
    let event = tokio::time::timeout(std::time::Duration::from_secs(30), rx.recv())
        .await
        .expect("the rescan answers")
        .expect("the channel is open");
    let agent_mux::events::AppEvent::HistoryLoaded(sessions) = event else {
        panic!("expected HistoryLoaded");
    };
    let n = sessions.len();
    app.apply_history_sessions(sessions);
    assert_eq!(app.history_sessions.len(), n);
    assert!(
        app.selected_history < n.max(1),
        "the cursor is back in range"
    );
}
