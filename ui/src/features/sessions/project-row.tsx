import type { ReactNode } from "react"
import { Pending } from "@/components/kit/feedback"
import { FieldError } from "@/components/kit/forms"
import { cn } from "@/lib/utils"
import { meta as metaText } from "./galley"

// A ledger row (features/system/ledger.css): the state, the name and where it is from, then the controls.
// `action` is the rarer control and shows on hover or focus (on touch, once the row is tapped); `children` always show.
// The state slot is always there, so names line up whether or not a row has one.
export function Row({ title, meta, description, dim, pending, error, state, action, children }: {
  state?: ReactNode
  title: ReactNode
  meta?: ReactNode
  description?: string
  dim?: boolean
  pending?: boolean
  error?: string
  action?: ReactNode
  children?: ReactNode
}) {
  return (
    // On touch the action waits for a tap on its row, so a stray tap on an unseen Remove does nothing.
    <div data-context-row data-context-copy tabIndex={action ? -1 : undefined} className="group/row flex min-h-(--row-h-2) min-w-0 flex-col justify-center py-(--s2) outline-none">
      <div className="set-item flex min-w-0 items-center gap-(--s4)">
        <span className="set-state">{state}</span>
        <span className={cn("set-label flex min-w-0 flex-1 flex-col", dim && "text-(--text2)")}>
          <Pending pending={Boolean(pending)} className="truncate text-(length:--t-body)">{title}</Pending>
          {meta && <span className={cn(metaText, "truncate")}>{meta}</span>}
          {description && <span className={cn(metaText, "line-clamp-2")}>{description}</span>}
        </span>
        {children}
        {action && (
          <span className="opacity-0 group-hover/row:opacity-100 group-focus-within/row:opacity-100 pointer-coarse:invisible pointer-coarse:group-focus-within/row:visible">{action}</span>
        )}
      </div>
      {error && <FieldError>{error}</FieldError>}
    </div>
  )
}
