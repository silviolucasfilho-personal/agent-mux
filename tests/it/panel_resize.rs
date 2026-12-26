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

/// The whole frame as rows of text, and whether a cell is drawn yellow.
fn frame(app: &App) -> ratatui::buffer::Buffer {
    let mut t = Terminal::new(TestBackend::new(120, 40)).unwrap();
    t.draw(|f| ui::draw(f, app, Instant::now())).unwrap();
    t.backend().buffer().clone()
}

fn row_text(b: &ratatui::buffer::Buffer, y: u16) -> String {
    (0..120).map(|x| b[(x, y)].symbol().to_string()).collect()
}

#[tokio::test]
async fn the_divider_shows_a_grip_and_says_how_it_moves_under_the_pointer() {
    use ratatui::style::Color;
    let mut app = app();
    // the grip is always drawn at mid height, over the two borders
    let b = frame(&app);
    let mid = 39 / 2;
    assert_eq!(b[(29, mid)].symbol(), "◂");
    assert_eq!(b[(30, mid)].symbol(), "▸");
    assert_ne!(b[(29, 5)].fg, Color::Yellow, "not lit before the pointer");
    assert!(!row_text(&b, 39).contains("drag to resize"));

    // the pointer on the divider lights it and the status bar says how
    assert_eq!(app.pointer(), agent_mux::app::Pointer::Text);
    mouse(&mut app, MouseEventKind::Moved, 30, 5);
    assert!(app.sidebar_hover);
    // and the pointer takes the resize shape
    assert_eq!(app.pointer(), agent_mux::app::Pointer::Resize);
    assert_eq!(app.pointer().shape(), "col-resize");
    let b = frame(&app);
    assert_eq!(b[(29, 5)].fg, Color::Yellow);
    assert_eq!(b[(30, 5)].fg, Color::Yellow);
    let bar = row_text(&b, 39);
    assert!(bar.contains("drag to resize the sidebar"), "{bar}");

    // and off it, it is plain again
    mouse(&mut app, MouseEventKind::Moved, 60, 5);
    assert!(!app.sidebar_hover);
    assert_eq!(app.pointer(), agent_mux::app::Pointer::Text);
    assert!(!row_text(&frame(&app), 39).contains("drag to resize"));

    // while it is dragged the bar says the width
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 30, 5);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 39, 5);
    let bar = row_text(&frame(&app), 39);
    assert!(bar.contains("sidebar 40 columns"), "{bar}");
    // the shape stays for the whole drag, wherever the pointer is
    assert_eq!(app.pointer(), agent_mux::app::Pointer::Resize);
    mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 39, 5);
}

#[tokio::test]
async fn ctrl_shift_arrows_resize_with_either_focus_and_never_reach_the_session() {
    let mut app = app();
    let cs = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
    let before = app.sidebar_cols();
    app.handle_key(&KeyEvent::new(KeyCode::Right, cs), Instant::now());
    assert_eq!(app.sidebar_cols(), before + 2);
    // with the pane focused too: the key is agent-mux's, not the session's
    app.focus = agent_mux::app::Focus::Pane;
    app.handle_key(&KeyEvent::new(KeyCode::Left, cs), Instant::now());
    app.handle_key(&KeyEvent::new(KeyCode::Left, cs), Instant::now());
    assert_eq!(app.sidebar_cols(), before - 2);
    // on the Library as well
    app.focus = agent_mux::app::Focus::List;
    app.execute_command(ActionId::Library, Instant::now());
    assert!(matches!(app.mode, Mode::Library(_)));
    app.handle_key(&KeyEvent::new(KeyCode::Right, cs), Instant::now());
    assert_eq!(app.sidebar_cols(), before);
    // a hidden sidebar leaves the key alone
    app.mode = Mode::Main;
    app.toggle_sidebar();
    app.handle_key(&KeyEvent::new(KeyCode::Right, cs), Instant::now());
    app.toggle_sidebar();
    assert_eq!(app.sidebar_cols(), before);
}

/// The row where the frame drew History's top border: the second `┌` in
/// column 0.
fn history_top(app: &App) -> u16 {
    let b = frame(app);
    (1..39)
        .find(|y| b[(0, *y)].symbol() == "┌")
        .expect("History's corner")
}

#[tokio::test]
async fn the_divider_between_agents_and_history_moves_and_is_saved() {
    use agent_mux::app::Pointer;
    use ratatui::style::Color;
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("ui.json");
    let mut app = app();
    app.ui_state_file = Some(file.clone());
    // automatic: three to six rows by the past sessions, on a sidebar of 39
    let auto = app.history_height();
    assert!((3..=6).contains(&auto), "{auto}");
    let top = history_top(&app);
    assert_eq!(top, 39 - auto);
    // its grip is drawn over the two borders
    let b = frame(&app);
    assert_eq!(b[(26, top - 1)].symbol(), "▴");
    assert_eq!(b[(26, top)].symbol(), "▾");

    // the pointer on it: lit, the up-down shape, and the bar says how
    mouse(&mut app, MouseEventKind::Moved, 10, top);
    assert!(app.history_hover);
    assert_eq!(app.pointer(), Pointer::ResizeRows);
    assert_eq!(app.pointer().shape(), "row-resize");
    let b = frame(&app);
    assert_eq!(b[(10, top)].fg, Color::Yellow);
    assert!(row_text(&b, 39).contains("drag to resize History"));
    // the corner belongs to the other divider
    mouse(&mut app, MouseEventKind::Moved, 29, top);
    assert!(!app.history_hover);
    assert_eq!(app.pointer(), Pointer::Resize);

    // dragged up to row 20: History is the 19 rows from there to the bar
    mouse(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        10,
        top - 1,
    );
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 10, 20);
    assert_eq!(app.pointer(), Pointer::ResizeRows);
    assert!(row_text(&frame(&app), 39).contains("History 19 rows"));
    mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 10, 20);
    assert_eq!(history_top(&app), 20);
    assert_eq!(app.history_height(), 19);
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("\"history_rows\": 19"), "{saved}");
    assert!(saved.contains("\"sidebar_width\": 30"), "{saved}");

    // limits: the Agents list keeps five rows, History three
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 10, 20);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 10, 0);
    assert_eq!(app.history_height(), 39 - ui::AGENTS_MIN);
    mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 10, 38);
    assert_eq!(app.history_height(), ui::HISTORY_MIN);
    mouse(&mut app, MouseEventKind::Up(MouseButton::Left), 10, 38);

    // keys in the Agents list, and the commands
    app.handle_key(
        &KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE),
        Instant::now(),
    );
    assert_eq!(app.history_height(), 5);
    app.handle_key(
        &KeyEvent::new(KeyCode::Char('-'), KeyModifiers::NONE),
        Instant::now(),
    );
    assert_eq!(app.history_height(), 3);
    app.execute_command(ActionId::HistoryTaller, Instant::now());
    app.execute_command(ActionId::HistoryTaller, Instant::now());
    assert_eq!(app.history_height(), 7);

    // the next start has it
    let mut next = self::app();
    next.ui_state_file = Some(file.clone());
    next.load_ui_state();
    assert_eq!(next.history_height(), 7);

    // and the automatic height comes back
    app.execute_command(ActionId::HistoryReset, Instant::now());
    assert_eq!(app.history_height(), auto);
    assert!(
        !std::fs::read_to_string(&file)
            .unwrap()
            .contains("history_rows")
    );

    // a screen with a tree of its own has no such divider
    app.execute_command(ActionId::Library, Instant::now());
    mouse(&mut app, MouseEventKind::Moved, 10, top);
    assert!(!app.history_hover);
}
