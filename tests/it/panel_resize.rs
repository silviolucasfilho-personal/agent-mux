//! The divider between the sidebar and the main pane can be moved: by
//! dragging it, with `<` / `>` in the Agents list, and from the Commands
//! overlay. The width is kept between runs.

use agent_mux::app::{App, Mode};
use agent_mux::keymap::ActionId;
use agent_mux::ui;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::time::Instant;

fn app() -> App {
    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let mut app = App::new(Vec::new(), None, tx);
    app.clipboard_enabled = false;
    app.set_terminal_size(40, 120);
    app
}

fn mouse(app: &mut App, kind: MouseEventKind, column: u16, row: u16) {
    app.handle_mouse(
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        },
        Instant::now(),
    );
}

fn drag(app: &mut App, from: u16, to: u16) {
    mouse(app, MouseEventKind::Down(MouseButton::Left), from, 10);
    mouse(app, MouseEventKind::Drag(MouseButton::Left), to, 10);
    mouse(app, MouseEventKind::Up(MouseButton::Left), to, 10);
}

/// The column where the frame drew the main pane's left border.
fn pane_left(app: &App) -> u16 {
    let mut t = Terminal::new(TestBackend::new(120, 40)).unwrap();
    t.draw(|f| ui::draw(f, app, Instant::now())).unwrap();
    let b = t.backend().buffer().clone();
    // row 0 holds two top-left corners: the sidebar's and the pane's
    (1..120)
        .find(|x| b[(*x, 0)].symbol() == "┌")
        .expect("the main pane's corner")
}

#[tokio::test]
async fn dragging_the_divider_resizes_both_panels_and_saves_the_width() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("ui.json");
    let mut app = app();
    app.ui_state_file = Some(file.clone());
    assert_eq!(app.sidebar_cols(), ui::SIDEBAR_WIDTH);
    assert_eq!(pane_left(&app), 30);
    let (rows, cols) = app.pane_size;
    assert_eq!(cols, 120 - 30 - 2);

    // press on the sidebar's border, pull right to column 44
    drag(&mut app, 29, 44);
    assert_eq!(app.sidebar_cols(), 45);
    assert_eq!(app.pane_size, (rows, 120 - 45 - 2), "the pane got the rest");
    assert_eq!(pane_left(&app), 45, "the frame follows");
    assert!(!app.sidebar_drag);
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("\"sidebar_width\": 45")
    );

    // the pane's own left border is a handle too; pull left
    drag(&mut app, 45, 19);
    assert_eq!(app.sidebar_cols(), 20);

    // limits: never under the minimum, never leaving the pane too little
    drag(&mut app, 19, 0);
    assert_eq!(app.sidebar_cols(), ui::SIDEBAR_MIN);
    drag(&mut app, ui::SIDEBAR_MIN - 1, 119);
    assert_eq!(app.sidebar_cols(), 120 - ui::MAIN_MIN);

    // a press elsewhere is not a resize
    let before = app.sidebar_cols();
    drag(&mut app, 5, 60);
    assert_eq!(app.sidebar_cols(), before);

    // the next run starts with the saved width
    let mut next = self::app();
    next.ui_state_file = Some(file);
    next.load_ui_state();
    assert_eq!(next.sidebar_cols(), before);
    assert_eq!(next.pane_size.1, 120 - before - 2);
}

#[tokio::test]
async fn keys_and_commands_move_the_divider_and_a_small_screen_cuts_a_wide_choice() {
    let mut app = app();
    let now = Instant::now();
    let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    app.handle_key(&key('>'), now);
    assert_eq!(app.sidebar_cols(), 32);
    app.handle_key(&key('<'), now);
    app.handle_key(&key('<'), now);
    assert_eq!(app.sidebar_cols(), 28);
    app.execute_command(ActionId::SidebarWider, now);
    assert_eq!(app.sidebar_cols(), 30);
    app.execute_command(ActionId::SidebarNarrower, now);
    assert_eq!(app.sidebar_cols(), 28);
    app.execute_command(ActionId::SidebarReset, now);
    assert_eq!(app.sidebar_cols(), ui::SIDEBAR_WIDTH);

    // a width chosen on a wide screen leaves the pane its minimum on a
    // narrower one, and comes back when the screen does
    drag(&mut app, 29, 79);
    assert_eq!(app.sidebar_cols(), 80);
    app.set_terminal_size(40, 90);
    assert_eq!(app.sidebar_cols(), 90 - ui::MAIN_MIN);
    assert_eq!(app.pane_size.1, ui::MAIN_MIN - 2);
    app.set_terminal_size(40, 120);
    assert_eq!(app.sidebar_cols(), 80);

    // a hidden sidebar has no divider
    app.toggle_sidebar();
    drag(&mut app, 79, 40);
    app.toggle_sidebar();
    assert_eq!(app.sidebar_cols(), 80);
}

#[tokio::test]
async fn the_library_shares_the_divider() {
    let mut app = app();
    app.execute_command(ActionId::Library, Instant::now());
    assert!(matches!(app.mode, Mode::Library(_)));
    drag(&mut app, 30, 39);
    assert_eq!(app.sidebar_cols(), 40);
    assert_eq!(pane_left(&app), 40);
}
