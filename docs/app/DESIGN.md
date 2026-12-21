# Galley kit

A galley is a typeset column before page layout: type first, columns, nothing else.

Type is the interface. Content over chrome. Flat and square. Nothing without a job.

## Laws
1. One header per screen.
2. No chrome bars: no toolbar, tab bar or rail.
3. No boxes. Fills: the lime slab, fields, menus. The composer is a rule with no fill. 2px edges: fields in focus, secondary buttons, floating things.
4. At most one lime region, and none when nothing needs you.
5. No icon beside a word, none without one (send, stop and ⋯ excepted).
6. At most 7 choices per group.
7. Nothing empty, dead or disabled: hide it.
8. Say it once.
9. Content is at least 85% of a chat.
10. 44px touch targets (28px controls on desktop), 4.5:1 text, one left edge.

## Theme

The Galley tokens and fonts live in `rustlibs/app_ui/src/theme.rs`. Use the
pxui theme for panel, ink, muted text, fields, focus and pressed states. Keep
corners square and reserve lime for Needs you. Render code in monospace and use
relative font and layout sizes from the shared kit.

Use `assets/icon.svg` as the source for app icons. The macOS packaging
script renders `assets/icon-512.png` into the bundle icon.

## Metrics
Desktop (fine pointer, wider than 760px) is the default. Phone and coarse pointers get touch sizes. Use the tokens, never px in a component.

| Token | Desktop | Touch |
|---|---|---|
| `--t-hero` (one per screen, 700, -.03em) | 24px | 44px |
| `--t-head` (650, -.015em) | 20px | 28px |
| `--t-body` / `--t-chat` / `--t-meta` | 14 / 15 / 12px | 17 / 17 / 14px |
| `--list-w` | 288px | full (360px on a wide tablet) |
| `--row-list` | 40px | 64px |
| `--ctl` | 28px | 44px |
| `--margin` / `--measure` | 24 / 760px | 20px / full |

Source Sans 3, sentence case, tabular numbers, mono only for literal code. `--id-*` identity colours are for characters and per-agent data, never controls.

## Page and actions
Align pane titles and content to one left edge. Use the Galley title and section label styles.
Actions are a button (ink fill or 2px outline) or a bold ink word. Underline means a changeable value. Selection is weight plus a 3px ink bar. Grey is metadata only.

## Motion
**Linecast** casts type into place.
1. Set, don't fade: headlines and appearing lines wipe in along the reading direction; what is under them feeds up.
2. Reading order: cascades run top-down, `--stagger` apart, six steps at most.
3. Nothing flies across panes. Only a sent message travels, up from the composer; a chat's title sets in place in its header.
4. The frame holds still: headings and the composer never replay; only what changed moves, once. List rows slide to their new places, and the System mark slides to the chosen word.
5. Arrive soft, leave fast: `--spring` in, `--ease-out` in `--dur-1` out.

Switching views sets the new list in; a chat shown casts its last three items, newest last; a phone pushes pages left and right. Pages have no exit on desktop; lists, phone pages and closing groups leave fast, as inert copies, so nothing waits for them. Arrivals happen once: history, a warm chat shown again and a live card already there when its page opens hold still. Limit bars fill and chart columns rise once. Keep painting while a chat streams.

Tokens: `--dur-1..4` 120/200/320/460ms, `--ease`, `--ease-out`, `--spring`, `--shift-s/-l` 4/16px, `--shift-xl` 24px, `--enter-shift` 8px, `--stagger` 36ms (list rows 24ms, eight steps). Only translate, transform, opacity and clip-path; never on hover; loops only for progress and visible characters. Reduced motion crossfades. Fill mode `backwards`.

## Context menus
Right-click, Shift+F10, the ContextMenu key or a 500ms touch hold. Moving or scrolling cancels the hold.
- **Declared items only.** A surface offers its own existing commands and Copy. Nothing exists only in a menu's handler.
- **Native wins:** selected text and editable fields keep their editing actions. So does a place with no actions, or only one that repeats a click.
- **Groups** by meaning, a gap between them (no drawn line), seven rows at most. Destructive actions come last; only a danger is red. A switch is a checkbox item with the word On or Off.
- Escape returns focus. A touch hold presses nothing in the menu. The row a menu is about takes the `--press` wash. One menu per session, shared by its sidebar row and chat header.

## Usage
Limits first (can I keep working, and with which CLI?), then tokens.
- **Limits** are now, whatever the range. Columns: CLI, what is left, bar, window and reset. The tightest window leads in bold ("38% left"); at most two more follow as quiet 3px lines, tightest first, never a full one. Always what is left, never what is used. A phone puts the bar on its own line.
- Reset reads `resets in 12 m`, `resets 15:18`, `resets Sun 17:00`, then `resets 1 Dec`; a reading over an hour old reads `as of …`. `runs out in ~16 m` gets its own bold line, only when true. A signed-out CLI shows the words and no bar.
- Bars take the CLI's `--id-*` colour, red at 5% left. CLIs keep one order in limits, chart and rows.
- **Tokens:** one number, range word and reported cost; chart; CLI rows (tokens, share, cost); top projects. Pointing at, focusing or tapping a bar makes the number and rows read that bar.

## Frame
Desktop: the `--list-w` column and the work. The column is headed by the Agents / Build switch; its foot holds Crew and System only; machine availability is shown in System → Machines. Agents shows only when the account has agents. Phone: one of the two, with "‹ Agents" or "‹ Build" on the way back; System keeps the switch instead. The frame draws "offline · retry" and the activity line. ⌥⌘1–3 open Agents, Build and System; ⌘K opens the palette.

System is one page at `/system`: the column lists Usage, Machines, Memory and Settings (a phone shows them above the section), one section at a time, chosen by the hash.

Settings, a machine, a project, a crew agent and Memory are one ledger, from 600px of content: section heads sit in a sticky margin column, a state (switch, choice) comes before its name, and actions follow their subject: one fixed column holds the word (the everyday one shown on hover or focus), then ⋯ with the full list. The state column holds only states. Heads align to the first text line; rows have no hover fill. Narrower keeps touch rows with the control trailing.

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
