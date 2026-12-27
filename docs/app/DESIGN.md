# Galley kit

A galley is a typeset column before page layout: type first, columns, nothing else.

Type is the interface. Content over chrome. Flat and square. Nothing without a job.

These are the design rules for the native pxui app. Use the [state registry](STATES.md) for visible states and labels.

## Laws
1. One header per screen.
2. Keep the desktop frame free of toolbars and rails. A phone shows the list or the page, with no tab bar.
3. No boxes. Fills: the lime slab, fields, menus. The composer is a rule with no fill. 2px edges: fields in focus, secondary buttons, floating things.
4. At most one lime region, and none when nothing needs you.
5. No icon beside a word, none without one (send, stop and ⋯ excepted).
6. At most 7 choices per group.
7. Nothing empty, dead or disabled: hide it.
8. Say it once.
9. Content is at least 85% of a chat.
10. 44px touch targets (28px controls on desktop), 4.5:1 text, one left edge.

## Theme

The Galley tokens and bundled Source Sans 3 font are configured in
[theme.rs](../../rustlibs/app_ui/src/theme.rs). Use the pxui theme for panel, ink,
muted text, fields, focus and pressed states. Keep
corners square and reserve lime for Needs you. Render code in monospace and use
relative font and layout sizes from the shared kit.

Use [icon.svg](../../assets/icon.svg) as the source for app icons. The macOS packaging
script uses [icon-512.png](../../assets/icon-512.png) to build the bundle icon.

## Metrics
The [shell](../../rustlibs/app_ui/src/shell/mod.rs) uses a phone layout up to 760 points. Take sizes from the kit in [kit.rs](../../rustlibs/app_ui/src/kit.rs), which switches them for a phone in one place. The desktop list column is 288 points wide and fills a phone. Keep desktop controls at least 28 points and touch targets at least 44 points.

Use sentence case and tabular numbers. Set literal code in monospace. Reserve identity colours for characters and per-agent data.

## Page and actions
Align pane titles and content to one left edge. Use the Galley title and section label styles.
Actions are a button (ink fill or 2px outline) or a bold ink word. Underline means a changeable value. Selection is weight plus a 3px ink bar. Grey is metadata only.

## Motion
**Linecast** casts type into place.
1. Set, don't fade: headlines and appearing lines wipe in along the reading direction; what is under them feeds up.
2. Cascade top-down in reading order, up to six steps.
3. Nothing flies across panes. Only a sent message travels, up from the composer; a chat's title sets in place in its header.
4. The frame holds still: headings and the composer never replay; only what changed moves, once. List rows slide to their new places, and the System mark slides to the chosen word.
5. Ease arrivals in and keep departures brief.

Switching views sets the new list in; a chat shown casts its last three items, newest last; a phone pushes pages left and right. Pages have no exit on desktop; lists, phone pages and closing groups leave fast, as inert copies, so nothing waits for them. Arrivals happen once: history, a warm chat shown again and a live card already there when its page opens hold still. Limit bars fill and chart columns rise once. Keep painting while a chat streams.

Use pxui motion and respect the system’s reduced-motion preference. Keep hover still. Continuous motion is reserved for progress and visible characters.

## Package search
Keep the 44-point field above project and global packages. The results float four points below the field at its width, with a two-point ink edge. Show up to seven two-line rows (48 points, 64 on a phone). Highlight the first available action in ink. Append later answers below existing rows and put progress or Retry last. Keep the keyboard in the field while the highlight moves.

## Context menus
Right-click, Shift+F10, the ContextMenu key or a 500ms touch hold. Moving or scrolling cancels the hold.
- **Declared items only.** A surface offers its own existing commands and Copy. Nothing exists only in a menu's handler.
- **Native wins:** selected text and editable fields keep their editing actions. So does a place with no actions, or only one that repeats a click.
- **Groups** by meaning, a gap between them (no drawn line), seven rows at most. Destructive actions come last; only a danger is red. A switch is a checkbox item with the word On or Off.
- Escape returns focus. A touch hold presses nothing in the menu. Use the pxui pressed state on the row that owns the open menu. One menu per session, shared by its sidebar row and chat header.

## Usage
Limits first (can I keep working, and with which CLI?), then tokens.
- **Limits** are now, whatever the range. Columns: CLI, what is left, bar, window and reset. The tightest window leads in bold ("38% left"); at most two more follow as quiet 3px lines, tightest first, never a full one. Always what is left, never what is used. A phone puts the bar on its own line.
- Reset reads `resets in 12 m`, `resets 15:18`, `resets Sun 17:00`, then `resets 1 Dec`; a reading over an hour old reads `as of …`. `runs out in ~16 m` gets its own bold line, only when true. A signed-out CLI shows the words and no bar.
- Bars take the CLI's identity colour, red at 5% left. CLIs keep one order in limits, chart and rows.
- **Tokens:** one number, range word and reported cost; chart; CLI rows (tokens, share, cost); top projects. Pointing at, focusing or tapping a bar makes the number and rows read that bar.

## Frame
On desktop, the sidebar switches between Agents and Build, with Crew and System in the footer. A phone's list has the same words and footer, and a page opened from it starts with a way back, such as `‹ Build`. Without an agent, Build stands alone as the title. Use Option-Command-1 through 3 on macOS or G followed by 1 through 3 to switch. Command-K opens the palette on macOS and Ctrl-K opens it on Linux.

System shows one section at a time. It contains Usage, Machines, Memory when available, and Settings. Check machine availability in Machines. The app preserves System section links such as `agentpack://system/vault`.

Use ledger rows for Settings, machine details, projects, Crew profiles and Memory. On wide panes, put section headings in the margin and align them with the first line of content. Put a switch or choice before its label, and keep actions after their subject. On narrow panes, use touch-sized rows with the control at the trailing edge.

Buttons have three levels: ink fill (primary), 2px edge, plain word.

## Components
- **Button:** primary is an ink fill, default a 2px edge, ghost a plain word, destructive red.
- **Input, select:** surface fill; 2px edge on focus.
- **Switch:** the word On or Off, with the switch accessibility role.
- **Segmented control, filters:** words; the current one is bold.
- **Menus, sheets, alerts, popovers:** page colour with a 2px edge; the highlighted row is inked. No icons.
- **Source row:** 3px ink bar and weight 600 when current.
- **Banner:** a sentence and an action. **Empty:** a head and a sentence, left-aligned.
- **StatusDot:** a word. **Meter:** 6px bar in ink or the given colour, red at 5% left.
- **Loading:** `RowSkeleton` and `Spinner` draw the progress line.

Project packages and inherited packages precede Apps and Environment. Keep refresh feedback in the section heading at a fixed height. Hide inherited packages after a successful empty read.

Package rows share a flexible name column, 140 points for a commit or login, 76 for state, and 28 for ⋯, with 12-point gaps. Rows are 48 points high. Stack narrow headings and move the commit to the second line. On phones use 64-point rows and 44-point controls. Sign in uses the state column and Account moves to the menu.

Reserve the summary line above search. Set changed words in place and slide rows below an insertion. Keep focus on the busy word, then move it to ⋯ if the action disappears. Ignore repeat pointer presses for 400 ms after a word changes. Keyboard actions and Undo work immediately. Right-click, Shift+F10, touch hold and ⋯ open the same menu.
