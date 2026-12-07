# Signal kit

Type is the interface. Content over chrome. Flat and square. Nothing without a job.

## Laws
1. One header per screen.
2. No chrome bars: no toolbar, tab bar or rail.
3. No boxes. Fills: the lime slab, the composer surface, menus. 2px edges: fields in focus, secondary buttons, floating things.
4. At most one lime region, and none when nothing needs you.
5. No icon beside a word, none without one (send, stop and ⋯ excepted).
6. At most 7 choices per group.
7. Nothing empty, dead or disabled: hide it.
8. Say it once.
9. Content is at least 85% of a chat.
10. 44px touch targets, 4.5:1 text, one left edge.

## Tokens (`src/index.css`)
| Token | Use |
|---|---|
| `--bg` | paper white / true black |
| `--surface` | composer, code, fields |
| `--press` | hover and pressed |
| `--text`, `--text2` | ink, quiet ink |
| `--edge`, `--ring` | 2px edges, focus |
| `--signal`, `--on-signal` | "your move" fill and its ink; never lime text on white |
| `--signal-text` | "your move" words |
| `--danger`, `--add`, `--del` | errors, diffs |

The other names in that block are aliases for older call sites. Do not add uses.

Radius is 0 everywhere, enforced by a global `!important` rule (radio inputs excepted). No shadows, blur or dividers.

## Type
Source Sans 3. `--t-hero` 64px (phone 44), weight 650, tracking -0.035em. `--t-head` 28px, 600. `--t-body` 18px. `--t-meta` 14px in `--text2`. Sentence case, tabular numbers, mono only for literal code.

## Space and motion
`--margin` 48px (phone 20) is the left edge of everything. `--measure` 720px. 120/200/320ms, `--ease`, at most 8px of travel. The only loop is `.progress-line`, a 2px line shown after 400ms.

## Frame (`features/shell/list-detail.tsx`)
Desktop: a 360px column and the work. Phone: one of them, with "‹ Chats" on the way back. The frame draws "offline · retry" at the top, the activity line, and "System" or "‹ Chats" at the column foot. ⌥⌘1/2 switch views, ⌘K opens the palette.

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
