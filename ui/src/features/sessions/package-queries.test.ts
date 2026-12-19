// @vitest-environment node

import { describe, expect, it } from "vitest"
import { parseCatalog, parseProjectArtifacts } from "./package-queries"

describe("parseProjectArtifacts", () => {
  it("reads local items, extraction settings, receipts with module, and Go null slices", () => {
    const result = parseProjectArtifacts({
      directory: "/work/trustmind",
      items: [{
        id: "skill:investigate",
        kind: "skill",
        name: "investigate",
        paths: [".claude/skills/investigate"],
        content_hash: "sha256-tree-v2:abc",
        blockers: null,
        duplicates: [{ module: "github.com/acme/bundle", commit: "c058b4aa", match: "exact" }],
        saved: [{ id: "9c9c", name: "trustmind-eng", revision: "rev1", state: "changed" }],
      }],
      extracted: [{
        id: "receipt-1",
        module: "library/9c9c",
        name: "trustmind-eng",
        revision: "rev1",
        paths: [".claude/skills/scout"],
        content_hash: "sha256-tree-v2:def",
      }],
      extraction: { allowed: true },
      duplicate_check: "incomplete",
    })
    expect(result.items[0]?.blockers).toEqual([])
    expect(result.items[0]?.saved[0]?.state).toBe("changed")
    expect(result.extracted?.[0]).toMatchObject({ id: "receipt-1", module: "library/9c9c" })
    expect(result.extraction.allowed).toBe(true)
    expect(result.duplicate_check).toBe("incomplete")
  })

  it("rejects unknown artifact kinds, duplicate matches and saved states", () => {
    const base = { directory: "/work/a", extraction: { allowed: false } }
    expect(() => parseProjectArtifacts({ ...base, items: [{ id: "x", kind: "rule", name: "r" }] })).toThrow("kind")
    expect(() => parseProjectArtifacts({
      ...base,
      items: [{ id: "skill:a", kind: "skill", name: "a", duplicates: [{ module: "m", commit: "c", match: "other" }] }],
    })).toThrow("match")
    expect(() => parseProjectArtifacts({
      ...base,
      items: [{ id: "skill:a", kind: "skill", name: "a", saved: [{ id: "1", name: "n", revision: "r", state: "stale" }] }],
    })).toThrow("state")
  })
})

describe("parseCatalog", () => {
  it("reads Library plugin entries with library_id, revision and commit", () => {
    const catalog = parseCatalog({
      items: [
        {
          kind: "plugin",
          name: "trustmind-eng",
          source: "Library",
          spec: "library/9c9c",
          library_id: "9c9c",
          revision: "rev1",
          commit: "deadbeef",
          description: "2 skills saved from trustmind",
        },
        { kind: "unknown", name: "ignored" },
      ],
      sources: [{ name: "Library", count: 1 }],
    })
    expect(catalog.items).toHaveLength(1)
    expect(catalog.items[0]).toMatchObject({
      kind: "plugin",
      source: "Library",
      spec: "library/9c9c",
      library_id: "9c9c",
      revision: "rev1",
      commit: "deadbeef",
    })
    expect(catalog.sources).toEqual([{ name: "Library", count: 1, error: undefined }])
  })
})
