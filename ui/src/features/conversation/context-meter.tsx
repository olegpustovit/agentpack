import { Button } from "@/components/ui/button"
import { Popover, PopoverContent, PopoverDescription, PopoverTitle, PopoverTrigger } from "@/components/ui/popover"
import { cn } from "@/lib/utils"
import { contextPartInfo, contextParts } from "./context-parts"
import type { ThreadItem } from "./model"

const k = (tokens: number) => tokens >= 999_500 ? `${(tokens / 1_000_000).toFixed(1).replace(/\.0$/, "")}M` : tokens >= 1000 ? `${Math.round(tokens / 1000)}k` : `${tokens}`

// The composer's context gauge: a pie and the percentage. Hover (or tap) shows what fills the window,
// and Compact. The parts are estimates (≈); the total is what the agent reports.
export function ContextMeter({ used, limit, items, hasOlder, compact, compactReason, onCompactDraft, disabled }: {
  used: number
  limit: number
  items: ThreadItem[]
  hasOlder: boolean
  compact?: () => void
  compactReason?: string
  /** ⌥-click on Compact: put `/compact ` in the composer to say what to keep. */
  onCompactDraft?: () => void
  disabled?: boolean
}) {
  const percent = Math.min(100, Math.round((used / Math.max(limit, 1)) * 100))
  const tone = percent >= 90 ? "var(--danger)" : percent >= 75 ? "var(--warn)" : "var(--fg2)"
  return (
    <Popover>
      <PopoverTrigger
        openOnHover
        delay={250}
        closeDelay={150}
        data-slot="context-meter"
        data-ui="composer.context"
        aria-label={`Context ${percent}% full`}
        render={
          <button
            type="button"
            className="flex h-(--ctl-h) shrink-0 items-center gap-(--s2) rounded-(--r-ctl) px-(--s2) text-(length:--fs-sm) text-(--fg2) tabular-nums outline-none hover:bg-(--hover) focus-visible:ring-3 focus-visible:ring-(--accent-soft) data-popup-open:bg-(--hover)"
          />
        }
      >
        <ContextPie percent={percent} color={tone} />
        {percent}%
      </PopoverTrigger>
      <PopoverContent side="top" align="end" sideOffset={6} className="w-60 gap-(--s4) rounded-(--r-pop) bg-(--raised) p-(--s5) text-(length:--fs) text-(--fg) shadow-(--e-pop) ring-0">
        <div className="flex items-baseline justify-between gap-(--s3)">
          <PopoverTitle className="font-semibold">Context</PopoverTitle>
          <span className="text-(length:--fs-sm) text-(--fg2) tabular-nums">{k(used)} of {k(limit)}</span>
        </div>
        <ContextBreakdown used={used} limit={limit} items={items} hasOlder={hasOlder} />
        <Button
          type="button"
          size="sm"
          data-ui="composer.compact"
          className="self-start"
          disabled={disabled || !compact}
          title={compact ? "⌥-click to say what to keep" : compactReason}
          onClick={(event) => {
            if (event.altKey && onCompactDraft) onCompactDraft()
            else compact?.()
          }}
        >
          Compact
        </Button>
      </PopoverContent>
    </Popover>
  )
}

function ContextBreakdown({ used, limit, items, hasOlder }: {
  used: number
  limit: number
  items: ThreadItem[]
  hasOlder: boolean
}) {
  const { parts, partial } = contextParts(items, used, hasOlder)
  return (
    <>
      <div aria-hidden className="flex h-1.5 gap-px overflow-hidden rounded-full bg-(--sunken)">
        {parts.filter((part) => part.tokens > 0).map((part) => (
          <span key={part.key} className="h-full" style={{ width: `${(part.tokens / Math.max(limit, 1)) * 100}%`, background: contextPartInfo[part.key].color }} />
        ))}
      </div>
      <dl className="-my-(--s1) flex flex-col text-(length:--fs-sm)">
        {parts.map((part) => (
          <Row key={part.key} color={contextPartInfo[part.key].color} name={contextPartInfo[part.key].name} value={`≈ ${k(part.tokens)}`} />
        ))}
        <Row free name="Free" value={k(Math.max(0, limit - used))} />
      </dl>
      <PopoverDescription className="text-(length:--fs-sm) text-(--fg2)">
        {partial ? "Estimates cover loaded chat history only. The agent reports total usage." : "The agent reports total usage. The breakdown is estimated from chat history."}
      </PopoverDescription>
    </>
  )
}

function Row({ color, free, name, value }: { color?: string; free?: boolean; name: string; value: string }) {
  return (
    <div className="flex h-6 items-center gap-(--s3)">
      <span aria-hidden className={cn("size-2 shrink-0 rounded-[2px]", free && "bg-(--sunken) shadow-[inset_0_0_0_.5px_var(--sep)]")} style={color ? { background: color } : undefined} />
      <dt className={cn("min-w-0 flex-1 truncate", free ? "text-(--fg2)" : "text-(--fg)")}>{name}</dt>
      <dd className="text-(--fg2) tabular-nums">{value}</dd>
    </div>
  )
}

// A filled sector, so it reads as a gauge and never as a spinner.
function ContextPie({ percent, color }: { percent: number; color: string }) {
  const angle = (Math.min(percent, 99.9) / 100) * 2 * Math.PI
  const x = 7 + 5 * Math.sin(angle)
  const y = 7 - 5 * Math.cos(angle)
  return (
    <svg viewBox="0 0 14 14" className="size-3.5 shrink-0" aria-hidden>
      <circle cx="7" cy="7" r="6.25" fill="none" stroke={color} strokeOpacity=".55" strokeWidth="1.2" />
      {percent > 0 && <path d={`M7 7 L7 2 A5 5 0 ${angle > Math.PI ? 1 : 0} 1 ${x.toFixed(2)} ${y.toFixed(2)} Z`} fill={color} />}
    </svg>
  )
}
