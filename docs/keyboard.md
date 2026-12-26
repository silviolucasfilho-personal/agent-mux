# Keyboard

agent-mux uses one command registry (`src/keymap.rs`) for the Commands menu, availability checks and shared hints. Ordinary keys in a session pane go to the coding harness; application screens use the controls below.

## Commands and focus

**F1 opens Commands on every screen**, including inside a text field or search. Type to filter commands, use arrows to choose, Enter to execute and Esc to close. The underlying screen, text and selection remain intact. Commands are listed under themed section headers — Navigation, Sessions, Screens, Tracing & Langfuse, Items & editing, Skills filters and App. The theme is data on each action in the registry, so a new command must choose one. Headers are signposts, not choices: arrows and Enter move through commands only, and while you type, matches stay under their headers and sections with no match disappear; a query that matches nothing shows “No matching commands” and offers nothing to run. Each command shows its shortcut at the right: one observed by **Test shortcuts**, else the function key or this platform's chord (`⌘` on macOS, `Ctrl+Shift` elsewhere) in grey until a test confirms it reaches agent-mux, else the screen's plain key (`n`, `e`, …). Disabled commands explain why they cannot run and still show their key. Help is available from Commands, the help chord, or `?` outside text fields. It keeps its three intro lines on top and scrolls the same themed sections as Commands; because it is a reader rather than a picker, a section header may scroll under the cursor.

The persistent footer provides clickable Commands, Focus Agents and Return to session controls when space and availability permit. Its text says where the keyboard goes, and the focused pane has a distinct border. At narrow widths Commands and focus take priority over other hints.

| Action | Behavior |
| --- | --- |
| Focus Agents | Reveal the sidebar and focus the Agents list; repeating it never hides the list. |
| Return to session | Return to the session from which the app screen was opened, falling back to the selected session if the original is gone. |
| Show/hide sidebar | Change layout on Main or the Trace Browser; it does not leave an editor. Hiding the focused sidebar transfers focus to the pane. |
| Sidebar wider / Sidebar narrower / Reset sidebar width | Move the divider between the sidebar and the main pane by two columns, or back to the default 30. Also `Ctrl+Shift+←/→` anywhere, `>` and `<` in the Agents list, and a drag of the divider with the mouse. See "Resizing the panels". |
| History taller / History shorter / Reset History height | Move the divider between the Agents list and History by two rows, or back to the automatic height. Also `+` and `-` in the Agents list, and a drag of that divider. See "Resizing the panels". |
| F2 | Legacy list/pane focus toggle on Main, separate from sidebar visibility. |

Leaving an editor with unsaved changes through Commands asks before discarding. `y` continues; `n` or Esc keeps the editor. Enter does not discard changes.

Selecting a harness renders its session list immediately. Recap facts load in the background with a “Loading recap…” message, once each time the harness is selected (and again when its sessions change), not on a timer while it stays selected; a reload keeps the previous facts on screen, and results from a different harness or session list are discarded.

## Shortcut reliability

The terminal may intercept a key or collapse its modifiers. Protocol support alone does not establish that a particular binding reaches agent-mux. **Test shortcuts** in Commands observes the actual delivered events without executing actions. Space skips a probe; Esc cancels. Verified preferences last for the current app session. Help lists candidate aliases separately from observed bindings. Essential actions remain accessible through F1 and the menu even without modifier reporting.

| Action | Candidate aliases |
| --- | --- |
| Commands | F1, Command+P, Ctrl+Shift+P |
| Focus Agents | Command+L, Ctrl+Shift+L |
| Return to session | Command+Enter, Ctrl+Shift+Enter |
| Sidebar | Command+B, Ctrl+Shift+B |
| Help | Command+/, Ctrl+Shift+/ |
| Traces | F3, Command+I, Ctrl+Shift+I |
| Previous / next session | Command+Up / Down, Ctrl+Shift+Up / Down |
| Quit | F10, Ctrl+Shift+Q |

**Close all sessions** (`Q` in the Agents list, or F1 → Commands) kills every session in the Agents list, whatever its harness, after a `y` on the confirmation. An exited session leaves the list at once; a live one leaves once its exit is recorded, so its trace, loop or workflow run finishes the normal way, and none of them is restored at the next start.

**Restart agent-mux** (F1 → Commands) shuts down as Quit does (sessions saved, then stopped, traces flushed) and runs the same binary again with the same arguments in the same terminal, which restores the sessions. Since it starts the file at the launched path, it is how a build installed with `cargo install` takes over. With live sessions it asks first (`y`/`n`).

`agent-mux keys` is the raw terminal event diagnostic. F1 now opens Commands instead of opening Help directly. Existing Command+E / Ctrl+Shift+E and F2 retain their Main focus-toggle meaning.

## Application screens

| Key | Meaning |
| --- | --- |
| Up / Down | Move selection or scroll the focused reader. |
| Tab / Shift+Tab | Next / previous field or pane. |
| Enter | Open the selected item or begin editing a field. |
| Esc | Cancel the innermost interaction, then back one level. |
| n / e / d | New / Edit / Delete or dismiss, where supported. |
| r / x | Run or resume / Stop. |
| s | Save; it never sets a trace verdict. Use Change verdict in Commands. |
| Ctrl+R / R | Reload / Restore built-in. |
| Ctrl+O | Open in the configured external editor. |
| 1–9 | Select a visibly numbered tab. They no longer silently select sessions on Main. |
| g / G | Top / bottom where supported. |
| Ctrl+D / Ctrl+U | Page down / up outside text fields. |
| ? | Help outside text fields. |

`i` on a session's row in the Agents list opens its run screen (`docs/agents.md`): who runs it, its terminal, its trace and its changes; `i` or `Esc` returns.

The Agents list holds harness profiles and the plain sessions started on them. Definitions live in the Library: `o` in the list (or F1 → Open library) opens it, with a flows / skills / personas / scheduled tree on the left and the selected row in the main pane on the right, as on the Swarm screen. A session a skill or a persona launched is a row under its item there, and is not in the Agents list (`[agents] show_library = true` lists it in both); a flow's run in flight is a row under its flow.

In the Library:

| Key | On an item | On a session's row |
|---|---|---|
| `Enter` | the harness picker: every harness with its Ready / Degraded / Blocked verdict | its terminal takes the keyboard; Focus Agents (`⌘L` / `Ctrl+Shift+L`) returns to the tree |
| `r` | the same picker | another session of its item |
| `e` | edits the item | edits its item |
| `x` | — | stops the session (asks first) |
| `d` | removes a scheduled agent | removes an ended session's row |
| `i` | goes to its first session's row | the session's run screen |
| `1`–`4` | the item's tabs | — |

`n` starts a new item in the section under the cursor, `/` filters (letters are text while it is open; `Enter` keeps the filter, `Esc` clears it), `←` goes to the row's parent and `→` to its first session, `Enter` on a heading folds its section, `Ctrl+R` reloads, and `Esc`, `q` or `o` return to the Agents list. A dialog or an editor opened from the Library returns to the Library when it closes, and a session it starts is shown there. A scheduled row takes its loop verbs: `r` run now, `p` pause or resume, `e` edit, `d` remove. A click selects a row or gives a session's terminal the keyboard; the wheel scrolls what it is over.

On the Run screen (a flow's run, `docs/workflows.md`) and the Swarm screen, the tree takes `Left` / `Right` to fold and open a row and `o` to pick another run or swarm; on the Run screen `x` stops the run on its row and one session on a session's row, asking first.

`q` remains a Back alias outside text fields and a legacy Quit alias in Main's list. Context-specific actions remain reachable through Commands; unavailable actions cannot run against a stale selection.

## Text and sessions

Letters remain literal while editing. Enter finishes a single-line field; in multiline instruction/task editors it inserts a newline. Ctrl+J remains a newline alias. Ctrl+S saves an enclosing editor, including an in-progress field. Esc ends or cancels field editing before leaving the editor; field hints show which applies. Existing cursor, word deletion, clipboard and external-editor controls remain available.

Compose task and argument fields use Enter for a newline and Ctrl+S or Ctrl+Enter (or Submit dialog in Commands) to submit. Ctrl+Enter needs a terminal that reports modified keys (the kitty keyboard protocol); elsewhere it arrives as a plain Enter, so Ctrl+S is the one that always works. Destructive confirmations require `y`; Enter does not approve them.

With session focus, ordinary characters, Ctrl letters, Alt, Esc, Tab and Enter go to the harness. Only recognized application chords and the explicit session scroll controls are intercepted. Host copy/paste shortcuts continue to use the terminal's clipboard path; when the terminal has no selection of its own and hands `⌘C` over (Ghostty does under the kitty protocol), agent-mux copies its own selection, and no `⌘` letter is ever typed into the session as the bare letter. Application editors never scroll a background session in response to their navigation keys.

## Resizing the panels

The divider between the sidebar (the Agents list, or the tree that takes its place on the Library, Swarm and run screens) and the main pane can be moved:

- **Mouse:** press on the divider (the sidebar's right border or the pane's left border) and drag. The session's terminal is resized as you drag. The divider carries a grip, `◂▸`, at mid height; under the pointer it lights up, the pointer becomes the left-right resize arrows (OSC 22 `col-resize`, in terminals that change the pointer's shape: Ghostty, kitty, WezTerm, foot) and the status bar says how to move it, and during a drag the bar shows the width.
- **Keys:** `Ctrl+Shift+←` and `Ctrl+Shift+→` (`⌃⇧←` / `⌃⇧→` on macOS) on every screen that shows the sidebar, two columns at a time. They work while you type in a session and are never forwarded to it. `>` and `<` do the same in the Agents list. The chord needs a terminal that reports modifiers (the kitty keyboard protocol); elsewhere use the mouse or the commands.
- **Commands:** F1 → **Sidebar wider**, **Sidebar narrower**, **Reset sidebar width**; these work on every screen that shows the sidebar.

The divider between the Agents list and History, inside the sidebar, moves the same way on the screens that show both (Agents, and the Trace Browser with its sidebar):

- **Mouse:** drag the line between the two (the Agents list's bottom border or History's top border). It carries a grip, `▴▾`, near its right end; under the pointer it lights up, the pointer becomes the up-down resize arrows (`row-resize`) and the status bar says how to move it.
- **Keys:** `+` (or `=`) and `-` in the Agents list, two rows at a time.
- **Commands:** F1 → **History taller**, **History shorter**, **Reset History height** (back to the automatic height: up to six rows, by how many past sessions there are).

History keeps at least 3 rows and leaves the Agents list 5; the chosen height is kept in the same file.

The sidebar is never narrower than 16 columns and always leaves the main pane 24. One width is shared by every screen and kept between runs in `~/.agent-mux/ui.json` (`$AGENT_MUX_UI_STATE_FILE`). A width chosen on a wide terminal is cut on a narrower one and comes back when the terminal is wide again.
