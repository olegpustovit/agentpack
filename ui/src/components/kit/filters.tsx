import type { ComponentProps, ReactNode } from "react"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"

// Filters are words: the button, the choices, and the ones in force.

export function FilterButton({ active, className, ...props }: ComponentProps<typeof Button> & { active: boolean }) {
  return (
    <Button variant="ghost" aria-haspopup="dialog" {...props} className={cn("px-0", active && "underline", className)}>
      Filter
    </Button>
  )
}

export function FilterFacet({ label, active, onClear, children }: { label: string; active: boolean; onClear: () => void; children: ReactNode }) {
  return (
    <div role="group" aria-label={label} className="flex min-w-0 flex-col gap-(--s2)">
      <div className="flex items-center gap-(--s4)">
        <span aria-hidden className="flex-1 text-(length:--t-meta) text-(--text2)">{label}</span>
        {active && <button type="button" aria-label={`Any ${label.toLowerCase()}`} onClick={onClear} className="min-h-(--ctl-h) text-(length:--t-meta) underline">Any</button>}
      </div>
      <div className="flex flex-wrap gap-x-(--s6)">{children}</div>
    </div>
  )
}

export function FilterChip({ pressed, count, onClick, disabled, children }: {
  pressed: boolean
  count: number | string
  onClick: () => void
  disabled?: boolean
  children: ReactNode
}) {
  return (
    <button type="button" aria-pressed={pressed} disabled={disabled} onClick={onClick}
      className="inline-flex min-h-(--ctl-h) items-center gap-(--s2) text-(--text2) aria-pressed:font-bold aria-pressed:text-(--text) disabled:opacity-40">
      {children}
      <span className="text-(length:--t-meta) tabular-nums">{count}</span>
    </button>
  )
}

// One active filter: the word reopens the options, × drops just that dimension.
export function FilterToken({ label, value, onOpen, onRemove }: { label: string; value: string; onOpen: () => void; onRemove: () => void }) {
  return (
    <span className="inline-flex max-w-full min-w-0 items-center font-semibold">
      <button type="button" title={`${label}: ${value}`} aria-label={`${label}: ${value}. Edit filters`} onClick={onOpen} className="min-h-(--ctl-h) min-w-0 truncate">
        {value}
      </button>
      <button type="button" aria-label={`Remove ${label.toLowerCase()} filter`} onClick={onRemove} className="min-h-(--ctl-h) min-w-8 text-(--text2)">×</button>
    </span>
  )
}
