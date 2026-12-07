// The builder's few choices, expressed as the lab's own traits laid over a seed.
import { cute, generate as roll, type Params } from "./squish"

export type Traits = Partial<Params>

const plain: Traits = { lobes: 0, peak: 0, ears: "none", muzzle: false, arms: false, legs: false, antenna: false, sats: 0, spin: 0 }
export const BODY = {
  round: { ...plain, squash: 0.05 },
  puff: { ...plain, lobes: 6, lobeSize: 0.46, lobeSpread: 0.9, spin: 0.35 },
  bear: { ...plain, ears: "round", muzzle: true, squash: 0.15 },
  drop: { ...plain, peak: 1, squash: -0.1 },
  sprite: { ...plain, arms: true, antenna: true },
  waddle: { ...plain, legs: true, squash: 0.25 },
  orbit: { ...plain, sats: 1, satMode: "orbit" },
} satisfies Record<string, Traits>
export const EYES = {
  big: { eyeSize: 0.19, eyeGap: 0.38, lid: 0 },
  wide: { eyeSize: 0.155, eyeGap: 0.58, lid: 0 },
  small: { eyeSize: 0.13, eyeGap: 0.48, lid: 0 },
  sleepy: { eyeSize: 0.17, eyeGap: 0.46, lid: 0.42 },
} satisfies Record<string, Traits>
export const MOUTHS = ["smile", "cat", "o", "wavy", "blep", "smirk"] as const

// Flat Galley drawing: no leaves, one colour (satellites too), the same single shade on every character.
export const generate = (seed: number, traits: Traits = {}) => cute({ ...roll(seed), ...traits, seed, top: "none", accent: false, shade: 0.7 })
