import { useState, type ReactNode } from "react"
import { Pending } from "@/components/kit/feedback"
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/kit/overlays"
import { label } from "@/features/sessions/galley"
import { cn } from "@/lib/utils"

// A System row: words on the left, the value or action on the right. No box, no rule.
export function Row({ label, note, children, detail, indent }: { label: ReactNode; note?: ReactNode; children?: ReactNode; detail?: ReactNode; indent?: boolean }) {
  return (
    <div className={cn("min-w-0 max-w-(--measure)", indent && "ps-(--s5)")}>
      <div className="flex min-h-(--row-h-2) min-w-0 items-center gap-(--s4)">
        <div className="min-w-0 flex-1 py-(--s2)">
          <div className="text-(length:--t-body) leading-snug wrap-anywhere">{label}</div>
          {note && <div className="text-(length:--t-meta) text-(--text2) wrap-anywhere">{note}</div>}
        </div>
        {children && <div className="flex shrink-0 flex-wrap items-center justify-end gap-x-(--s3)">{children}</div>}
      </div>
      {detail}
    </div>
  )
}

export const word = "inline-flex min-h-(--ctl) min-w-(--ctl) cursor-pointer items-center justify-end text-(length:--t-small) font-bold text-(--text) outline-none hover:bg-(--press) focus-visible:outline-2 focus-visible:outline-(--ring) disabled:text-(--text2)"

export function Word({ className, ...props }: React.ComponentProps<"button">) {
  return <button type="button" className={cn(word, className)} {...props} />
}

// A square switch with its word. Without onChange (not yours to change) it is plain text.
export function OnOff({ label, on, onChange, busy }: { label: string; on: boolean; onChange?: (on: boolean) => void; busy?: boolean }) {
  if (!onChange) return <span className="text-(length:--t-body) text-(--text2)">{on ? "On" : "Off"}</span>
  return (
    <Pending pending={Boolean(busy)}><button type="button" role="switch" aria-checked={on} aria-label={label} onClick={() => onChange(!on)}
      className={cn(word, "gap-(--s4)")}>
      <span className="w-6 text-right">{on ? "On" : "Off"}</span>
      <span aria-hidden className={cn("flex h-4 w-7 border-2 border-(--edge) p-px", on && "justify-end bg-(--text)")}>
        <span className={cn("block h-full w-2.5", on ? "bg-(--bg)" : "bg-(--text)")} />
      </span>
    </button></Pending>
  )
}

// A changeable value: underlined, and it opens its choices.
export function Words<T extends string>({ label, value, items, onChange }: { label: string; value: T; items: [T, string][]; onChange: (value: T) => void }) {
  const current = items.find(([id]) => id === value)?.[1] ?? value
  return (
    <Menu>
      <MenuTrigger render={<button type="button" aria-label={`${label}: ${current}`} className={cn(word, "underline decoration-2 underline-offset-4")}>{current}</button>} />
      <MenuContent align="end">
        {items.map(([id, text]) => <MenuItem key={id} role="menuitemradio" aria-checked={id === value} onClick={() => onChange(id)}><span className={id === value ? "font-bold" : undefined}>{text}</span></MenuItem>)}
      </MenuContent>
    </Menu>
  )
}

// A row whose value word opens its details in place.
export function Disclosure({ label, value, note, initiallyOpen = false, children }: { label: string; value: string; note?: ReactNode; initiallyOpen?: boolean; children: ReactNode }) {
  const [open, setOpen] = useState(initiallyOpen)
  return (
    <Row label={label} note={note} detail={open && <div className="min-w-0 py-(--s3)">{children}</div>}>
      <Word aria-expanded={open} aria-label={`${label}: ${value}`} onClick={() => setOpen(!open)}>{open ? "Hide" : value}</Word>
    </Row>
  )
}

export function Group({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="min-w-0 max-w-(--measure) pt-(--s8)">
      <h2 className={label}>{title}</h2>
      {children}
    </section>
  )
}
