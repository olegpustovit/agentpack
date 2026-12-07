// bun squish.check.mjs [lab.html]: every seed draws the lab's exact SVG once colours are masked.
import { readFileSync } from "node:fs"
import assert from "node:assert"
import * as port from "./squish.js"
const html = readFileSync(process.argv[2] ?? `${process.env.HOME}/.cache/art-crew/lab.html`, "utf8")
const source = html.slice(html.indexOf("const mul=a=>"), html.indexOf("// ---------- app ----------"))
const lab = new Function(source + "return {generate,cute,build,CREW}")()
const mask = (svg) => svg.replace(/oklch\([^)]*\)/g, "C").replace(/(g|sq)\d+/g, "ID")
const seeds = [...Array(2000).keys()]
for (const state of ["idle", "working", "needs", "done", "asleep"]) {
  for (const [i, p] of lab.CREW.entries()) assert.equal(mask(port.build(port.CREW[i], state)), mask(lab.build(p, state)))
  for (const s of seeds) assert.equal(mask(port.build(port.cute(port.generate(s)), state)), mask(lab.build(lab.cute(lab.generate(s)), state)), `seed ${s} ${state}`)
}
console.log("same shapes:", lab.CREW.length, "crew +", seeds.length, "seeds x 5 states")
