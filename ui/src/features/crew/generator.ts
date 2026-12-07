// The builder's few choices, expressed as the lab's own traits laid over a seed.
import { MOTION, cute, generate as roll, type Params } from "./squish"

export const COLORS = ["tangerine", "cobalt", "violet", "aqua", "pink", "tomato", "sun"] as const
export type Traits = Partial<Params> & { color?: (typeof COLORS)[number] }

const plain: Partial<Params> = { lobes: 0, peak: 0, ears: "none", muzzle: false, arms: false, legs: false, antenna: false, sats: 0, top: "none", spin: 0 }
export const BODY = {
  round: { ...plain, squash: 0.05 },
  puff: { ...plain, lobes: 6, lobeSize: 0.46, lobeSpread: 0.9, spin: 0.35, top: "leaf" },
  bear: { ...plain, ears: "round", muzzle: true, squash: 0.15 },
  drop: { ...plain, peak: 1, squash: -0.1 },
  sprite: { ...plain, arms: true, antenna: true },
  waddle: { ...plain, legs: true, squash: 0.25, top: "sprout" },
  orbit: { ...plain, sats: 1, satMode: "orbit" },
} satisfies Record<string, Partial<Params>>
export const EYES = {
  big: { eyeSize: 0.19, eyeGap: 0.38, lid: 0 },
  wide: { eyeSize: 0.155, eyeGap: 0.58, lid: 0 },
  small: { eyeSize: 0.13, eyeGap: 0.48, lid: 0 },
  sleepy: { eyeSize: 0.17, eyeGap: 0.46, lid: 0.42 },
} satisfies Record<string, Partial<Params>>
export const MOUTHS = ["smile", "o", "wavy", "blep", "smirk"] as const
export const MOTIONS = MOTION

export const generate = (seed: number, { color: _, ...traits }: Traits = {}) => cute({ ...roll(seed), ...traits, seed })
