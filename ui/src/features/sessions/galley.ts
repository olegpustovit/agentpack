// Galley type roles shared by the new-chat pane and the project page. One left edge, no boxes.
export const pane = "flex w-full max-w-[calc(var(--measure)+var(--margin)*2)] flex-col px-(--margin) pb-(--s6) pt-[max(var(--s6),env(safe-area-inset-top))]"
export const hero = "text-(length:--t-hero) leading-[0.95] font-[650] tracking-[-.015em] wrap-anywhere"
export const head = "text-(length:--t-head) leading-tight font-[650] tracking-[-.015em]"
export const meta = "text-(length:--t-meta) text-(--text2)"
// A word whose value can be changed: the one meaning of underline.
export const pick = "font-[650] text-(--text) underline decoration-[3px] underline-offset-[7px] decoration-(--edge) hover:decoration-(--text) aria-expanded:decoration-(--text)"
// The two buttons.
export const primary = "inline-flex h-(--ctl) shrink-0 cursor-pointer items-center bg-(--text) px-(--s5) text-(length:--t-body) font-[650] text-(--bg)"
// A word that acts: no box, no icon, a --ctl target.
export const word = "inline-flex min-h-(--ctl) cursor-pointer items-center self-start text-left text-(length:--t-body) font-semibold text-(--text) underline-offset-4 hover:underline disabled:hidden"
export const quiet = "inline-flex min-h-(--ctl) cursor-pointer items-center text-left text-(length:--t-meta) text-(--text2) underline-offset-4 hover:text-(--text) hover:underline aria-pressed:font-semibold aria-pressed:text-(--text) disabled:hidden"
