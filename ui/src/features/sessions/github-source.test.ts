import { describe, expect, it } from "vitest"
import {
  githubNote,
  githubStartLabel,
  groupReposByOwner,
  pickGithubAccount,
  readGithubAccounts,
  readGithubBranches,
  readGithubCheckout,
  readGithubRepos,
  type GithubRepo,
} from "./github-source"

const repo = (owner: string, name: string): GithubRepo => ({
  owner,
  name,
  private: false,
  default_branch: "main",
  clone_url: `https://github.com/${owner}/${name}.git`,
  pushed_at: "2026-01-01T00:00:00Z",
})

describe("github source readers", () => {
  it("reads accounts, repos, branches and checkout shapes", () => {
    expect(readGithubAccounts({
      accounts: [{ id: "1", login: "octo", name: "Octo", owners: ["octo", "acme"] }],
    })).toEqual([{ id: "1", login: "octo", name: "Octo", owners: ["octo", "acme"] }])
    expect(readGithubRepos({
      repos: [{ owner: "octo", name: "app", private: true, default_branch: "dev", clone_url: "https://github.com/octo/app.git", pushed_at: "t" }],
      next: "cursor",
    })).toEqual({
      repos: [{ owner: "octo", name: "app", private: true, default_branch: "dev", clone_url: "https://github.com/octo/app.git", pushed_at: "t" }],
      next: "cursor",
    })
    expect(readGithubBranches({ branches: ["dev", "main"], default_branch: "dev" })).toEqual({
      branches: ["dev", "main"],
      default_branch: "dev",
    })
    expect(readGithubCheckout({ path: "/work/app", reuse: true })).toEqual({ path: "/work/app", reuse: true })
  })

  it("rejects a malformed accounts payload", () => {
    expect(() => readGithubAccounts({ accounts: [{ id: 1 }] })).toThrow(/unexpected/)
  })
})

describe("github source helpers", () => {
  it("groups repos in the account's owner order and skips empty owners", () => {
    const repos = [repo("acme", "gateway"), repo("octo", "app"), repo("octo", "tools")]
    expect(groupReposByOwner(repos, ["octo", "missing", "acme"]).map((group) => group.owner)).toEqual(["octo", "acme"])
    expect(groupReposByOwner(repos, ["octo", "acme"])[0]?.repos.map((item) => item.name)).toEqual(["app", "tools"])
  })

  it("picks the remembered account when still present", () => {
    const accounts = [
      { id: "a", login: "a", name: "", owners: ["a"] },
      { id: "b", login: "b", name: "", owners: ["b"] },
    ]
    expect(pickGithubAccount(accounts, "b")?.id).toBe("b")
    expect(pickGithubAccount(accounts, "gone")?.id).toBe("a")
  })

  it("labels start and describes reuse vs clone", () => {
    expect(githubStartLabel(false)).toBe("Clone and start chat")
    expect(githubStartLabel(true)).toBe("Start chat")
    expect(githubNote(true, "Birch", "octo")).toContain("existing checkout")
    expect(githubNote(false, "Birch", "octo")).toContain("@octo")
  })
})
