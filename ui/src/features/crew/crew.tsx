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

/** A Squish Lab character. size is any CSS length; row sizes draw the lab's tiny face. */
export function Crew({ seed, traits, state = "idle", size = 96, label, className }: {
  seed: number
  traits?: Traits
  state?: CrewState
  size?: number | string
  label?: string
  className?: string
}) {
  const [ref, visible] = useVisible()
  const tiny = typeof size === "number" ? size <= 32 : size.includes("--av")
  // The markup is built from numbers and fixed words only; no name or other typed text reaches it.
  const svg = build(generate(seed, traits), state, { tiny, lite: tiny, color: traits?.color })
  return (
    <span ref={ref} role={label ? "img" : undefined} aria-label={label} aria-hidden={label ? undefined : true}
      className={cn("ch", visible && "live", className)} data-s={state} style={{ width: size, height: size }}
      dangerouslySetInnerHTML={{ __html: svg }} />
  )
}
