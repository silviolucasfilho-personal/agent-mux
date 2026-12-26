use agent_mux::app::App;
use agent_mux::events::AppEvent;
use agent_mux::{config, ui};
use anyhow::Result;
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::io::stdout;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

static KEYBOARD_ENHANCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set while an external editor owns the terminal: the input thread stops
/// polling stdin so the editor receives every key.
static INPUT_PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The input thread's acknowledgement that it is parked.
static INPUT_IDLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set while the link key mode is pushed over the base one (the pointer
/// rests on a link: `App::wants_link_keys`).
static LINK_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The shape agent-mux last gave the pointer (OSC 22), as
/// `app::Pointer as u8`; 0 is the terminal's own.
static POINTER_SET: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The keyboard mode pushed while the pointer rests on a link: every key,
/// modifiers alone included, as an escape code with its press and release,
/// so ⌘ held over the link can be seen. Shifted keys arrive as the
/// character the layout gives (`REPORT_ALTERNATE_KEYS`).
fn link_key_flags() -> crossterm::event::KeyboardEnhancementFlags {
    use crossterm::event::KeyboardEnhancementFlags as F;
    F::DISAMBIGUATE_ESCAPE_CODES
        | F::REPORT_EVENT_TYPES
        | F::REPORT_ALL_KEYS_AS_ESCAPE_CODES
        | F::REPORT_ALTERNATE_KEYS
}

/// OSC 22: the pointer shape over the terminal. `text` is the shape a
/// terminal shows over its text when nothing asked for another.
fn set_pointer(shape: &str) {
    use std::io::Write as _;
    let mut out = stdout();
    let _ = write!(out, "\x1b]22;{shape}\x1b\\");
    let _ = out.flush();
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    if POINTER_SET.swap(0, std::sync::atomic::Ordering::SeqCst) != 0 {
        set_pointer("text");
    }
    if LINK_KEYS.swap(false, std::sync::atomic::Ordering::SeqCst) {
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::event::PopKeyboardEnhancementFlags
        );
    }
    if KEYBOARD_ENHANCED.swap(false, std::sync::atomic::Ordering::SeqCst) {
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::event::PopKeyboardEnhancementFlags
        );
    }
    let _ = crossterm::execute!(
        std::io::stdout(),
        SetCursorStyle::DefaultUserShape,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    );
}

/// Restores the terminal on normal exit and on unwind.
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Cap per iteration so a flooding PTY can't starve drawing forever.
const MAX_EVENTS_PER_FRAME: usize = 256;

#[tokio::main]
async fn main() -> Result<()> {
    // one-shot subcommands run before any terminal setup
    {
        let args: Vec<String> = std::env::args().collect();
        match args.get(1).map(String::as_str) {
            Some("trace") => return agent_mux::tracing::cli::run(&args[2..]),
            Some("mcp") => return agent_mux::mcp::run(&args[2..]),
            Some("web") => return agent_mux::web::run(&args[2..]).await,
            Some("bus") => return agent_mux::bus::cli::run(&args[2..]),
            Some("swarm") => return agent_mux::bus::cli::run_swarm(&args[2..]),
            Some("run") => return agent_mux::tracing::experiments::run_cli(&args[2..]).await,
            Some("loop") => return agent_mux::loops::cli::run(&args[2..]).await,
            Some("config") => return agent_mux::config_cli::run(&args[2..]),
            Some("workflow") => return agent_mux::workflows::cli::run(&args[2..]).await,
            Some("factory") => return agent_mux::factory::cli::run(&args[2..]).await,
            Some("project") => return agent_mux::project::cli::run(&args[2..]).await,
            Some("agent") => return agent_mux::agents::cli::run(&args[2..]),
            Some("keys") => return agent_mux::keys_cli::run(&args[2..]),
            Some("env") => return agent_mux::session_env::cli(&args[2..]),
            Some("md") => return agent_mux::markdown::cli::run(&args[2..]),
            Some("pty") => return agent_mux::ptylog::cli(&args[2..]),
            Some("memory") => return agent_mux::memory::cli::run(&args[2..]),
            Some("workspace") | Some("workspaces") => {
                return agent_mux::workspace::cli::run(&args[2..]);
            }
            Some("langfuse") => {
                if let Err(err) = agent_mux::tracing::langfuse::cli::run(&args[2..]) {
                    eprintln!("{err}");
                    std::process::exit(1);
                }
                return Ok(());
            }
            Some("--version") | Some("-V") | Some("version") => {
                for line in agent_mux::build_info::lines() {
                    println!("{line}");
                }
                return Ok(());
            }
            Some("skill") => {
                if let Err(err) = agent_mux::skill::cli::handle_skill_cli(&args[2..]) {
                    eprintln!("{err}");
                    std::process::exit(1);
                }
                return Ok(());
            }
            _ => {}
        }
    }

    let cfg = config::load()?;

    enable_raw_mode()?;
    // Constructed immediately after enable_raw_mode() succeeds, before
    // EnterAlternateScreen: if EnterAlternateScreen fails, raw mode must
    // still have a restorer on unwind/return. The guard's restore path
    // (disable_raw_mode + LeaveAlternateScreen) is harmless to run even if
    // the alternate screen was never entered.
    let _guard = TerminalGuard;
    crossterm::execute!(
        stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        SetCursorStyle::DefaultUserShape
    )?;
    if matches!(
        crossterm::terminal::supports_keyboard_enhancement(),
        Ok(true)
    ) && crossterm::execute!(
        stdout(),
        crossterm::event::PushKeyboardEnhancementFlags(
            crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        )
    )
    .is_ok()
    {
        KEYBOARD_ENHANCED.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));

    let (tx, mut rx) = mpsc::channel::<AppEvent>(1024);

    // keyboard + resize -> channel (crossterm polls on its own thread; it
    // parks while an external editor owns the terminal)
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            use std::sync::atomic::Ordering;
            loop {
                if INPUT_PAUSED.load(Ordering::SeqCst) {
                    INPUT_IDLE.store(true, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(15));
                    continue;
                }
                INPUT_IDLE.store(false, Ordering::SeqCst);
                match crossterm::event::poll(Duration::from_millis(100)) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(_) => break,
                }
                match crossterm::event::read() {
                    Ok(Event::Key(k)) => {
                        if let Some(k) = agent_mux::keys::normalize_event(k)
                            && tx.blocking_send(AppEvent::Key(k)).is_err()
                        {
                            break;
                        }
                    }
                    Ok(Event::Resize(cols, rows)) => {
                        if tx.blocking_send(AppEvent::Resize(cols, rows)).is_err() {
                            break;
                        }
                    }
                    Ok(Event::Mouse(m)) => {
                        if tx.blocking_send(AppEvent::Mouse(m)).is_err() {
                            break;
                        }
                    }
                    Ok(Event::Paste(text)) => {
                        if tx.blocking_send(AppEvent::Paste(text)).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });
    }

    // tick -> channel (keeps Working/Idle badges fresh with no other events)
    {
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(250));
            loop {
                interval.tick().await;
                if tx.send(AppEvent::Tick).await.is_err() {
                    break;
                }
            }
        });
    }

    // Trace runtime: on by default (local SQLite store, no keys). A store
    // that cannot be opened must never stop the TUI — it surfaces as one
    // status-bar line instead.
    let tracing_resolved =
        config::resolve_tracing(cfg.tracing.as_ref(), &|k| std::env::var(k).ok());
    let shutdown_flush = Duration::from_millis(
        tracing_resolved
            .as_ref()
            .map(|r| r.shutdown_flush_ms.max(1500))
            .unwrap_or(0),
    );
    let mut startup_notices: Vec<String> = Vec::new();
    if cfg.legacy_langfuse_section {
        startup_notices.push(
            "tracing: [langfuse] is now [tracing]; its host/keys serve as [tracing.langfuse] credentials"
                .into(),
        );
    }
    if let Some(r) = &tracing_resolved
        && config::is_wsl_drive_mount(&r.db_path)
    {
        startup_notices.push(
            "tracing: db_path is on a Windows drive mount (/mnt/*) — prefer a path under $HOME"
                .into(),
        );
    }
    let trace_rt = match tracing_resolved {
        Some(resolved) => match agent_mux::tracing::TraceRuntime::new(resolved, tx.clone()) {
            Ok(rt) => Some(rt),
            Err(e) => {
                startup_notices.insert(
                    0,
                    format!("tracing: store unavailable — {e} (see `agent-mux trace doctor`)"),
                );
                None
            }
        },
        None => None,
    };

    let raw_args: Vec<String> = std::env::args().collect();
    let hide_sidebar = raw_args
        .iter()
        .any(|a| a == "--hide-sidebar" || a == "--full-screen" || a == "-b")
        || cfg.hide_sidebar;

    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    let mut app = App::new(cfg.profiles, trace_rt, tx);
    app.start_bus_listener(agent_mux::tracing::analysis::default_snapshot_dir().join("bus.sock"));
    app.agents = config::resolve_agents(cfg.agents.as_ref());
    app.bypass_approvals_default = cfg
        .bypass_approvals
        .unwrap_or(agent_mux::app::DEFAULT_BYPASS_APPROVALS);
    app.config_path = cfg.loaded_from.clone();
    // the variables saved for every session (`agent-mux env`, `session_env`)
    app.session_env_file = agent_mux::session_env::config_file(app.config_path.as_deref());
    app.editor = cfg.editor.clone();
    // agent-mux feeds ai-memory from its trace store (`memory::feed`)
    app.memory_feed = true;
    app.sessions_file = agent_mux::persistence::sessions_file_path();
    app.ui_state_file = agent_mux::persistence::ui_state_file_path();
    app.load_ui_state();
    if let Some(db) = app.trace_db_path.clone() {
        agent_mux::memory::feed::spawn(agent_mux::memory::home(), agent_mux::assets::root(), db);
    }
    if hide_sidebar {
        app.sidebar_hidden = true;
    }
    if let Some(first) = startup_notices.into_iter().next() {
        app.notice = Some(agent_mux::app::Notice::warn(first));
    }
    let size = terminal.size()?;
    app.set_terminal_size(size.height, size.width);
    app.restore_saved_sessions();
    app.loops = config::resolve_loops(cfg.loops.as_ref());
    app.workflows = config::resolve_workflows(cfg.workflows.as_ref());
    app.factory = config::resolve_factory(cfg.factory.as_ref());
    app.load_loop_registry();
    app.keys_enhanced = KEYBOARD_ENHANCED.load(std::sync::atomic::Ordering::SeqCst);
    // no attached mode: the keyboard starts in the pane when there is a
    // session to type into
    app.focus_start();
    if app.notice.is_none() {
        app.show_focus_notice_once();
    }

    let mut draw_err = None;
    let mut current_cursor_style = crossterm::cursor::SetCursorStyle::DefaultUserShape;
    loop {
        let Some(first) = rx.recv().await else {
            break;
        };
        handle_event(&mut app, first);
        for _ in 0..MAX_EVENTS_PER_FRAME {
            match rx.try_recv() {
                Ok(event) => handle_event(&mut app, event),
                Err(_) => break,
            }
        }
        if app.should_quit {
            break;
        }
        if let Some(request) = app.take_editor_request() {
            let result = run_editor(&mut terminal, &request);
            app.editor_finished(request, result);
        }
        // the pointer on a link: every key reported, so ⌘ is seen; ⌘ held
        // there: a hand pointer (`App::wants_link_keys`, `link_pointer`)
        {
            use std::sync::atomic::Ordering;
            let want = KEYBOARD_ENHANCED.load(Ordering::SeqCst) && app.wants_link_keys();
            if want != LINK_KEYS.load(Ordering::SeqCst) {
                let done = if want {
                    crossterm::execute!(
                        stdout(),
                        crossterm::event::PushKeyboardEnhancementFlags(link_key_flags())
                    )
                } else {
                    crossterm::execute!(stdout(), crossterm::event::PopKeyboardEnhancementFlags)
                };
                if done.is_ok() {
                    LINK_KEYS.store(want, Ordering::SeqCst);
                }
                if !want {
                    app.link_keys_left();
                }
            }
            let pointer = app.pointer();
            if pointer as u8 != POINTER_SET.load(Ordering::SeqCst) {
                set_pointer(pointer.shape());
                POINTER_SET.store(pointer as u8, Ordering::SeqCst);
            }
        }
        if let Err(e) = terminal.draw(|f| ui::draw(f, &app, Instant::now())) {
            draw_err = Some(e);
            break;
        }
        let needed_cursor_style = app.active_cursor_style();
        if needed_cursor_style != current_cursor_style {
            current_cursor_style = needed_cursor_style;
            let _ = crossterm::execute!(stdout(), current_cursor_style);
        }
    }

    // Save active sessions before kill_all, so they can be restored on restart.
    let _ = app.save_active_sessions();
    // kill_all must run on every exit from the loop above -- including the
    // draw-error path -- so live PTY children are never orphaned when we quit.
    app.kill_all();
    app.cleanup_live_snapshot();
    // Bounded store flush AFTER kill_all: the main loop is gone, so the
    // runtime's shutdown watch is the pipelines' only exit signal; the
    // deadline caps quit latency.
    if let Some(rt) = app.take_tracing() {
        rt.shutdown(shutdown_flush).await;
    }
    if let Some(e) = draw_err {
        return Err(e.into());
    }
    if app.restart_requested {
        restore_terminal();
        return Err(restart_self().into());
    }
    Ok(())
}

/// "Restart agent-mux": runs this binary again with the same arguments, in
/// the same terminal. The path is the one launched, so a build installed
/// over it since (`cargo install`) is the one that starts. Returns only
/// on failure.
fn restart_self() -> std::io::Error {
    let exe = match std::env::current_exe() {
        // Linux names a replaced binary "<path> (deleted)"
        Ok(p) => match p.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
            Some(live) => std::path::PathBuf::from(live),
            None => p,
        },
        Err(e) => return e,
    };
    let mut cmd = std::process::Command::new(&exe);
    cmd.args(std::env::args_os().skip(1));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.exec()
    }
    #[cfg(not(unix))]
    {
        match cmd.status() {
            Ok(st) => std::process::exit(st.code().unwrap_or(0)),
            Err(e) => e,
        }
    }
}

/// Hands the terminal to an external editor and takes it back: the input
/// thread parks, raw mode and the alternate screen are left, the command
/// runs to completion, the TUI re-enters and redraws in full. Sessions keep
/// running meanwhile; their output queues in the channel.
fn run_editor(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    request: &agent_mux::app::EditorRequest,
) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let (program, args) = match request.command.split_first() {
        Some((p, rest)) => (p.clone(), rest.to_vec()),
        None => return Err("no editor configured".into()),
    };
    INPUT_PAUSED.store(true, Ordering::SeqCst);
    let parked_by = Instant::now() + Duration::from_millis(400);
    while !INPUT_IDLE.load(Ordering::SeqCst) && Instant::now() < parked_by {
        std::thread::sleep(Duration::from_millis(5));
    }
    let enhanced = KEYBOARD_ENHANCED.load(Ordering::SeqCst);
    restore_terminal();
    let status = std::process::Command::new(&program)
        .args(&args)
        .arg(&request.path)
        .status();
    let back = (|| -> std::io::Result<()> {
        enable_raw_mode()?;
        crossterm::execute!(
            stdout(),
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste,
            SetCursorStyle::DefaultUserShape
        )?;
        if enhanced
            && crossterm::execute!(
                stdout(),
                crossterm::event::PushKeyboardEnhancementFlags(
                    crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                )
            )
            .is_ok()
        {
            KEYBOARD_ENHANCED.store(true, Ordering::SeqCst);
        }
        terminal.clear()?;
        Ok(())
    })();
    INPUT_PAUSED.store(false, Ordering::SeqCst);
    if let Err(e) = back {
        return Err(format!("could not re-enter the TUI: {e}"));
    }
    match status {
        Ok(st) if st.success() => Ok(()),
        Ok(st) => Err(format!("{program} exited with {st}")),
        Err(e) => Err(format!("cannot run {program}: {e}")),
    }
}

fn handle_event(app: &mut App, event: AppEvent) {
    match event {
        AppEvent::Key(k) => app.handle_key(&k, Instant::now()),
        AppEvent::Resize(cols, rows) => {
            app.set_terminal_size(rows, cols);
        }
        AppEvent::PtyOutput { id, bytes } => app.handle_pty_output(id, &bytes, Instant::now()),
        AppEvent::PtyExit { id } => app.handle_pty_exit(id),
        AppEvent::Mouse(m) => app.handle_mouse(m, Instant::now()),
        AppEvent::Paste(text) => app.handle_paste(&text),
        AppEvent::TraceStatus(message) => app.notice = Some(agent_mux::app::Notice::warn(message)),
        AppEvent::TraceStats { launch_id, stats } => app.handle_trace_stats(&launch_id, stats),
        AppEvent::AnalysisUpdated { revision, result } => {
            app.handle_analysis_updated(revision, result);
        }
        AppEvent::HarnessRecapUpdated(recap) => app.handle_harness_recap_updated(recap),
        AppEvent::Tick => app.on_tick(Instant::now()),
        AppEvent::HistoryLoaded(sessions) => app.apply_history_sessions(sessions),
        AppEvent::BusControl { request, reply } => {
            let resp = app.handle_bus_control(request, Instant::now());
            let _ = reply.send(resp);
        }
    }
}
