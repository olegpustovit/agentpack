// Galley type roles shared by the new-chat pane and the project page. One left edge, no boxes.
export const pane = "flex w-full max-w-[calc(var(--measure)+var(--margin)*2)] flex-col px-(--margin) pb-(--s6) pt-[max(var(--s6),env(safe-area-inset-top))]"
export const hero = "text-(length:--t-hero) leading-[0.95] font-[650] tracking-[-.015em] wrap-anywhere"
export const head = "text-(length:--t-head) leading-tight font-[650] tracking-[-.015em]"
export const meta = "text-(length:--t-meta) text-(--text2)"
// A word that acts: no box, no icon, a --ctl target.
export const word = "inline-flex min-h-(--ctl) cursor-pointer items-center self-start text-left text-(length:--t-body) font-semibold text-(--text) underline-offset-4 hover:underline disabled:hidden"
export const quiet = "inline-flex min-h-(--ctl) cursor-pointer items-center text-left text-(length:--t-meta) text-(--text2) underline-offset-4 hover:text-(--text) hover:underline aria-pressed:font-semibold aria-pressed:text-(--text) disabled:hidden"
