import { useEffect, useRef, useState } from "react"
import { cn } from "@/lib/utils"
import { generate, type Traits } from "./generator"
import { build } from "./squish"
import "./crew.css"

export type CrewState = "idle" | "working" | "needs" | "done" | "asleep"

// Motion only while on screen; the stylesheet pauses everything else.
function useVisible() {
  const ref = useRef<HTMLSpanElement>(null)
  const [visible, setVisible] = useState(false)
  useEffect(() => {
    const observer = new IntersectionObserver(([entry]) => setVisible(Boolean(entry?.isIntersecting)))
    if (ref.current) observer.observe(ref.current)
    return () => observer.disconnect()
  }, [])
  return [ref, visible] as const
}

/** A Squish Lab character: a built-in agent wears its brand colour, a crew agent its seed's hue. Up to 48px only a working one moves. */
export function Crew({ seed, traits, harness, state = "idle", size = 96, label, className }: {
  seed: number
  traits?: Traits
  harness?: string
  state?: CrewState
  size?: number
  label?: string
  className?: string
}) {
  const [ref, visible] = useVisible()
  const tiny = size <= 32
  const still = size <= 48
  // The markup is built from numbers and fixed words only; no name or other typed text reaches it.
  const svg = build(generate(seed, traits), state, { tiny, color: harness === "agent" ? "cursor" : harness })
  return (
    <span ref={ref} role={label ? "img" : undefined} aria-label={label} aria-hidden={label ? undefined : true}
      className={cn("ch", still && "still", visible && "live", className)} data-s={state} style={{ width: size, height: size }}
      dangerouslySetInnerHTML={{ __html: svg }} />
  )
}
