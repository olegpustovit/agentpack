import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { glob } from "node:fs/promises"
// @ts-expect-error -- @babel/core ships no types, as in check-compiler.ts.
import { parseSync, types } from "@babel/core"
import type { File, Node } from "@babel/types"

const progressLabel = /[A-Z][a-z]+ing[^"`]*…/

function violations(file: string, source: string) {
  const tsx = file.endsWith(".tsx")
  const ast: File = parseSync(source, {
    filename: file,
    babelrc: false,
    configFile: false,
    parserOpts: { plugins: tsx ? ["typescript", "jsx"] : ["typescript"] },
  })
  const findings: { rule: string; line: number; entry: string }[] = []
  types.traverseFast(ast, (node: Node) => {
    if (!node.loc) return
    const line = node.loc.start.line
    const report = (rule: string) => {
      const snippet = source.slice(node.start ?? 0, node.end ?? 0).replace(/\s+/g, " ").trim()
      findings.push({ rule, line, entry: rule + " " + snippet })
    }

    if (!file.startsWith("src/components/kit/") && node.type === "JSXOpeningElement" &&
        node.name.type === "JSXIdentifier" && node.name.name === "Spinner") {
      report("spinner")
    }
    if (tsx) {
      if ((node.type === "StringLiteral" || node.type === "JSXText") && progressLabel.test(node.value)) {
        report("label")
      }
      if (node.type === "TemplateLiteral" && progressLabel.test(node.quasis.map(({ value }) => value.cooked ?? value.raw).join(" "))) {
        report("label")
      }
    }
    if (node.type === "CallExpression" && types.matchesPattern(node.callee, "hud.error") && node.arguments.length < 3) {
      report("cause")
    }
  })
  return findings
}

assert.deepEqual(violations("src/example.tsx", [
  "// <Spinner /> and 'Saving…' in comments are ignored",
  'const view = <Spinner aria-label="Saving…" />',
  'const label = `Loading ${name}…`',
  'hud.error("request failed", () => retry(1, 2),',
  '  cause,',
  ')',
  'hud.error("request failed", retry)',
].join("\n")).map(({ rule }) => rule), ["spinner", "label", "label", "cause"])

const allowlist = readFileSync(new URL("states-allowlist.txt", import.meta.url), "utf8").split(/\r?\n/).filter(Boolean)
const newViolations: string[] = []
for await (const path of glob("src/**/*.{ts,tsx}")) {
  if (path.endsWith(".d.ts")) continue
  const file = path.replaceAll("\\", "/")
  for (const { line, entry } of violations(file, readFileSync(path, "utf8"))) {
    const allowed = allowlist.indexOf(file + ":" + entry)
    if (allowed === -1) newViolations.push(file + ":" + line + " " + entry)
    else allowlist.splice(allowed, 1)
  }
}

if (newViolations.length) {
  console.error("New UI state violations (use Working for spinners, remove progress labels, and pass the cause as the third hud.error argument):\n" + newViolations.sort().join("\n"))
}
if (allowlist.length) {
  console.error("Remove stale entries from scripts/states-allowlist.txt:\n" + allowlist.join("\n"))
}
if (newViolations.length || allowlist.length) process.exitCode = 1
