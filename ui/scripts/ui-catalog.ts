#!/usr/bin/env bun
// Builds src/generated/ui-catalog.json from data-ui="…" literals (sorted unique ids).
import { readdir, readFile, writeFile, mkdir } from "node:fs/promises"
import path from "node:path"

const root = path.resolve(import.meta.dirname, "../src")
const out = path.resolve(root, "generated/ui-catalog.json")
const attr = /data-ui=\{?["'`]([a-z0-9][a-z0-9.-]{0,63})["'`]\}?/g
// Object values like sessions: "toolbar.view-sessions".
const quoted = /:\s*"(toolbar|sidebar|row|heading|composer|agent-menu|panel|goal|machine|move|settings|request)\.[a-z0-9][a-z0-9.-]{0,55}"/g

async function files(dir: string): Promise<string[]> {
  const entries = await readdir(dir, { withFileTypes: true })
  const out: string[] = []
  for (const entry of entries) {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      if (entry.name === "generated" || entry.name === "demo") continue
      out.push(...await files(full))
    } else if (/\.(tsx?|jsx?)$/.test(entry.name)) out.push(full)
  }
  return out
}

const found = new Set<string>()
for (const file of await files(root)) {
  const text = await readFile(file, "utf8")
  for (const match of text.matchAll(attr)) found.add(match[1]!)
  for (const match of text.matchAll(quoted)) found.add(match[0]!.replace(/^:\s*"|"$/g, ""))
}
const catalog = [...found].sort((a, b) => a.localeCompare(b))
const body = JSON.stringify(catalog, null, 2) + "\n"

if (process.argv.includes("--check")) {
  const current = await readFile(out, "utf8").catch(() => "")
  if (current !== body) {
    console.error("run bun scripts/ui-catalog.ts")
    process.exit(1)
  }
  console.log(`${catalog.length} ui ids`)
} else {
  await mkdir(path.dirname(out), { recursive: true })
  await writeFile(out, body)
  console.log(`wrote ${catalog.length} controls to ${path.relative(process.cwd(), out)}`)
}
