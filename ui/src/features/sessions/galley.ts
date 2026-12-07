// Galley type roles shared by the new-chat pane and the project page. One left edge, no boxes.
export const pane = "page flex flex-col"
export const hero = "page-title"
export const head = "section-title"
export const meta = "text-(length:--t-meta) text-(--text2)"
// Two kinds of text action: a bold ink word, and (picker) an underlined value that can be changed.
export const word = "inline-flex min-h-(--ctl) cursor-pointer items-center self-start text-left text-(length:--t-small) font-bold text-(--text) hover:bg-(--press) disabled:hidden"
export const quiet = "inline-flex min-h-(--ctl) cursor-pointer items-center text-left text-(length:--t-small) font-bold text-(--text) hover:bg-(--press) aria-pressed:bg-(--press) disabled:hidden"
export const value = "underline decoration-2 underline-offset-4"
