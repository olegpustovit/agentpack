import { useEffect, useId, useRef, useState, type CSSProperties, type ReactNode } from "react"
import { cn } from "@/lib/utils"
import { generate, mulberry, type Genome, type Traits } from "./generator"
import "./crew.css"

export type CrewState = "idle" | "working" | "needs" | "done" | "asleep"

type Ball = { x: number; y: number; r: number; dx: number; dy: number; d: number; dl: number }
const n = (v: number) => +v.toFixed(2)
const vars = (record: Record<string, string>) => record as CSSProperties

// The metaball layout: every circle, then a fit into the frame.
function layout(p: Genome) {
  const r = mulberry(p.seed * 7919 + 13)
  const R = 24 * p.size
  const ball = (x: number, y: number, rad: number, k = 1, dirx = x, diry = y): Ball => {
    const a = Math.atan2(diry, dirx) + (r() - 0.5) * Math.PI * 2 * p.chaos
    const amp = p.float * R * 0.1 * k * (1 + p.chaos * r())
    const d = (1.8 + r() * 1.6 * p.chaos) / p.speed
    return { x, y, r: rad, dx: amp * Math.cos(a), dy: amp * Math.sin(a), d, dl: -r() * d }
  }
  const sq = p.squash
  const balls = [ball(0, 0, R * (1 - Math.abs(sq) * 0.4), 0.4)]
  if (sq > 0.04) balls.push(ball(-R * sq * 1.1, R * sq * 0.3, R * (1 - sq * 0.5), 0.6), ball(R * sq * 1.1, R * sq * 0.3, R * (1 - sq * 0.5), 0.6))
  if (sq < -0.04) balls.push(ball(0, R * sq * 1.2, R * (1 + sq * 0.6), 0.6))
  const lobes: Ball[] = []
  const a0 = r() * Math.PI * 2
  for (let i = 0; i < p.lobes; i++) {
    const a = a0 + (i * Math.PI * 2) / p.lobes + (r() - 0.5) * p.lumpy * 0.5
    lobes.push(ball(Math.cos(a) * R * p.lobeSpread, Math.sin(a) * R * p.lobeSpread, R * p.lobeSize * (1 + (r() - 0.5) * p.lumpy * 0.5)))
  }
  for (let i = 0; i < Math.round(p.lumpy * 4); i++) {
    const a = r() * Math.PI * 2
    const dist = R * (0.62 + r() * 0.22)
    balls.push(ball(Math.cos(a) * dist, Math.sin(a) * dist, R * (0.24 + r() * 0.16), 0.8))
  }
  if (p.peak) [[0.55, 0.75], [0.36, 1.13], [0.2, 1.5]].forEach(([rad, y], i) => balls.push(ball(R * 0.1 * i, -R * y!, R * rad!, 1 + i * 0.6, 0, -1)))
  if (p.ears) balls.push(ball(-R * 0.72, -R * 0.75, R * 0.33, 0.3), ball(R * 0.72, -R * 0.75, R * 0.33, 0.3))
  if (p.arms) balls.push(ball(-R * 1.12, R * 0.12, R * 0.3, 2.2, -1, 0), ball(R * 1.12, R * 0.12, R * 0.3, 2.2, 1, 0))
  if (p.legs) {
    const left = ball(-R * 0.45, R * 1.18, R * 0.28, 1.2, 0, 1)
    const right = ball(R * 0.45, R * 1.18, R * 0.28, 1.2, 0, 1)
    balls.push(left, { ...right, d: left.d, dl: left.dl - left.d })
  }
  if (p.antenna) balls.push(ball(0, -R * 1.32, R * 0.25, 2, 0, -1))
  const sats = Array.from({ length: p.sats }, () => {
    const rad = R * (0.2 + r() * 0.08)
    const d = (3 + r() * 2.5) / p.speed
    return { r: rad, ax: R * (1.3 + r() * 0.3), ay: R * (0.22 + r() * 0.2), d, dl: -r() * d }
  })
  const all = [...balls, ...lobes]
  const x0 = Math.min(...all.map((b) => b.x - b.r), ...sats.map((s) => -s.ax - s.r))
  const x1 = Math.max(...all.map((b) => b.x + b.r), ...sats.map((s) => s.ax + s.r))
  const top = Math.min(...all.map((b) => b.y - b.r))
  const y0 = top - (p.leaf ? R * 0.45 : 0)
  const y1 = Math.max(...all.map((b) => b.y + b.r))
  const scale = Math.min(1.15, 78 / (y1 - y0), 82 / (x1 - x0))
  return { R, balls, lobes, sats, top: top + 2.5, transform: `translate(${n(50 - ((x0 + x1) / 2) * scale)} ${n(90 - y1 * scale)}) scale(${n(scale)})` }
}

function Face({ p, state, R, tiny }: { p: Genome; state: CrewState; R: number; tiny: boolean }) {
  // At row sizes the eyes carry the character, so they grow and the small features drop.
  const e0 = p.eyeSize * R * (tiny ? 1.35 : 1)
  const er = e0 * (state === "needs" ? 1.22 : state === "working" ? 0.9 : 1)
  const gap = Math.max(p.eyeGap * R, e0 * (tiny ? 1.45 : 1.7))
  const ey = p.eyeY * R
  const eyes = [[-gap, ey - p.eyeTilt * R], [gap, ey + p.eyeTilt * R]] as const
  const lid = p.lid > 0 && (state === "idle" || state === "working")
  const arc = (cx: number, cy: number, up: boolean) => {
    const w = er * 0.95
    return <path key={cx} className="ln" style={{ strokeWidth: tiny ? 4 : 2.2 }} d={`M${n(cx - w)} ${n(cy + (up ? 0.8 : 0))} Q${n(cx)} ${n(cy + (up ? -w * 0.75 : w * 0.65))} ${n(cx + w)} ${n(cy + (up ? 0.8 : 0))}`} />
  }
  const smile = <path className="ln" d="M-2.8 0 Q0 3 2.8 0" />
  const mouths: Record<Genome["mouth"], ReactNode> = {
    smile,
    o: <ellipse className="ink" cy="1" rx="1.4" ry="1.8" />,
    wavy: <path className="ln" d="M-3.5 1 q1.2 -1.6 2.35 0 q1.2 1.6 2.35 0 q1.2 -1.6 2.35 0" />,
    blep: <>{smile}<path fill="#ff9db4" d="M.3 1.2 q1.5 3.8 3 0Z" /></>,
    smirk: <path className="ln" d="M-2.6 .8 Q.5 2.8 3.2 -1.3" />,
  }
  const mouth = state === "needs" ? <ellipse className="ink" cy="1.6" rx="1.7" ry="2.1" />
    : state === "working" ? <ellipse className="ink chew" cy=".8" rx="1.4" ry="1.4" />
    : state === "done" ? <><path className="ink" d="M-3.2 0 Q0 6 3.2 0Z" /><path fill="#ff9db4" d="M-1.6 3.4 Q0 1.6 1.6 3.4 Q0 4.6 -1.6 3.4Z" /></>
    : state === "asleep" ? <ellipse className="ink" cy=".8" rx="1.2" ry=".9" />
    : mouths[p.mouth]
  const mx = p.mouthShift * R * 0.4
  const my = ey + e0 * 1.25 + 1.2
  const blush = Math.min(1, p.blush * { idle: 1, working: 0.7, needs: 0.9, done: 1.2, asleep: 0.8 }[state])
  return (
    <g transform={`rotate(${p.tilt})`}>
      {p.muzzle && !tiny && <>
        <ellipse className="muzzle" cx={n(mx)} cy={n(my - 0.6)} rx={n(gap * 0.6)} ry={n(gap * 0.42)} />
        <ellipse className="ink" cx={n(mx)} cy={n(my - 2.4)} rx="1.6" ry="1.1" />
      </>}
      {state === "done" || state === "asleep" ? eyes.map(([cx, cy]) => arc(cx, cy, state === "done")) : (
        <g className={cn(state === "idle" && "gaze")} style={vars({ "--gx": `${n(p.gaze * er * 0.5)}px`, "--gy": `${n(p.gaze * er * 0.32)}px` })}>
          {eyes.map(([cx, cy], i) => (
            <g key={i} className="eye" style={vars({ "--bd": `${n(2.4 + (1 - p.blink) * 7)}s` })}>
              <circle className="ink" cx={n(cx)} cy={n(cy)} r={n(er)} />
              {!lid && <circle fill="#fff" cx={n(cx + er * 0.32)} cy={n(cy - er * 0.34)} r={n(er * 0.27)} />}
              {lid && <>
                <rect className="skin" x={n(cx - er - 1)} y={n(cy - er - 1.2)} width={n(2 * er + 2)} height={n(2 * er * p.lid + 1.2)} />
                <path className="ln" d={`M${n(cx - er - 0.3)} ${n(cy - er + 2 * er * p.lid)} H${n(cx + er + 0.3)}`} />
              </>}
            </g>
          ))}
        </g>
      )}
      {!tiny && <>
        {eyes.map(([cx, cy], i) => <ellipse key={i} fill="#ff8fb0" opacity={n(blush)} cx={n(cx + (i ? er : -er) * 0.7)} cy={n(cy + er + 2.6)} rx={n(e0 * 1.05)} ry={n(e0 * 0.6)} />)}
        <g transform={`translate(${n(mx)} ${n(my)}) scale(${p.mouthSize})`}>{mouth}</g>
      </>}
    </g>
  )
}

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

/** A Squish Lab character. size is any CSS length; numbers up to 32 draw the simplified face. */
export function Crew({ seed, traits, state = "idle", size = 96, label, className }: {
  seed: number
  traits?: Traits
  state?: CrewState
  size?: number | string
  label?: string
  className?: string
}) {
  const id = useId().replace(/[^a-z0-9]/gi, "")
  const [ref, visible] = useVisible()
  const p = generate(seed, traits)
  const tiny = typeof size === "number" ? size <= 32 : size.includes("--av")
  const { R, balls, lobes, sats, top, transform } = layout(p)
  // One definition of the blob, painted twice: the cel shade, then the lit copy shifted up and left.
  const circle = (b: Ball, key: number) => (
    <circle key={key} className={tiny ? undefined : "ball"} cx={n(b.x)} cy={n(b.y)} r={n(b.r)}
      style={tiny ? undefined : vars({ "--dx": `${n(b.dx)}px`, "--dy": `${n(b.dy)}px`, "--d": `${n(b.d)}s`, "--dl": `${n(b.dl)}s` })} />
  )
  const blob = (
    <>
      {balls.map(circle)}
      <g className={cn(!tiny && p.spin > 0 && "spin")} style={vars({ "--d": `${n(16 / (p.spin * 2 + 0.2) / p.speed)}s` })}>{lobes.map(circle)}</g>
      {sats.map((s, i) => (
        <g key={i} className="ox" style={vars({ "--ax": `${n(s.ax)}px`, "--ay": `${n(s.ay)}px`, "--d": `${n(s.d)}s`, "--dl": `${n(s.dl)}s` })}>
          <g className="oy"><circle cx={tiny ? n(s.ax * 0.9) : 0} cy={tiny ? n(-s.ay * 2) : 0} r={n(s.r)} /></g>
        </g>
      ))}
    </>
  )
  return (
    <span ref={ref} role={label ? "img" : undefined} aria-label={label} aria-hidden={label ? undefined : true}
      className={cn("crew", tiny && "tiny", visible && "live", className)} data-s={state}
      style={{ width: size, height: size, ...vars({ "--c": `var(--id-${p.color})` }) }}>
      <svg viewBox="5 8 90 86">
        <defs>
          <filter id={id} x="-60%" y="-60%" width="220%" height="220%" colorInterpolationFilters="sRGB">
            <feGaussianBlur stdDeviation={n(tiny ? 2 : 2 + p.merge * 2.6)} />
            <feColorMatrix values="1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  0 0 0 24 -10" />
          </filter>
        </defs>
        <g className="body">
          <g transform={transform}>
            <g className="shade" filter={`url(#${id})`}>{blob}</g>
            <g className="lit" filter={`url(#${id})`}>{blob}</g>
            {p.leaf && !tiny && <path className="leaf" d={`M0 ${n(top)} q-1 -5 2 -8 q8 -7 14 -2 q-7 7 -14 2`} />}
            <g className="face"><Face p={p} state={state} R={R} tiny={tiny} /></g>
          </g>
        </g>
        {state === "asleep" && !tiny && <><text className="z" x="76" y="24">z</text><text className="z z2" x="85" y="16">z</text></>}
      </svg>
    </span>
  )
}
