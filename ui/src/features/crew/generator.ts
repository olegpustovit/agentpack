// Squish Lab's seeded generator, ported. A character is a seed plus the few traits a person picks.
export const COLORS = ["tangerine", "cobalt", "violet", "aqua", "pink", "tomato", "sun"] as const
export const BODIES = ["round", "puff", "bear", "drop", "sprite", "waddle", "orbit"] as const
export const EYES = ["big", "wide", "small", "sleepy"] as const
export const MOUTHS = ["smile", "o", "wavy", "blep", "smirk"] as const
export const MOTIONS = ["stable", "floaty", "jittery"] as const
export type Traits = {
  color?: (typeof COLORS)[number]
  body?: (typeof BODIES)[number]
  eyes?: (typeof EYES)[number]
  mouth?: (typeof MOUTHS)[number]
  motion?: (typeof MOTIONS)[number]
}

export const mulberry = (seed: number) => () => {
  let a = (seed = (seed + 0x6d2b79f5) | 0)
  let t = Math.imul(a ^ (a >>> 15), 1 | a)
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296
}

const shapes = {
  size: 1, squash: 0, lobes: 0, lobeSize: 0.4, lobeSpread: 0.85, spin: 0, peak: 0,
  ears: false, muzzle: false, arms: false, legs: false, antenna: false, sats: 0, leaf: false,
}
const BODY: Record<(typeof BODIES)[number], Partial<typeof shapes>> = {
  round: { squash: 0.05 },
  puff: { lobes: 6, lobeSize: 0.46, lobeSpread: 0.9, spin: 0.35, leaf: true },
  bear: { ears: true, muzzle: true, squash: 0.15 },
  drop: { peak: 1, squash: -0.1 },
  sprite: { arms: true, antenna: true },
  waddle: { legs: true, squash: 0.25 },
  orbit: { sats: 1 },
}
const EYE = {
  big: { eyeSize: 0.19, eyeGap: 0.38, lid: 0 },
  wide: { eyeSize: 0.155, eyeGap: 0.58, lid: 0 },
  small: { eyeSize: 0.13, eyeGap: 0.48, lid: 0 },
  sleepy: { eyeSize: 0.17, eyeGap: 0.46, lid: 0.42 },
}
const MOTION = {
  stable: { float: 0.15, speed: 0.7, chaos: 0.1, merge: 0.75 },
  floaty: { float: 0.85, speed: 0.5, chaos: 0.6, merge: 0.95 },
  jittery: { float: 0.35, speed: 1.8, chaos: 0.9, merge: 0.5 },
}

// Guardrails from the lab: round matching eyes set low and wide, capped wonk.
export function generate(seed: number, traits: Traits = {}) {
  const r = mulberry(seed)
  const pick = <T,>(list: readonly T[]) => list[(r() * list.length) | 0]!
  const between = (a: number, b: number) => +(a + (b - a) * r()).toFixed(3)
  const color = pick(COLORS), body = pick(BODIES), eyes = pick(EYES), mouth = pick(MOUTHS), motion = pick(MOTIONS)
  const wonk = {
    lumpy: between(0, 0.5), eyeY: between(0.06, 0.2), tilt: between(-9, 9), eyeTilt: between(-0.06, 0.06),
    mouthShift: between(-0.2, 0.2), mouthSize: between(0.85, 1.2), blush: between(0.55, 0.9), gaze: between(0, 0.7), blink: between(0.3, 0.9),
  }
  const chosen = { color, body, eyes, mouth, motion, ...traits }
  const p = { seed, ...chosen, ...wonk, ...shapes, ...BODY[chosen.body], ...EYE[chosen.eyes], ...MOTION[chosen.motion] }
  p.eyeGap = Math.max(p.eyeGap, p.eyeSize * 1.7)
  if (p.muzzle) p.eyeY = Math.min(p.eyeY, 0.14)
  return p
}
export type Genome = ReturnType<typeof generate>
