import { describe, expect, it } from "vitest"
import {
  filterGithubRepos,
  githubCloneMachines,
  githubNote,
  githubStartLabel,
  mergeGithubRepos,
  normalizeGithubOrigin,
  readGithubAccounts,
  readGithubBranches,
  readGithubCheckout,
  readGithubRepos,
  type GithubListedRepo,
} from "./github-source"

const listed = (owner: string, name: string, accounts: string[], pushed_at = "2026-01-01T00:00:00Z"): GithubListedRepo => ({
  owner,
  name,
  private: false,
  default_branch: "main",
  clone_url: `https://github.com/${owner}/${name}.git`,
  pushed_at,
  accounts,
})

describe("github source readers", () => {
  it("reads accounts, repos, branches and checkout shapes", () => {
    expect(readGithubAccounts({
      accounts: [{ id: "1", login: "octo", name: "Octo", owners: ["octo", "acme"] }],
    })).toEqual([{ id: "1", login: "octo", name: "Octo", owners: ["octo", "acme"] }])
    expect(readGithubRepos({
      repos: [{ owner: "octo", name: "app", private: true, default_branch: "dev", clone_url: "https://github.com/octo/app.git", pushed_at: "t" }],
      next: "cursor",
    }).next).toBe("cursor")
    expect(readGithubBranches({ branches: ["dev", "main"], default_branch: "dev" }).default_branch).toBe("dev")
    expect(readGithubCheckout({ path: "/work/app", reuse: true })).toEqual({ path: "/work/app", reuse: true })
  })
})

describe("github source helpers", () => {
  it("normalizes origins the way Found vs On GitHub dedupe needs", () => {
    expect(normalizeGithubOrigin("https://github.com/Octo/App.git")).toBe("github.com/octo/app")
    expect(normalizeGithubOrigin("git@github.com:octo/app.git")).toBe("github.com/octo/app")
  })

  it("merges accounts, sorts by push time, filters exclusions and empty-query limit", () => {
    const merged = mergeGithubRepos([
      { account: "a", repos: [
        { ...listed("octo", "old", []), pushed_at: "2026-01-01T00:00:00Z", clone_url: "https://github.com/octo/old.git", private: false, default_branch: "main", owner: "octo", name: "old" },
        { ...listed("octo", "new", []), pushed_at: "2026-02-01T00:00:00Z", clone_url: "https://github.com/octo/new.git", private: false, default_branch: "main", owner: "octo", name: "new" },
      ], next: "n" },
      { account: "b", repos: [
        { ...listed("octo", "new", []), pushed_at: "2026-02-01T00:00:00Z", clone_url: "https://github.com/octo/new.git", private: false, default_branch: "main", owner: "octo", name: "new" },
      ] },
    ])
    expect(merged.next).toBe(true)
    expect(merged.repos.map((repo) => repo.name)).toEqual(["new", "old"])
    expect(merged.repos[0]?.accounts).toEqual(["a", "b"])
    const exclude = new Set([normalizeGithubOrigin("https://github.com/octo/old.git")])
    expect(filterGithubRepos(merged.repos, { query: "", excludeOrigins: exclude, emptyLimit: 5 }).map((repo) => repo.name)).toEqual(["new"])
    expect(filterGithubRepos(merged.repos, { query: "x", excludeOrigins: exclude }).map((repo) => repo.name)).toEqual(["new"])
  })

  it("labels start and describes reuse vs clone", () => {
    expect(githubStartLabel(false)).toBe("Clone and start chat")
    expect(githubStartLabel(true)).toBe("Start chat")
    expect(githubNote(true, "Birch", "octo")).toContain("existing checkout")
    expect(githubNote(false, "Birch", "octo")).toContain("@octo")
  })

  it("names machines that already have the repo origin", () => {
    expect(githubCloneMachines(listed("octo", "app", ["a"]), [
      { machineName: "Birch", row: { git: { origin: "https://github.com/octo/app.git" } } },
      { machineName: "Birch", row: { git: { origin: "git@github.com:octo/app.git" } } },
      { machineName: "Air", row: { git: { origin: "https://github.com/other/app.git" } } },
    ])).toEqual(["Birch"])
  })
})
