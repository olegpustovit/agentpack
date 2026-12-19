// @vitest-environment node

import { describe, expect, it } from "vitest"
import { ApiError } from "@/lib/api"
import {
  groupScans, identityState, MACHINE, needsGitUpdate, pickerItems, readIdentities,
  chosenScopes, readProfile, readResolved, readScan, reasonText, scopeChoice, type GitIdentity, type Scan,
} from "./model"

describe("GitHub scopes", () => {
  it("asks a new sign-in for read:packages and a repeat sign-in for what the identity has beyond the base set", () => {
    expect(scopeChoice()).toEqual({ picked: ["read:packages"], other: "" })
    expect(scopeChoice(["repo", "read:org", "gist", "user:email", "workflow", "admin:org"])).toEqual({ picked: ["workflow"], other: "admin:org" })
    expect(scopeChoice(["repo", "read:org"])).toEqual({ picked: [], other: "" })
  })

  it("sends the switches and every typed name", () => {
    expect(chosenScopes({ picked: ["read:packages"], other: " admin:org,read:user  bad name" })).toEqual(["read:packages", "admin:org", "read:user", "bad", "name"])
  })
})

const identity = (patch: Partial<GitIdentity>): GitIdentity => ({ id: "w", label: "Work", name: "Me", email: "me@work.example", uses: 0, ...patch })

describe("identityState", () => {
  it("flags an email GitHub won't verify, but accepts the noreply address", () => {
    const github = { connected: true, scopes: [], login: "me", verified: ["me@personal.example"], noreply: "1+me@users.noreply.github.com" }
    const key = { fingerprint: "SHA256:x", publicKey: "ssh-ed25519 AAAA", onGitHub: true }
    expect(identityState(identity({ github, key }))).toBe("notVerified")
    expect(identityState(identity({ github, key, email: github.noreply }))).toBe("ready")
    expect(identityState(identity({}))).toBe("noKey")
  })
})

describe("Git identity readers", () => {
  it("reads public identities and folder bindings using the API field names", () => {
    expect(readIdentities({
      default: "work",
      identities: [{
        id: "work", label: "Work", name: "Me", email: "me@example.com", uses: 2,
        github_ssh_aliases: ["github-cx2"],
        github: { connected: true, scopes: ["repo"], login: "me", verified_emails: ["me@example.com"], noreply: "me@users.noreply.github.com" },
        key: { fingerprint: "SHA256:x", public_key: "ssh-ed25519 AAAA", on_github: true },
      }],
      bindings: [{ scope: "folder", target: "/work/app", node_id: "peer", identity: "" }],
    })).toEqual({
      defaultId: "work",
      identities: [{
        id: "work", label: "Work", name: "Me", email: "me@example.com", uses: 2,
        githubSSHAliases: ["github-cx2"],
        github: { connected: true, scopes: ["repo"], login: "me", verified: ["me@example.com"], noreply: "me@users.noreply.github.com" },
        key: { fingerprint: "SHA256:x", publicKey: "ssh-ed25519 AAAA", onGitHub: true },
      }],
      bindings: [{ scope: "folder", target: "/work/app", node: "peer", identity: "" }],
    })
  })

  it("normalizes omitted and null fields on older peers", () => {
    expect(readIdentities({ identities: null, bindings: null })).toEqual({ identities: [], bindings: [] })
    expect(readIdentities({ identities: [{ id: "w", name: "Me", email: "me@example.com", github: null }] }).identities)
      .toEqual([identity({ label: "Me", email: "me@example.com" })])
    expect(readResolved({ identity: null })).toEqual({ via: "machine" })
    expect(readScan({ keys: null }, "peer", "Build")).toEqual({ machine: "peer", machineName: "Build", name: "", email: "", keys: [] })
    expect(readProfile({ login: "me", emails: null })).toEqual({ login: "me", name: "", emails: [], noreply: "", private: false })
  })

  it("preserves false push permission, profile privacy and scan status", () => {
    expect(readResolved({ identity: "w", via: "repo", target: "github.com/acme/api", remote: "github.com/acme/api", repo_email: "old@example.com", can_push: false }))
      .toEqual({ identity: "w", via: "repo", target: "github.com/acme/api", remote: "github.com/acme/api", repoEmail: "old@example.com", canPush: false })
    expect(readResolved({ identity: "", via: "session" })).toEqual({ via: "session" })
    expect(readProfile({ login: "me", name: "Me", emails: ["me@example.com"], noreply: "private@example.com", private: true }))
      .toEqual({ login: "me", name: "Me", emails: ["me@example.com"], noreply: "private@example.com", private: true })
    expect(readScan({ github: "me", keys: [{ path: "/key", state: "passphrase", fingerprint: "f", on_github: false }] }, "peer", "Build"))
      .toMatchObject({ github: "me", keys: [{ path: "/key", state: "passphrase", fingerprint: "f", onGitHub: false }] })
  })

  it("shows Needs update for a 404 with any peer response text", () => {
    expect(needsGitUpdate(new ApiError("the peer has no matching handler", 404))).toBe(true)
    expect(needsGitUpdate(new ApiError("offline", 502))).toBe(false)
    expect(needsGitUpdate(new Error("not found"))).toBe(false)
  })
})

describe("pickerItems", () => {
  it("includes each identity and a separate machine-settings option", () => {
    const machine = { value: MACHINE, label: "Machine's git settings", group: "No identity" }
    expect(pickerItems({ defaultId: "w", identities: [identity({})], bindings: [] })).toEqual([
      { value: "w", label: "Work", detail: "me@work.example" }, machine,
    ])
    expect(pickerItems({ identities: [], bindings: [] })).toEqual([machine])
  })
})

describe("reasonText", () => {
  it("names where the identity comes from", () => {
    expect(reasonText({ via: "session" })).toBe("Chosen for this session")
    expect(reasonText({ via: "repo", target: "github.com/acme/api" })).toBe("Set for github.com/acme/api")
    expect(reasonText({ via: "owner", target: "github.com/acme" })).toBe("From all acme repositories")
    expect(reasonText({ via: "owner" })).toBe("Set for the repository owner")
    expect(reasonText({ via: "folder" }, "mac-mini")).toBe("Set for this folder on mac-mini")
    expect(reasonText({ via: "default" })).toBe("Your default")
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
