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
120/200/320ms, `--ease`, at most 8px of travel (`src/motion.css`). The only loops are progress and visible character states.

## Frame (`features/shell/list-detail.tsx`)
Desktop: the `--list-w` column and the work. The column is headed by the Agents / Build switch; its foot holds Crew and System (and "n machines offline"). Agents shows only when the account has agents. Phone: one of the two, with "‹ Agents" or "‹ Build" on the way back; System keeps the switch instead. The frame draws "offline · retry" and the activity line. ⌥⌘1–3 open Agents, Build and System; ⌘K opens the palette.

System is one page at `/system`: the column lists Usage, Machines, Memory and Settings (a phone shows them above the section), one section at a time, chosen by the hash.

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
