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

## Tokens (`src/index.css`)
| Token | Use |
|---|---|
| `--bg` | paper white / true black |
| `--surface` | code, fields |
| `--press` | hover and pressed |
| `--text`, `--text2` | ink, quiet ink |
| `--edge`, `--ring` | 2px edges, focus |
| `--signal`, `--on-signal` | "your move" fill and its ink; never lime text on white |
| `--signal-text` | "your move" words |
| `--danger`, `--add`, `--del` | errors, diffs |

The other names in that block are aliases for older call sites. Do not add uses.

Radius is 0 everywhere, enforced by a global `!important` rule (radio inputs excepted). No shadows, blur or dividers.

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
Every work-pane page uses `.page` (left edge `--origin` 48px, 20px on touch; `--measure` 760px, tables to 1100px) and `.page-title` (24px/700, top 24px); section heads use `.section-title` (16px/650).
Actions are a button (ink fill or 2px outline) or a bold ink word. Underline means a changeable value. Selection is weight plus a 3px ink bar. Grey is metadata only.

## Motion
**Linecast** (`src/motion.css`, `src/motion.ts`): type is cast into place.
1. Set, don't fade: headlines and appearing lines wipe in along the reading direction; what is under them feeds up.
2. Reading order: cascades run top-down, `--stagger` apart, six steps at most.
3. A sent message travels up from the composer. Nothing else flies across the screen: a chat's title sets in place in its header.
4. The frame holds still: headings and the composer never replay; only what changed moves, once. List rows slide to their new places.
5. Arrive soft, leave fast: `--spring` in, `--ease-out` in `--dur-1` out.

Switching views sets the new list in; a chat shown casts its last three items, newest last; a phone pushes pages left and right. Pages have no exit on desktop; lists, phone pages and closing groups leave fast.

Tokens: `--dur-1..4` 120/200/320/460ms, `--ease`, `--ease-out`, `--spring`, `--shift-s/-l` 4/16px, `--shift-xl` 24px, `--enter-shift` 8px. Only translate, transform, opacity and clip-path; never on hover; loops only for progress and visible characters. Reduced motion crossfades. Fill mode `backwards`.

## Frame (`features/shell/list-detail.tsx`)
Desktop: the `--list-w` column and the work. The column is headed by the Agents / Build switch; its foot holds Crew and System (and "n machines offline"). Agents shows only when the account has agents. Phone: one of the two, with "‹ Agents" or "‹ Build" on the way back; System keeps the switch instead. The frame draws "offline · retry" and the activity line. ⌥⌘1–3 open Agents, Build and System; ⌘K opens the palette.

System is one page at `/system`: the column lists Usage, Machines, Memory and Settings (a phone shows them above the section), one section at a time, chosen by the hash.

Settings, a machine, a project, a crew agent and Memory are one ledger (`features/system/ledger.css`, rows from `features/system/row.tsx`), from 600px of content: section heads sit in a sticky margin column, a state (switch, choice) comes before its name, and actions follow their subject: one fixed column holds the word (the everyday one shown on hover or focus), then ⋯ with the full list. The state column holds only states. Heads align to the first text line; rows have no hover fill. Narrower keeps touch rows with the control trailing.

Buttons have three levels: ink fill (primary), 2px edge, plain word.

## Components
- **Button:** primary is an ink fill, default a 2px edge, ghost a plain word, destructive red.
- **Input, select:** surface fill; 2px edge on focus.
- **Switch:** the word On or Off, with `role=switch`.
- **Segmented control, filters:** words; the current one is bold.
- **Menus, sheets, alerts, popovers:** page colour with a 2px edge; the highlighted row is inked. No icons.
- **Source row:** 3px ink bar and weight 600 when current.
- **Banner:** a sentence and an action. **Empty:** a head and a sentence, left-aligned.
- **StatusDot:** a word. **Meter:** 6px bar; lime at 20% left, red at 5%.
- **Loading:** `RowSkeleton` and `Spinner` draw the progress line.
