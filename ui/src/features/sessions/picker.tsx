import { useState, type KeyboardEvent, type ReactNode } from "react"
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover"
import { cn } from "@/lib/utils"
import { meta } from "./galley"

export type Choice = { value: string; label: string; detail?: ReactNode; icon?: ReactNode; disabled?: boolean }

const row = "flex min-h-(--ctl) w-full shrink-0 cursor-pointer items-baseline gap-(--s3) px-(--s4) py-(--s2) text-left text-(length:--t-body) outline-none hover:bg-(--press) focus-visible:bg-(--press)"
const SHOWN = 7

function arrows(event: KeyboardEvent<HTMLElement>) {
  const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0
  if (!step) return
  event.preventDefault()
  const stops = [...event.currentTarget.querySelectorAll<HTMLElement>("input, button")]
  stops[(stops.indexOf(document.activeElement as HTMLElement) + step + stops.length) % stops.length]?.focus()
}

// A word that opens its choices: at most seven, then type to filter.
export function Picker({ label, value, current, items, onPick, className, search, onSearch, foot, panel, empty, open, onOpenChange, shown = SHOWN }: {
  label: string
  value: string
  current?: string
  items: Choice[]
  onPick: (value: string) => void
  className?: string
  // A caller that searches further (GitHub, paths) owns the text; otherwise labels are filtered here.
  search?: string
  onSearch?: (text: string) => void
  foot?: { label: string; onClick: () => void; close?: boolean }[]
  // Replaces the list, e.g. the folder browser.
  panel?: ReactNode
  empty?: ReactNode
  open?: boolean
  onOpenChange?: (open: boolean) => void
  // How many choices show before typing is needed.
  shown?: number
}) {
  const [ownOpen, setOwnOpen] = useState(false)
  const [text, setText] = useState("")
  const needle = search ?? text
  const setOpen = (next: boolean) => {
    setOwnOpen(next)
    setText("")
    onOpenChange?.(next)
  }
  const matched = (onSearch ? items : items.filter((item) => item.label.toLowerCase().includes(needle.trim().toLowerCase()))).filter((item) => !item.disabled)
  const pick = (next: string) => { setOpen(false); onPick(next) }
  return (
    <Popover open={open ?? ownOpen} onOpenChange={setOpen}>
      <PopoverTrigger aria-label={`${label}: ${value}`} className={cn("cursor-pointer text-left", className)}>{value}</PopoverTrigger>
      <PopoverContent align="start" aria-label={label} onKeyDown={arrows}
        className="max-h-[min(30rem,var(--available-height))] w-[min(24rem,calc(100vw-var(--s6)))] gap-0 overflow-y-auto rounded-none bg-(--bg) p-0 py-(--s2) text-(--text) shadow-[0_0_0_2px_var(--text)] ring-0">
        {panel ?? <>
          {(onSearch || items.length > shown) && (
            <input autoFocus aria-label={`Filter ${label.toLowerCase()}`} placeholder={onSearch ? "Type a name or path" : "Type to filter"} value={needle}
              autoComplete="off" spellCheck={false}
              onChange={(event) => { setText(event.target.value); onSearch?.(event.target.value) }}
              onKeyDown={(event) => {
                if (event.key !== "Enter") return
                event.preventDefault()
                if (matched[0]) pick(matched[0].value)
              }}
              className="mx-(--s4) mb-(--s2) min-h-(--ctl) shrink-0 border-b-2 border-(--edge) bg-transparent text-(length:--t-body) outline-none placeholder:text-(--text2) focus:border-(--ring)" />
          )}
          {matched.slice(0, shown).map((item) => (
            <button key={item.value} type="button" aria-current={item.value === current || undefined} onClick={() => pick(item.value)} className={cn(row, "aria-[current]:font-[650]", item.icon && "items-center")}>
              {item.icon}
              <span className="min-w-0 flex-1 truncate">{item.label}</span>
              {item.detail && <span className={cn(meta, "max-w-[55%] shrink-0 truncate font-normal")}>{item.detail}</span>}
            </button>
          ))}
          {matched.length === 0 && (empty ?? <p className={cn(meta, "px-(--s4) py-(--s2)")}>Nothing matches.</p>)}
          {foot?.map((item) => <button key={item.label} type="button" onClick={() => { if (item.close) setOpen(false); item.onClick() }} className={cn(row, "text-(--text2)")}>{item.label}</button>)}
        </>}
      </PopoverContent>
    </Popover>
  )
}
