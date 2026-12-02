import { describe, expect, it } from "vitest"
import { groupScans, identityState, reasonText, type GitIdentity, type Scan } from "./model"

const identity = (patch: Partial<GitIdentity>): GitIdentity => ({ id: "w", label: "Work", name: "Me", email: "me@work.example", uses: 0, ...patch })

describe("identityState", () => {
  it("flags an email GitHub won't verify, but accepts the noreply address", () => {
    const github = { login: "me", verified: ["me@personal.example"], noreply: "1+me@users.noreply.github.com" }
    const key = { fingerprint: "SHA256:x", publicKey: "ssh-ed25519 AAAA", onGitHub: true }
    expect(identityState(identity({ github, key }))).toBe("notVerified")
    expect(identityState(identity({ github, key, email: github.noreply }))).toBe("ready")
    expect(identityState(identity({}))).toBe("noKey")
  })
})

describe("reasonText", () => {
  it("names where the identity comes from", () => {
    expect(reasonText({ via: "owner", target: "github.com/acme" })).toBe("From All acme repositories")
    expect(reasonText({ via: "folder" }, "mac-mini")).toBe("Set for this folder on mac-mini")
    expect(reasonText({ via: "machine" })).toMatch(/machine's own git settings/)
  })
})

describe("groupScans", () => {
  const scan = (machine: string, email: string, keys: Scan["keys"] = [], github?: string): Scan => ({ machine, machineName: machine, name: "Me", email, keys, github })
  it("merges machines by email, prefers a key GitHub knows and unchecks placeholders", () => {
    const groups = groupScans([
      scan("a", "Me@Work.example", [{ path: "~/.ssh/id_ed25519", fingerprint: "f1", state: "importable" }]),
      scan("b", "me@work.example", [{ path: "~/.ssh/id_work", fingerprint: "f2", state: "importable", onGitHub: true }], "me"),
      scan("c", "root@localhost"),
      scan("d", "me@work.example", [{ path: "~/.ssh/id_ed25519", fingerprint: "f1", state: "importable" }]),
    ])
    expect(groups.map((group) => [group.email.toLowerCase(), group.machines.length, group.plausible])).toEqual([["me@work.example", 3, true], ["root@localhost", 1, false]])
    expect(groups[0]!.keys).toHaveLength(2)
    expect(groups[0]!.key?.fingerprint).toBe("f2")
    expect(groups[0]!.github).toBe("me")
  })
  it("never picks a passphrase key", () => {
    const [group] = groupScans([scan("a", "x@y.example", [{ path: "k", fingerprint: "f", state: "passphrase" }])])
    expect(group!.key).toBeUndefined()
  })
})
