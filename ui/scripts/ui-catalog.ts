#!/usr/bin/env bun
// Builds src/generated/ui-catalog.json from data-ui="…" literals.
// Same id may appear many times for one control; lint fails when one id has two different labels.
import { readdir, readFile, writeFile, mkdir } from "node:fs/promises"
import path from "node:path"

const root = path.resolve(import.meta.dirname, "../src")
const out = path.resolve(root, "generated/ui-catalog.json")
const areas = "toolbar|sidebar|row|heading|composer|agent-menu|panel|goal|machine|move|settings"
const attr = new RegExp(String.raw`data-ui=\{?["'\`]([a-z0-9][a-z0-9.-]{0,63})["'\`]\}?`, "g")
const labeled = new RegExp(String.raw`data-ui=\{?["'\`]([a-z0-9][a-z0-9.-]{0,63})["'\`]\}?([^>]*?)(?:data-ui-label="([^"]*)")?`, "g")
// Object values like sessions: "toolbar.view-sessions" — not startsWith("sidebar.library").
const quoted = new RegExp(String.raw`:\s*"(${areas})\.[a-z0-9][a-z0-9.-]{0,55}"`, "g")

const areaName: Record<string, string> = {
  sidebar: "Sidebar",
  row: "Sidebar",
  heading: "Sidebar",
  toolbar: "Toolbar",
  composer: "Composer",
  "agent-menu": "Composer",
  panel: "Requests",
  goal: "Goal",
  machine: "Machine",
  move: "Move",
  settings: "Settings",
}

const labels: Record<string, { area: string; label: string }> = {
  "toolbar.toggle-sidebar": { area: "Toolbar", label: "Toggle sidebar" },
  "toolbar.view-sessions": { area: "Toolbar", label: "Sessions view" },
  "toolbar.view-library": { area: "Toolbar", label: "Library view" },
  "toolbar.view-system": { area: "Toolbar", label: "System view" },
  "toolbar.commands": { area: "Toolbar", label: "Command palette" },
  "toolbar.back": { area: "Toolbar", label: "Back" },
  "sidebar.work": { area: "Sidebar", label: "Work" },
  "sidebar.view-options": { area: "Sidebar", label: "View options" },
  "sidebar.new-session": { area: "Sidebar", label: "New session (+)" },
  "sidebar.pick-agent": { area: "New session", label: "Pick agent" },
  "sidebar.pick-project": { area: "New session", label: "Pick project" },
  "sidebar.new-filters": { area: "New session", label: "Project filters" },
  "sidebar.start-chat": { area: "New session", label: "Start chat" },
  "sidebar.library-discover": { area: "Library", label: "Discover" },
  "panel.ask": { area: "Requests", label: "Answer a question" },
  "panel.permission": { area: "Requests", label: "Answer a permission" },
  "settings.usage": { area: "Settings", label: "Usage" },
  "settings.limits": { area: "Settings", label: "Limits" },
  "settings.topology": { area: "Settings", label: "Topology" },
  "settings.nav-general": { area: "Settings", label: "General" },
  "settings.nav-vault": { area: "Settings", label: "Vault" },
  "settings.nav-notifications": { area: "Settings", label: "Notifications" },
}

function humanize(id: string) {
  const [area, ...rest] = id.split(".")
  const label = rest.join(" ").replace(/-/g, " ").replace(/\b\w/g, (c) => c.toUpperCase()) || id
  return { area: areaName[area ?? ""] ?? (area ? area[0]!.toUpperCase() + area.slice(1) : "Other"), label }
}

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

const found = new Map<string, string>()
const conflicts: string[] = []

for (const file of await files(root)) {
  const text = await readFile(file, "utf8")
  for (const match of text.matchAll(labeled)) {
    const id = match[1]!
    const label = match[3]?.trim() || labels[id]?.label || humanize(id).label
    const prev = found.get(id)
    if (prev && prev !== label) conflicts.push(`${id}: "${prev}" vs "${label}" in ${path.relative(root, file)}`)
    else found.set(id, label)
  }
  // Catch ids without a trailing label attribute the labeled regex might miss.
  for (const match of text.matchAll(attr)) {
    const id = match[1]!
    if (!found.has(id)) found.set(id, labels[id]?.label || humanize(id).label)
  }
  // Maps like { sessions: "toolbar.view-sessions" } still register the control.
  for (const match of text.matchAll(quoted)) {
    const id = match[0]!.replace(/^:\s*"|"$/g, "")
    if (!found.has(id)) found.set(id, labels[id]?.label || humanize(id).label)
  }
}

if (conflicts.length) {
  console.error("duplicate data-ui id with different labels:\n" + conflicts.join("\n"))
  process.exit(1)
}

const catalog = [...found.entries()]
  .sort(([a], [b]) => a.localeCompare(b))
  .map(([id, label]) => {
    const meta = labels[id] ?? humanize(id)
    return { id, area: meta.area, label: labels[id]?.label ?? label }
  })

await mkdir(path.dirname(out), { recursive: true })
await writeFile(out, JSON.stringify(catalog, null, 2) + "\n")
if (process.argv.includes("--check")) {
  // lint mode: already failed on conflicts; success means the catalog is consistent
  console.log(`${catalog.length} ui ids`)
} else {
  console.log(`wrote ${catalog.length} controls to ${path.relative(process.cwd(), out)}`)
}
