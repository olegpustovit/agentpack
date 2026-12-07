// Galley type roles shared by the new-chat pane and the project page. One left edge, no boxes.
export const pane = "page flex flex-col"
export const hero = "page-title"
export const head = "section-title"
export const meta = "text-(length:--t-meta) text-(--text2)"
// A word whose value can be changed: the one meaning of underline.
export const value = "underline decoration-2 underline-offset-4"
export const pick = `font-[650] text-(--text) ${value}`
// Three button levels: primary (filled, one per view), word (bold), quiet (grey). Destructive is quiet, last, never beside primary.
export const primary = "inline-flex h-(--ctl) shrink-0 cursor-pointer items-center justify-center bg-(--text) px-(--s5) text-(length:--t-body) font-[650] text-(--bg) disabled:cursor-default disabled:opacity-40 aria-disabled:cursor-default aria-disabled:opacity-40"
// Small grey heading over a group of rows.
export const label = "text-(length:--t-meta) leading-5 font-semibold text-(--text2)"
export const word = "inline-flex min-h-(--ctl) cursor-pointer items-center self-start text-left text-(length:--t-small) font-bold text-(--text) hover:bg-(--press) disabled:hidden"
export const quiet = "inline-flex min-h-(--ctl) cursor-pointer items-center text-left text-(length:--t-small) font-medium text-(--text2) hover:bg-(--press) hover:text-(--text) aria-pressed:bg-(--press) aria-pressed:text-(--text) disabled:hidden"
