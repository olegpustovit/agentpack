import { useRef, useState, type KeyboardEvent, type PointerEvent } from "react"
import { cn } from "@/lib/utils"

// A pill track that fills to a round thumb, one dot per level. -1 means no level is set (the agent's
// default): no thumb, no fill. Dragging previews; the level is set on release, a key sets it at once.
export function LevelSlider({ label, levels, value, onChange, disabled, className }: {
  label: string
  levels: string[]
  value: number
  onChange: (index: number) => void
  disabled?: boolean
  className?: string
}) {
  const trackRef = useRef<HTMLDivElement>(null)
  const [drag, setDrag] = useState<number>()
  const last = levels.length - 1
  const shown = drag ?? value
  // Stop i sits under the thumb's centre; the thumb is as tall as the track, so the ends stay round.
  const at = (index: number) => `calc(var(--knob) / 2 + (100% - var(--knob)) * ${last > 0 ? index / last : 0})`

  function indexAt(clientX: number) {
    const rect = trackRef.current!.getBoundingClientRect()
    const knob = rect.height
    const ratio = (clientX - rect.left - knob / 2) / Math.max(1, rect.width - knob)
    return Math.round(Math.min(1, Math.max(0, ratio)) * last)
  }
  function onPointerDown(event: PointerEvent<HTMLDivElement>) {
    if (disabled || event.button !== 0) return
    event.currentTarget.setPointerCapture(event.pointerId)
    event.currentTarget.focus()
    setDrag(indexAt(event.clientX))
  }
  function onPointerUp() {
    if (drag === undefined) return
    if (drag !== value) onChange(drag)
    setDrag(undefined)
  }
  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (disabled) return
    const from = Math.max(value, 0)
    const next =
      event.key === "ArrowRight" || event.key === "ArrowUp" ? (value < 0 ? 0 : Math.min(last, from + 1))
      : event.key === "ArrowLeft" || event.key === "ArrowDown" ? Math.max(0, from - 1)
      : event.key === "Home" ? 0
      : event.key === "End" ? last
      : undefined
    if (next === undefined) return
    event.preventDefault()
    if (next !== value) onChange(next)
  }

  return (
    <div
      ref={trackRef}
      role="slider"
      tabIndex={disabled ? -1 : 0}
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={last}
      aria-valuenow={Math.max(shown, 0)}
      aria-valuetext={shown >= 0 ? levels[shown] : "Default"}
      aria-disabled={disabled || undefined}
      data-slot="level-slider"
      data-dragging={drag !== undefined || undefined}
      onPointerDown={onPointerDown}
      onPointerMove={(event) => drag !== undefined && setDrag(indexAt(event.clientX))}
      onPointerUp={onPointerUp}
      onPointerCancel={() => setDrag(undefined)}
      onKeyDown={onKeyDown}
      className={cn(
        "group/slider relative h-(--knob) touch-none rounded-(--r-pill) bg-(--sunken) outline-none [--knob:28px] select-none",
        "focus-visible:ring-3 focus-visible:ring-(--accent-soft) aria-disabled:opacity-50",
        className,
      )}
    >
      {shown >= 0 && (
        <div
          aria-hidden
          className="absolute inset-y-0 left-0 rounded-(--r-pill) bg-(--accent-fill) transition-[width] duration-(--dur-2) ease-(--ease) group-data-dragging/slider:duration-(--dur-1)"
          style={{ width: `calc(${at(shown)} + var(--knob) / 2)` }}
        />
      )}
      {levels.map((level, index) => (
        <span
          key={level}
          aria-hidden
          className={cn(
            "absolute top-1/2 size-1 -translate-1/2 rounded-full transition-colors duration-(--dur-2)",
            index <= shown ? "bg-(--on-accent)/55" : "bg-(--fg3)/45",
          )}
          style={{ left: at(index) }}
        />
      ))}
      {shown >= 0 && (
        <div
          aria-hidden
          className="absolute top-0 size-(--knob) -translate-x-1/2 rounded-full bg-white shadow-[0_1px_3px_oklch(0_0_0/22%),0_0_0_.5px_oklch(0_0_0/14%)] transition-[left] duration-(--dur-2) ease-(--ease) group-data-dragging/slider:duration-(--dur-1)"
          style={{ left: at(shown) }}
        />
      )}
    </div>
  )
}
