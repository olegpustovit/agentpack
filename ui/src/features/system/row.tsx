import { useState, type ReactNode } from "react"
import { cn } from "@/lib/utils"

// A System row: words on the left, the value or action on the right. No box, no rule.
export function Row({ label, note, children, detail, indent }: { label: ReactNode; note?: ReactNode; children?: ReactNode; detail?: ReactNode; indent?: boolean }) {
  return (
    <div className={cn("min-w-0", indent && "ps-(--s5)")}>
      <div className="flex min-h-(--row-h) min-w-0 items-center gap-(--s4)">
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

export const word = "inline-flex min-h-(--ctl) min-w-(--ctl) items-center justify-end text-(length:--t-body) text-(--text) outline-none hover:bg-(--press) focus-visible:outline-2 focus-visible:outline-(--ring) disabled:text-(--text2)"
export const strong = cn(word, "font-semibold underline decoration-2 underline-offset-4")

export function Word({ className, ...props }: React.ComponentProps<"button">) {
  return <button type="button" className={cn(word, className)} {...props} />
}

// A switch drawn as the word it is set to. Without onChange (not yours to change) it is plain text.
export function OnOff({ label, on, onChange, busy }: { label: string; on: boolean; onChange?: (on: boolean) => void; busy?: boolean }) {
  if (!onChange) return <span className="text-(length:--t-body) text-(--text2)">{on ? "On" : "Off"}</span>
  return (
    <button type="button" role="switch" aria-checked={on} aria-label={label} aria-busy={busy} onClick={() => !busy && onChange(!on)}
      className={cn(word, on ? "font-semibold" : "text-(--text2)")}>
      {on ? "On" : "Off"}
    </button>
  )
}

export function Words<T extends string>({ label, value, items, onChange }: { label: string; value: T; items: [T, string][]; onChange: (value: T) => void }) {
  return (
    <div role="group" aria-label={label} className="flex gap-(--s4)">
      {items.map(([id, text]) => (
        <button key={id} type="button" aria-pressed={id === value} onClick={() => onChange(id)}
          className={cn(word, "justify-center", id === value ? "font-semibold underline decoration-2 underline-offset-4" : "text-(--text2)")}>
          {text}
        </button>
      ))}
    </div>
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
    <section aria-label={title} className="min-w-0 pt-(--s8)">
      <h3 className="text-(length:--t-meta) text-(--text2)">{title}</h3>
      {children}
    </section>
  )
}
