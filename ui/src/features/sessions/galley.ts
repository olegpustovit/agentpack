// Galley type roles shared by the new-chat pane and the project page. One left edge, no boxes.
export const pane = "page flex flex-col"
export const hero = "page-title"
export const head = "section-title"
export const meta = "text-(length:--t-meta) text-(--text2)"
// A word whose value can be changed: the one meaning of underline.
export const pick = "font-[650] text-(--text) underline decoration-[3px] underline-offset-[7px] decoration-(--edge) hover:decoration-(--text) aria-expanded:decoration-(--text)"
// The two buttons.
export const primary = "inline-flex h-(--ctl) shrink-0 cursor-pointer items-center bg-(--text) px-(--s5) text-(length:--t-body) font-[650] text-(--bg)"
// Two kinds of text action: a bold ink word, and (picker) an underlined value that can be changed.
export const word = "inline-flex min-h-(--ctl) cursor-pointer items-center self-start text-left text-(length:--t-small) font-bold text-(--text) hover:bg-(--press) disabled:hidden"
export const quiet = "inline-flex min-h-(--ctl) cursor-pointer items-center text-left text-(length:--t-small) font-bold text-(--text) hover:bg-(--press) aria-pressed:bg-(--press) disabled:hidden"
export const value = "underline decoration-2 underline-offset-4"
