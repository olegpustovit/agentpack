import { Popover as PopoverPrimitive } from "@base-ui/react/popover"
import { Button } from "@/components/ui/button"
import { Popover, PopoverContent, PopoverDescription, PopoverTitle, PopoverTrigger } from "@/components/ui/popover"
import { cn } from "@/lib/utils"
import { contextPartInfo, contextParts } from "./context-parts"
import type { ThreadItem } from "./model"

const k = (tokens: number) => tokens >= 999_500 ? `${(tokens / 1_000_000).toFixed(1).replace(/\.0$/, "")}M` : tokens >= 1000 ? `${Math.round(tokens / 1000)}k` : `${tokens}`

// The composer's context gauge: a pie and the percentage. Hover (or tap) shows what fills the window,
// and offers the context commands the agent supports.
export function ContextMeter({ used, limit, items, hasOlder, claude, report, compact, compactReason, onCompactDraft, disabled }: {
  used: number
  limit: number
  items: ThreadItem[]
  hasOlder: boolean
  claude: boolean
  report?: () => void
  compact?: () => void
  compactReason?: string
  /** ⌥-click on Compact: put `/compact ` in the composer to say what to keep. */
  onCompactDraft?: () => void
  disabled?: boolean
}) {
  const percent = Math.min(100, Math.round((used / Math.max(limit, 1)) * 100))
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
            className="min-h-(--ctl) shrink-0 tabular-nums hover:text-(--text) data-popup-open:text-(--text)"
          />
        }
      >
        <span className={percent >= 90 ? "text-(--danger)" : undefined}>{percent}% context</span>
      </PopoverTrigger>
      <PopoverContent side="top" align="end" sideOffset={6} className="w-60 gap-(--s4)  bg-(--raised) p-(--s5) text-(length:--fs) text-(--fg) shadow-(--e-pop) ring-0">
        <div className="flex items-baseline justify-between gap-(--s3)">
          <PopoverTitle className="font-semibold">Context</PopoverTitle>
          <span className="text-(length:--fs-sm) text-(--fg2) tabular-nums">{k(used)} of {k(limit)}</span>
        </div>
        <ContextBreakdown used={used} limit={limit} items={items} hasOlder={hasOlder} claude={claude} canReport={Boolean(report)} />
        <div className="flex flex-wrap gap-(--s3)">
          {report && (
            <PopoverPrimitive.Close render={<Button type="button" size="sm" />} disabled={disabled} onClick={report}>
              Run /context
            </PopoverPrimitive.Close>
          )}
          <Button
            type="button"
            size="sm"
            data-ui="composer.compact"
            disabled={disabled || !compact}
            title={compact ? "⌥-click to say what to keep" : compactReason}
            onClick={(event) => {
              if (event.altKey && onCompactDraft) onCompactDraft()
              else compact?.()
            }}
          >
            Compact
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  )
}

function ContextBreakdown({ used, limit, items, hasOlder, claude, canReport }: {
  used: number
  limit: number
  items: ThreadItem[]
  hasOlder: boolean
  claude: boolean
  canReport: boolean
}) {
  // Claude’s ACP update only reports occupancy. Its native /context command has the breakdown.
  const estimated = claude ? undefined : contextParts(items, used, hasOlder)
  const parts = estimated?.parts.map(({ key, tokens }) => ({ ...contextPartInfo[key], tokens, value: `≈ ${k(tokens)}` }))
    ?? [{ name: "Used", color: "var(--context-messages)", tokens: used, value: k(used) }]
  return (
    <>
      <div aria-hidden className="flex h-1.5 gap-px overflow-hidden  bg-(--sunken)">
        {parts.filter((part) => part.tokens > 0).map((part) => (
          <span key={part.name} className="h-full" style={{ width: `${(part.tokens / Math.max(limit, 1)) * 100}%`, background: part.color }} />
        ))}
      </div>
      <dl className="-my-(--s1) flex flex-col text-(length:--fs-sm)">
        {parts.map((part) => (
          <Row key={part.name} color={part.color} name={part.name} value={part.value} />
        ))}
        <Row free name="Free" value={k(Math.max(0, limit - used))} />
      </dl>
      <PopoverDescription className="text-(length:--fs-sm) text-(--fg2)">
        {claude
          ? canReport ? "Claude’s breakdown opens in the chat." : "Claude reports total context usage."
          : estimated?.partial ? "Estimates cover loaded chat history only. The agent reports total usage." : "The agent reports total usage. The breakdown is estimated from chat history."}
      </PopoverDescription>
    </>
  )
}

function Row({ color, free, name, value }: { color?: string; free?: boolean; name: string; value: string }) {
  return (
    <div className="flex h-6 items-center gap-(--s3)">
      <span aria-hidden className={cn("size-2 shrink-0 ", free && "bg-(--sunken) shadow-[inset_0_0_0_.5px_var(--sep)]")} style={color ? { background: color } : undefined} />
      <dt className={cn("min-w-0 flex-1 truncate", free ? "text-(--fg2)" : "text-(--fg)")}>{name}</dt>
      <dd className="text-(--fg2) tabular-nums">{value}</dd>
    </div>
  )
}

