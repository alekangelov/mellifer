# Design plan

From a design review of the app's screenshots on 2026-12-26 (five judges, one director). It goes
before `prototype.html` where they differ. Numbered items are the build order.

All sizes are px at 100% zoom. Update :root in docs/prototype.html first, then crates/ui/src/lib.rs.

FONTS (bundled, OFL)
- Inter 400, 400 italic, 500, 600 for all words.
- Inter Display 600 for text of 20px and up. GPUI 0.3 has no letter-spacing, so the tighter cut does that job.
- JetBrains Mono 400, 500, 700 for machine text only: paths, commands, code, diffs, the terminal, branch names, CC/CX marks.

TYPE SCALE (size/line, six steps, no half pixels)
- Meta 12/16: metadata, captions, status bar, group labels
- Ui 13/20: rows, tabs, menus, buttons, inputs outside the composer
- Body 14/22: explanatory paragraphs
- Read 15/24: chat prose, user messages, composer
- Title 20/26, Display 600
- Metric 28/32, Display 600
- 11px only for key caps, badge digits and CC/CX marks
- Weights: 400 default, 500 selected rows and buttons, 600 titles. No other weights in the UI.
- Mono sits 1px smaller than the sans beside it.
- Tabular figures (tnum) for money, counts and times.

COLOURS
- INK F2F2F2: titles, selected, needs you
- INK2 D0D0D0: reading text and rows
- MUTE 9A9A9A: secondary text, inactive tabs, icons
- DIM 808080: metadata and placeholders. On a hovered or selected row use MUTE instead.
- SAGE A7C9AE: working now, or finished and not yet opened. Also links and focus rings. Nothing else.
- SAGEB 1E2A21, RED E59C90, REDB 2C1A17: unchanged

PLANES
- 0: 000000. Window, rail, sidebar, chat, terminal, status bar.
- 1: fill 0D0D0D, border 202020. Composer, cards, code blocks, search field.
- 2 FLOAT: fill 161616, border 333333, 1px inner top line of white 7%, shadow 0/16/48 black 70%. Menus, palette, pickers, tooltips, toasts.
- Divider LINE 1A1A1A. Only these remain: under the top row, under the context row, right of the sidebar, left of the inspector.
- Palette scrim: black 70%.

STATES (white overlays, so they work on every plane)
- hover 6%, selected 10%, selected + hover 12%, pressed 14%
- instant, never faded
- focus ring 1.5px SAGE at 70%, keyboard only (GPUI's focus_visible)

RADII: 6 for rows, menu items and chips; 8 for buttons, tabs and fields; 12 for composer, cards, menus and palette. The main panel has none.

HEIGHTS
- top row 40, context row 34, status bar 24, page header 48
- sidebar, palette-menu and tool rows 28; palette rows 34; file rows 24
- tab 28, button 32, small button 28, icon button 28

WIDTHS: rail 48, sidebar 248, inspector 288, chat column 640 (prose 608), palette 640, context menu 220.

MOTION
- Palette: opacity 0 to 1 and 6px rise, 140ms cubic ease-out. Menus: opacity and 4px, 110ms. Closing is instant.
- Composer moves from launcher to dock: 200ms ease-out.
- Working hex: 1.2s per lap in 12 steps, one every 100ms, on the existing ensure_ticker timer.
- Hex completion fill 240ms, once.
- Reduce motion (the app setting or GPUI's cx.reduce_motion()): final state at once, a static working glyph, and the elapsed timer still counts.

## 1. Bundle the fonts and use mono only for machine text
Add static TTFs: Inter Regular, Italic, Medium, SemiBold; Inter Display SemiBold (from the official Inter release); JetBrains Mono Regular, Medium, Bold (official release). Ship both OFL licence files. Load them with include_bytes! and cx.text_system().add_fonts(vec![Cow::Borrowed(..)]) right after gpui_component::init and before all_font_names(). Add `pub const DISPLAY: &str = "Inter Display"`. Consolas and Menlo stay only as the last fallback; keep the Nerd Font fallback for terminal icons.

Then move words from mono_text to text: chat titles in the sidebar and tab, box meta ("this PC"), page crumb, feed divider lines, status bar. Mono stays for paths, commands, code, diffs, branch names, the terminal and CC/CX marks. Terminal names use Inter too; their icon says what they are.
WHERE: new crates/app/assets/fonts/; crates/app/src/main.rs main(); crates/ui/src/lib.rs SANS, MONO_WANTED, init_fonts; crates/app/src/view.rs render_sidebar, render_vbar, render_top, render_status, feed_item(System); docs/LESSONS.md line 184
CHECK: In live-chat the sidebar title "Without using…" and the tab title are in Inter, and only paths and code are monospaced. Terminal text has JetBrains Mono shapes, not Consolas. A test asserts that "Inter", "Inter Display" and "JetBrains Mono" are in all_font_names() after loading.

## 2. New tokens: six type sizes, spread greys, visible hover and press, floating plane
Apply the token block exactly.
- Add an enum T {Meta, Ui, Body, Read, Title, Metric} that text() and mono_text() take, carrying size and line height. Convert the shell, sidebar, chat, composer, palette, menus, toast and shared page helpers now. For the other pages, map the old floats inside text(): 10 to 12 becomes Meta; 12.5 to 13.5 Ui; 14 Ui in rows and Body in paragraphs; 14.5 to 16 Read; 17 to 21 Title; 24 to 30 Metric.
- Add fn interactive(d, selected): hover white 6%, selected 10%, selected+hover 12%, .active() 14%. Replace every bg(c(HOVER)) and hover/selected bg(c(HI)) with it or its colours.
- Add fn float(): plane 2 fill, border, inner top line and shadow.
- button(): 32 high, Ui 500, radius 8. button_sm(): 28 high. Primary: rest F2F2F2, hover FFFFFF, pressed CFCFCF. Default: hover adds the 6% overlay and border 3A3A3A.
- kbd(): Inter 11/500 DIM, 18 high, no fill, 1px 282828 border, radius 4.
- MUTE icons lift to INK on hover.
WHERE: docs/prototype.html :root; crates/ui/src/lib.rs mod color, text(), mono_text(), button(), button_sm(), kbd(), new interactive() and float(); crates/app/src/view.rs, inspect.rs, overlay.rs, context.rs, composer_ui.rs, pages/mod.rs
CHECK: Hover a sidebar row and a menu row: both are clearly lighter than their background (about 0F0F0F on black, about 242424 on a menu). Holding the mouse down lightens further. Menus and the palette are visibly lighter than the page. A search for bg(c(HOVER)) finds nothing.

## 3. One 40px top row and one 34px context row, no floating card
Merge the title bar and the 52px tab bar into one 40px row across the window, drawn on every page: logo 18px centred over the 48px rail; search field over the sidebar (28 high, radius 8, plane 1, 13px icon, "Search or run", Ctrl K cap at the right); tabs starting at the main panel's left edge; a drag area of at least 80px, keeping WindowControlArea::Drag; window buttons 46x40. Delete the word Mellifer from it. On macOS leave 76px free at the left for the traffic lights.

Main panel: margin 0, radius 0, no outer border. Settings loses its card and 8px margin too. Delete the rail's right border and the status bar's top border.

Context row, session page only, 34 high, 16px side padding. Left: project name Ui 500 INK2, then cost Meta DIM ("$0.26"). Show the machine name only if the session is on another box. The full path is the tooltip; a click copies it and shows "Copied". Right: Conversation, Terminal, Browser, History (and Editor when files are open) as Ui 500, gap 16, with a 2px INK underline on the row's bottom line; then the inspector toggle (item 11). For a terminal hide these views; show Browser only when inspect::ports_in_view isn't empty, and otherwise keep it in the tab's right-click menu.
WHERE: crates/app/src/shell.rs title_bar, TITLE_BAR_H (accept the row's children); crates/app/src/view.rs Render::render, render_main, render_vbar, render_top, render_rail, render_status; crates/app/src/live.rs project_view (split subtitle into project, path, cost, remote)
CHECK: At 100% zoom the first content pixel is at about y=74 instead of 142. There is no rounded outline around the main panel, the word Mellifer is not in the top row, and C:\Users\… is not visible above a chat. Dragging the empty part of the row moves the window and double click maximises.

## 4. Sidebar: names first
248 wide, side padding 8, top padding 8. Delete the "Mellifer" heading row and the 53px of search (now in the top row). First row: "New chat", 28 high, plus icon 13, Ui 500 INK, Ctrl N cap at the right; tooltip "In shop". Then 8px, then the "N need you" card only when needed, then the tree.

Hide the "Boxes" label while there is only one box. All rows 28 high, radius 6.
- Box: chevron 12, name Ui 600 INK, meta Meta DIM. Drop the sage square; an offline box says "offline" in RED.
- Project: chevron 12 that folds it (keep the state in MainView.folded under a "project:<id>" key), name Ui 500 INK2, indent 20, 8px space above every project but the first. A folded project shows its session count and its needs-you hex.
- Session: indent 32; a 16px leading slot with "CC" or "CX" in mono 11/600 MUTE without a background, or the terminal icon 13; then the title in Ui 400 INK2, selected 500 INK. No word "claude" or "codex" at the right. A 14px trailing slot appears only for a real state (item 8). Tooltip: full title and agent name.

The three-dot button takes no width at rest. On row hover or while its menu is open it is placed absolutely at the right edge over a 24px gradient into the row colour. A project's plus appears the same way and starts a chat there at once with the last used agent; the other choices are in its right-click menu. The box plus becomes a folder icon, tooltip "Open a folder".
WHERE: crates/app/src/view.rs render_sidebar; crates/app/src/projects.rs project_menu, session_menu; crates/app/src/inspect.rs row_menu; crates/app/src/live.rs SessionRow building around line 893 and crates/app/src/model.rs SessionRow (add the agent kind)
CHECK: The first project row starts about 44px under the top row (it was about 230px down). Chat titles show roughly 28 characters instead of 13. With the mouse elsewhere, at most one plus is visible in the sidebar, on the New chat row.

## 5. Hide crew UI until there is a crew
Condition: live and no_crews(), or the fleet hasn't loaded yet, so icons don't flash.

Rail: 48 wide, buttons 34x34, radius 8, icons 17, gap 4. Selected = white 10% and INK; delete the 3px white bar. Without crews show Chats, Boxes, Usage, then a 20px wide LINE divider, then Crews (team icon). Settings alone at the bottom: remove the keyboard icon and the avatar (? and Settings still open the shortcuts). With a crew, all nine pages return.

The Session/Project/Goal/Swarm control is drawn only when model.cur_crew() is Some or in demo, as plain Ui text tabs at the left of the context row, without the bordered box. "V" does nothing without a crew.

Without crews, the Tasks, Review, Ship, Team, Access and Audit routes all open one Crews page: left-aligned 560px column, 96 from the top. Title 20: "Give a repo a goal and let several agents work on it". Three numbered Body lines in MUTE: "Pick a folder that is a git repo", "Write the goal. A lead agent splits it into tasks", "Review the result and open a pull request". Primary button "Set up a crew", ghost button "Just chat". Rename "Connect a crew" to "Set up a crew" everywhere and fill the form with the selected project's folder.

Rail tooltips open to the right of the icon, 8px away and vertically centred, with the shortcut in them ("Usage  G U"). Hide them on mouse down.
WHERE: crates/app/src/view.rs render_rail, render_vbar, rail_name, tip, no_crews, first_crew_button, on_key "v"; crates/app/src/pages/mod.rs Page::RAIL, AGENT_VIEWS, render; new crates/app/src/pages/crews.rs; crates/app/src/forms.rs new crew form
CHECK: With no crews the rail has five icons and nothing says Swarm or Goal. G I, G R and G S all show the same Crews page with one white button. No tooltip covers a sidebar row. --demo still shows nine icons and the four views.

## 6. Message box with a real Send and Stop
Box: 640 wide, plane 1, radius 12, inner padding 12 top, 16 sides, 10 bottom, text Read 15/24, 16px above the status bar. Focused: border 5A5A5A plus a 3px outer ring of white 5%.

Bottom row: the model and mode buttons lose their borders and fills (28 high, Ui, MUTE, hover overlay, INK on hover). agent_chip becomes the plain CC/CX mark without the brown square. Plan keeps SAGEB with sage text. Attach stays.

At the far right, one 28x28 button, radius 8:
- empty: fill 171717, arrow-up 14 in 5A5A5A, not clickable
- text or files: fill F2F2F2, black arrow; hover FFFFFF, pressed CFCFCF
- working and empty: fill F2F2F2 with a 9px black square, radius 2; calls stop_chat; tooltip "Stop  Esc"
- working with text: arrow again, queues the message; tooltip "Send next. Ctrl+Enter stops and sends now"
- stopping: dimmed and disabled at once, no "Stopping" toast

Delete the text "Enter to send". Show a hint only while working with text typed: "Enter queues · Ctrl+Enter interrupts", Meta DIM. Esc stops the answer when the box is focused and empty, the chat is working and no picker is open. Remove the chat's Stop from the header; crew runs keep theirs.
WHERE: crates/app/src/view.rs render_composer, run_controls (chat-stop), agent_chip, on_key "escape"; crates/app/src/composer_ui.rs composer_chat_buttons; crates/app/src/composer.rs stop_chat, key_escape
CHECK: There is a button at the right end of the box in every screenshot: grey when empty, white with an arrow when there is text, white with a black square while working. No brown CC square. No "Enter to send".

## 7. Chat that reads well
One 640 column, centred, shrinking with 24px side margins. Prose and dividers are inset 16 on each side, so prose is 608 wide and starts on the same x as the composer text. Prose Read 15/24 INK2, strong text 600 INK, paragraph gap 12. Headings: h1 20 Display 600, h2 17/600, h3 15/600 INK, h4 13/600 MUTE. Inline code mono 13 with plane 1 fill and border 202020.

Replace the column's fixed gap of 14 with spacing by pair: before a user message 36, user to first reply 18, prose to tool 12, tool to tool 2, tool to prose 14.

Tool row: 28 high, no fill, radius 6, hover overlay instead of opacity. 14px state icon, name Ui 500 INK2, target mono 12 MUTE cut with an ellipsis, meta Meta DIM at the right. A failed row keeps the red mark and red meta.

User message: plane 1 fill 171717, radius 12, max width 480, padding 10/14.

End of turn: no full-width rules. A left-aligned Meta DIM line, "$0.15", or "You stopped this answer · $0.15" for aborted_streaming, followed by two small ghost buttons: "Continue" (sends "Continue where you stopped.") and "Edit my message" (puts the last user message back through restore(), unsent). Other reasons get a plain sentence such as "Hit the turn limit", with the raw code in the tooltip. Drop the turn count.

When the user has scrolled up more than 60px, show a pill centred 12px above the composer: 28 high, float() plane, chevron-down 12 and "Latest", or "New output" with a sage dot if text arrived since. A click scrolls to the end.
WHERE: crates/app/src/view.rs render_conversation, feed_item, apply(); crates/app/src/markdown.rs view(), style(); crates/app/src/live.rs read_events "result" arm and turn/completed arm; crates/app/src/model.rs FeedItem (an End item with reason and cost instead of a formatted System string)
CHECK: Draw a vertical line at the first letter of the prose: it meets the first letter of "Message Claude". A full line holds about 85 characters instead of 95. Tool rows have no grey slabs. A new user message has clearly more space above it than between paragraphs. The raw word aborted_streaming appears nowhere.

## 8. The living hex: the interface shows that an agent is working
Replace dot() with a pointy-top hex drawn with PathBuilder: 10px in a 14px box. Move hex_path from swarm.rs to crates/ui.
- Working: outline 2E3B31 1.5px with a SAGE run two sides long travelling round it, 1.2s per lap in 12 steps
- Needs you: solid INK with a second outline at 14px, INK 35%
- Failed: solid RED
- Finished but not opened since: solid SAGE (kept in memory: a session that went from working to idle while not selected)
- Idle: nothing in the sidebar and tabs

Motion runs on ensure_ticker: let pages::frame_interval return 100ms in live mode while any visible session is working and the window is active, otherwise None. Reduce motion: a static hex with its left half filled.

Truthful tools: FeedItem::Tool gets a state Running, Ok or Failed. Claude tool_use starts as Running and changes when its tool_result arrives; if the turn ends without one, show a neutral grey "stopped". Running shows the working hex at 14px instead of the check.

Replace the "Claude is working…" divider with a 28px row at the end of the feed: working hex, then the real activity in Ui INK2 ("Read cart.py", "Bash cargo test", or "Working" when no tool is open), then the elapsed time since the last user message's event time, "0:14", Meta DIM with tabular figures. Codex reports a command only when it completes, so show "Working" there. Never invent an activity.
WHERE: crates/ui/src/lib.rs dot(), hex_path; crates/app/src/pages/swarm.rs hex_path; crates/app/src/pages/mod.rs frame_interval, tick; crates/app/src/model.rs FeedItem; crates/app/src/live.rs around lines 981 and 1455, codex_item; crates/app/src/view.rs feed_item, render_sidebar, render_vbar
CHECK: Two screenshots 300ms apart during an answer show the sage run on a different side of the hex in the sidebar, tab and feed, and the timer counting. Finished chats have no sage ring. A tool that is still running has no check mark. With no agent working, the app uses no CPU for animation.

## 9. New chat becomes a launcher, with the comb
For a project with no chat selected, draw the composer inside the centred column with its top at 42% of the pane height, already focused. Remove the docked one, the "Type below" paragraph and the lone New terminal button.

From top to bottom, centred on the 640 column:
- THE COMB, 20px above the name: up to 19 pointy-top cells (centre plus two rings), radius 15, gap 4. Each real chat or terminal of the project fills one cell from the centre out, most recently updated first: fill 141414, outline 333333, the CC/CX mark or terminal icon at 10px in MUTE. Working, needs-you and failed cells use the hex colours from item 8. The remaining cells are 1px 1C1C1C outlines and aren't clickable. Hover: outline 5A5A5A, and the path line below shows that chat's title. Click opens it. Entry once per opening: from the centre out, opacity only, 160ms with a 15ms stagger. Reduce motion: no entry.
- Project name, 20 Display 600 INK; path under it in mono 12 DIM with the home folder as ~.
- 20px, then the composer. Under it one Meta DIM line: "Edit: can change files in shop" or "Plan: reads only, changes nothing".
- 16px, then up to three recent chats as 28px rows (mark, title, relative time from updated_at in Meta DIM), then a quiet "New terminal" row with its key cap.

On first send the composer moves to its docked place in 200ms ease-out; with Reduce motion it jumps. The "Open a folder to start" screen uses the same layout with an empty comb and one primary button. No canned prompts.
WHERE: crates/app/src/view.rs render_conversation (the cur_project (p, None) and nothing_yet branches), render_composer; crates/app/src/projects.rs blank_chat, start_chat; hit testing as in crates/app/src/pages/swarm.rs
CHECK: In live-new-chat the message box is in the middle of the pane with the cursor in it, and nothing sits at the bottom but the status bar. For "shop", exactly three comb cells are filled (one terminal, two chats) and the other 16 are faint outlines.

## 10. Terminal density
FONT_SIZE 13, LINE_H 18, PAD_X 16, PAD_Y 12, with the bundled JetBrains Mono. Round the line height and cell width to whole device pixels after zoom and display scale, and use that same rounded value for painting, resizing, cell_at and the wheel, or selection will drift. Bold uses weight 700. Turn ligatures off with FontFeatures::disable_ligatures(). Draw the Powerline separators U+E0B0, E0B2, E0B8, E0BA, E0BC and E0BE as filled triangles of exactly one cell in the cell's foreground colour instead of font glyphs. Leave other box-drawing characters to the font; at this line height they should join.
WHERE: crates/app/src/term.rs FONT_SIZE, LINE_H, PAD_X, PAD_Y, mono_font, cell_at, wheel, paint_grid; the .term rule in docs/prototype.html
CHECK: In live-terminal the slanted prompt ends are exactly as tall as the grey segment. A full-height terminal shows about a third more rows. Selecting text by dragging still marks the characters under the mouse, also at 90% and 125% zoom, and a box drawn by a full-screen program has no gaps.

## 11. Inspector closed until wanted
Closed by default for project chats and never shown on the launcher. Demo and crews keep it open. Remember open or closed in the saved app settings. Toggle: a 28x28 button at the far right of the context row (new icon panel-right.svg, 15px, INK when open) with the number of changed files beside it in Meta when it isn't zero; also Ctrl+Shift+E.

Open: 288 wide. Replace the six icons with 34px high text tabs in Ui 500: Files, Changes 1, Info. Add Agents, Tasks and Connections only when they have content. Remove the separate "Files shop" heading. File rows 24 high, Ui, first row 8px below the tabs. In windows narrower than 1100px it lies over the chat instead of squeezing it.
WHERE: crates/app/src/view.rs render_main, render_inspector, IRAIL; crates/app/src/inspect.rs NAMES, badge, panel; crates/app/src/pages/settings.rs Saved; new crates/app/assets/icons/panel-right.svg, also listed in ICONS in main.rs
CHECK: live-chat opens with the chat centred across the whole area right of the sidebar. The toggle at the top right shows "1" for shop. Pressed, the panel shows the words Files, Changes 1, Info and no icon strip.

## 12. Palette that knows your chats
640 wide, top at 14% of the window height, float() plane, radius 12, scrim black 70%. Input 48 high, Read 15, search icon 15. Rows 34 high, radius 6, Ui 13 INK2; the selected one is INK 500 on white 10%. A 20px icon column on every row: page icon, CC/CX, or terminal. After a chat's title its project in Meta DIM; keys at the right as caps. Group labels Meta 500 DIM. List height exactly 12 rows (408) with a 24px fade at the bottom when there is more.

Order with an empty query: "Next session that needs you" only if need_count > 0; Recent (up to 6 chats and terminals by updated_at, without the current one); Start (New Claude chat in shop, New Codex chat in shop, New terminal in shop, Open a folder); Go to (only pages the rail shows); Actions. Crew actions only with a crew. The first row is selected, so Ctrl+K, Enter returns to the last chat.

Filter: split the query into words; every word must match the label, project, agent or hidden keywords (shell, folder, delete). Rank by title prefix, then word start, then any position, then recency. Matched letters INK 600. Selection returns to the first row on every change. No match: one row, "Ask Claude in shop: '<query>'", which opens a new chat with the text in the box, unsent.

One highlight only: moving the mouse sets palette_sel; remove the separate hover fill. Add PageUp/PageDown and Home/End.
WHERE: crates/app/src/overlay.rs Item, items, filter, child_index, palette, scrim, and its tests; crates/app/src/view.rs palette_items, open_palette, on_key palette branch
CHECK: With 0 need you, the first group is Recent and lists real chats with their project. No row is sliced through its letters. Typing "shop term" finds the terminal in shop. Two rows are never lit at once.

## 13. Menus with structure, and deleting you can undo
Menus: context::Item gets icon, keys, danger and a separator flag; inspect::floating draws them for right-click menus and dropdowns. Rows 28 high, Ui, INK2, INK on hover, 14px MUTE icon, keys Meta DIM at the right, 220 wide, padding 4, radius 12, separators 1px 2A2A2A with 4px above and below. Danger rows: INK2 at rest, RED text on REDB when highlighted, always last after a separator. Project menu groups: Open, New Claude chat, New Codex chat, New terminal | Copy path, Show in Explorer | Remove from the list. Print only shortcuts that are really bound. Up/Down wrap, Enter runs, Esc closes; mouse and keys share one highlight. The row the menu belongs to stays lit while it is open.

Deleting: today "Delete chat" erases the history at once. Instead hide the row, select the next chat (else the previous, else the project) and show the toast Deleted "<title>" with Undo. Send SESSION_REMOVE only after 7 seconds, on its own timer: a newer toast must not cancel or lose it, and a second delete commits the first. Undo unhides the row. If the app is quit in between, the chat comes back, which is the safe way to fail. A working chat is stopped first. Terminals use the same path, so the shell keeps running until the 7 seconds are over; don't drop its pane before that. Removing a project with chats is now allowed the same way: Removed shop and its 3 chats, folder untouched, Undo. If one of its chats is working, say "Stop its chats first".
WHERE: crates/app/src/context.rs Item, render, project, session, general; crates/app/src/inspect.rs floating, row_menu; crates/app/src/view.rs on_key; crates/app/src/projects.rs remove_session, remove_project; crates/app/src/toast.rs push_undo
CHECK: live-menu shows icons, two separators and "Remove from the list" alone at the bottom, with shop still lit behind it. Delete a chat: it disappears, a toast with Undo appears, and Undo brings it back with its history. Trigger another toast in between: the delete still happens after 7 seconds.

## 14. Real tabs, no black flash when switching
MainView keeps open_tabs: Vec<String> of session keys, saved with the app settings. Opening a sidebar row focuses its tab or adds one at the end. Tab: 28 high, radius 8, 96 to 200 wide, Ui 13, CC/CX mark or terminal icon at the left, title with an ellipsis, trailing hex only for a real state. Selected = white 10%, INK, 500; others MUTE. The x shows on hover and on the selected tab. x and middle click close only the tab and select its right neighbour, else the left one: the chat stays in the sidebar and a terminal keeps running (tooltip "Close tab. It stays in the sidebar"). Tabs of deleted sessions disappear. When they no longer fit, the strip scrolls sideways and keeps the selected tab in view. The plus starts a new chat in the current project instead of opening the palette. Tabs stay visible on Boxes, Usage and Settings; clicking one returns to that chat. Drag to reorder is not part of this item.

No flash: select() clears session, tree and files, so the pane goes black until the backend answers. Keep the last SessionView, tree and scroll offset for the 12 most recent keys, draw those in the same frame, and replace them when fresh data arrives. Always use the cached data of the new key, never the old session's, because the Terminal tab opens the folder it names. Without a cache leave the pane empty; no skeletons.
WHERE: crates/app/src/view.rs render_vbar, back_to, select, apply, open_row; crates/app/src/context.rs session() "Close tab"; crates/app/src/pages/settings.rs Saved
CHECK: Open two chats and a terminal: three tabs with different titles in the top row, one highlighted. Closing one leaves its sidebar row. After a restart the tabs are back. Clicking between two chats you already opened never shows an empty pane.

## 15. Keyboard that works while you type
Handle these in a capture-phase key handler next to on_zoom_key, so text boxes and terminals don't take them first.

Everywhere, also in a terminal: Ctrl+Tab and Ctrl+Shift+Tab next and previous tab; Ctrl+1 to 9 go to tab N; Ctrl+Shift+N new chat here; Ctrl+Shift+T new terminal here; Ctrl+Shift+W close tab; Ctrl+Shift+P palette; Ctrl+Shift+B sidebar; Ctrl+Shift+E inspector.

When no terminal has focus also: Ctrl+N new chat, Ctrl+W close tab, Ctrl+K palette, Ctrl+B sidebar, Ctrl+L focus the message box. In a terminal these five belong to the shell. Ignore anything with Alt, because Ctrl+Alt is AltGr. If a file is open in the editor, its own keys win. On macOS use Cmd for Ctrl, except Ctrl+Tab.

Add focus_visible rings (1.5px SAGE 70%) to rows, tabs and buttons. Show the keys in tooltips, menus and the palette. Rewrite the ? sheet with "Chats and terminals" first; hide its crew groups while there are no crews. Update the shortcuts page in Settings to the same list.
WHERE: crates/app/src/view.rs on_zoom_key, on_key; crates/app/src/term.rs TermPane::key; crates/app/src/tabs.rs terminal key handler near line 518; crates/app/src/overlay.rs help; crates/app/src/pages/settings.rs shortcuts
CHECK: With the cursor in the message box, Ctrl+N opens the launcher. In a terminal, Ctrl+K still cuts the line, Ctrl+Shift+P opens the palette and Ctrl+Tab changes tab. The ? sheet opens with Chats and terminals.

## 16. Honest status bar, Usage, Boxes and Settings
usd() in both copies: any value with abs() < 0.005 prints "$0.00", and negatives print "-$1.20"; add a test for -0.0.

Status bar: 24 high, Meta DIM Inter. Omit every zero. "2 working" with a working hex, "1 needs you" in INK 500 (click = next), "$0.56 today" always. Hide "1 box online" while this PC is the only box. If the daemon is gone show "Mellifer's background service isn't running" in RED; a click retries. The version moves to Settings.

Page header, all pages: 48 high, title 15/600, subtitle Ui DIM, small buttons, 24px side padding. Never draw a tile row when all its values are zero. Only one white button per screen.

Usage without crews: "$0.56" as Metric with "Today" under it, then a table of real chats: title, project, agent, cost, sorted by Session.cost_usd, headed "All time". For Codex print "not reported". No crew card or button. pages::empty(): title 20 Display, Body MUTE, max width 340, block at 38% of the height.

Boxes without other machines: this PC as one card, the line "Add a machine you can ssh into, or rent one", and the two buttons once, in the header, with Connect your own as the white one. Remove the four tiles, the crew button and "No boxes yet".

Settings, Getting started: "Open a folder", "Send a first message", "Open a terminal", "Try the other agent", worked out from real projects and sessions; hidden when all four are done. Replace "melliferd" with "Mellifer's background service" in visible text outside Settings.
WHERE: crates/core/src/lib.rs usd; crates/app/src/pages/mod.rs usd, empty, kpis; crates/app/src/pages/usage.rs live_tiles, live_main; crates/app/src/pages/boxes.rs; crates/app/src/pages/settings.rs live_start, getting_started; crates/app/src/view.rs render_status and the connection texts in render_conversation
CHECK: live-usage has no "$-0.00" and lists the three chats with their cost. live-boxes has two buttons, not five. The status bar of an idle app reads only "$0.56 today". Settings no longer says 0/4 to someone with three chats and a terminal.

DROPPED: Dropped, and why:
- Chat titles inside large hexes: unreadable at 11px, and they repeat the sidebar. The comb survives as a small clickable cluster on the launcher.
- Redrawing all 18 icons, a second small logo, and a tray icon tinted while working: nice, but a day of drawing with little effect once the rail drops from 13 items to 5. Do it later.
- A vertical spine with nodes through every turn: more lines in an app that has too many.
- Prose at 600 or 720, and code blocks that break out wider: they would need the markdown view split up. One 640 column is enough.
- Sliding markers in the rail and tabs, page fades, skeleton bars and eased auto-scroll: motion without information. Motion is kept for working agents, opening the palette and menus, and the launcher.
- Sage Send button and sage focus border: they would dilute the one meaning of sage.
- A draggable sidebar and inspector, tab reordering by dragging, and reopening closed tabs: worth having after this list, and tab reordering first.
- Moving Team, Access and Audit into Settings: unnecessary once they are hidden without a crew.
- Alt+1 to 9: programs in the terminal use Alt. Ctrl+1 to 9 does the job.
- Confirm dialogs for closing a terminal or removing a project: the 7-second Undo covers both without interrupting.
- Fixing aborted_streaming and the default zoom: both are already in the code.
- Custom shapes for all box-drawing characters: only the Powerline ends look broken in the screenshot. Check again after the font and line-height change.