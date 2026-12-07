export type Params = {
  seed: number; name: string; hue: number; size: number; squash: number; lobes: number; lobeSize: number; lobeSpread: number; lumpy: number; peak: number
  ears: "none" | "round" | "cat"; arms: boolean; legs: boolean; antenna: boolean; sats: number; satMode: "orbit" | "drift" | "rise"; accent: boolean
  float: number; speed: number; chaos: number; merge: number; spin: number; eyeSize: number; eyeGap: number; eyeY: number; lid: number; gaze: number; blink: number
  mouth: "smile" | "cat" | "o" | "wavy" | "blep" | "smirk" | "none"; mouthSize: number; tilt: number; eyeTilt: number; mouthShift: number
  blush: number; top: "none" | "leaf" | "sprout" | "curl"; muzzle: boolean; shade: number
}
export function generate(seed: number): Params
export function cute(params: Params): Params
export function build(params: Params, state: string, options?: { tiny?: boolean; lite?: boolean; color?: string }): string
export const CREW: Params[]
export const MOTION: Record<"Stable" | "Floaty" | "Jittery", Partial<Params>>
export function mul(seed: number): () => number
