import { queryOptions } from "@tanstack/react-query"
import { api, ApiError, LOCAL } from "@/lib/api"
import { array, boolean, number, object, optional, string } from "@/lib/validate"

// A git identity: who agents commit as, with the key they push and sign with and the GitHub login gh uses.
// Secrets never reach the browser; only the public key and its fingerprint do.
export type GitIdentity = {
  id: string
  // What the person calls it (Work, Personal); name is the git author name, often the same on every identity.
  label: string
  name: string
  email: string
  github?: { login: string; verified: string[]; noreply: string }
  key?: { fingerprint: string; publicKey: string; onGitHub: boolean }
  uses: number
}

export type Scope = "repo" | "owner" | "folder"
export type GitBinding = { scope: Scope; target: string; node?: string; identity: string }
export type GitIdentities = { identities: GitIdentity[]; defaultId?: string; bindings: GitBinding[] }

// What a folder resolves to, and why. `via` "machine" means nothing is injected: the machine's own git config applies.
export type Resolved = {
  identity?: string
  via: "session" | Scope | "default" | "machine"
  target?: string
  remote?: string
  repoEmail?: string
  canPush?: boolean
}

export type IdentityState = "ready" | "needsSignIn" | "notVerified" | "noKey"

export function readIdentities(value: unknown): GitIdentities {
  const root = object(value, "git")
  return {
    defaultId: optional(root.default, "default", string) || undefined,
    identities: array(root.identities, "identities").map((raw, index) => {
      const path = `identities[${index}]`
      const row = object(raw, path)
      const github = optional(row.github, `${path}.github`, object)
      const key = optional(row.key, `${path}.key`, object)
      return {
        id: string(row.id, `${path}.id`),
        label: optional(row.label, `${path}.label`, string) || string(row.name, `${path}.name`),
        name: string(row.name, `${path}.name`),
        email: string(row.email, `${path}.email`),
        uses: optional(row.uses, `${path}.uses`, number) ?? 0,
        github: github && {
          login: string(github.login, `${path}.github.login`),
          verified: array(github.verified_emails ?? [], `${path}.github.verified_emails`).map((email, i) => string(email, `${path}.github.verified_emails[${i}]`)),
          noreply: optional(github.noreply, `${path}.github.noreply`, string) ?? "",
        },
        key: key && {
          fingerprint: string(key.fingerprint, `${path}.key.fingerprint`),
          publicKey: string(key.public_key, `${path}.key.public_key`),
          onGitHub: optional(key.on_github, `${path}.key.on_github`, boolean) ?? false,
        },
      }
    }),
    bindings: array(root.bindings ?? [], "bindings").map((raw, index) => {
      const row = object(raw, `bindings[${index}]`)
      const scope = string(row.scope, `bindings[${index}].scope`)
      return {
        scope: scope === "owner" || scope === "folder" ? scope : "repo",
        target: string(row.target, `bindings[${index}].target`),
        node: optional(row.node_id, `bindings[${index}].node_id`, string) || undefined,
        identity: string(row.identity, `bindings[${index}].identity`),
      }
    }),
  }
}

export function readResolved(value: unknown): Resolved {
  const row = object(value, "resolved")
  const via = string(row.via, "via")
  return {
    identity: optional(row.identity, "identity", string) || undefined,
    via: via === "session" || via === "repo" || via === "owner" || via === "folder" || via === "default" ? via : "machine",
    target: optional(row.target, "target", string) || undefined,
    remote: optional(row.remote, "remote", string) || undefined,
    repoEmail: optional(row.repo_email, "repo_email", string) || undefined,
    canPush: optional(row.can_push, "can_push", boolean),
  }
}

const notOwner = (count: number, error: unknown) => !(error instanceof ApiError && (error.status === 403 || error.status === 404)) && count < 2

// Under ["git-identities"], so a git_identities state event refetches every reader.
export const identitiesQuery = queryOptions({
  queryKey: ["git-identities"],
  queryFn: async () => readIdentities(await api<unknown>("/api/git-identities")),
  retry: notOwner,
})

export const resolvedQuery = (machine: string, directory: string) => queryOptions({
  queryKey: ["git-identities", "resolved", machine, directory],
  queryFn: async () => readResolved(await api<unknown>(`/api/git-identity?${new URLSearchParams({ path: directory })}`, { machine })),
  retry: notOwner,
})

export function identityState(identity: GitIdentity): IdentityState {
  if (identity.github && !identity.github.verified.includes(identity.email) && identity.email !== identity.github.noreply) return "notVerified"
  if (!identity.key) return "noKey"
  return "ready"
}

export const stateWord: Record<IdentityState, string> = { ready: "Ready", needsSignIn: "Needs sign-in", notVerified: "Not verified", noKey: "No key" }

// "acme" from github.com/acme/api.
export function ownerOf(remote: string): string {
  return remote.split("/")[1] ?? remote
}

export function scopeLabel(scope: Scope, target: string, machineName?: string): string {
  if (scope === "owner") return `All ${ownerOf(target)} repositories`
  if (scope === "folder") return machineName ? `This folder on ${machineName}` : "This folder"
  return "This repository"
}

// The reason line under every picker: what applies and where it comes from.
export function reasonText(resolved: Resolved, machineName?: string): string {
  switch (resolved.via) {
    case "session": return "Chosen for this session"
    case "repo": return `Set for ${resolved.target ?? "this repository"}`
    case "owner": return `From ${scopeLabel("owner", resolved.target ?? "")}`
    case "folder": return `Set for this folder${machineName ? ` on ${machineName}` : ""}`
    case "default": return "Your default"
    case "machine": return "No identity: the machine's own git settings apply"
  }
}

export const MACHINE = "machine"
export const DEFAULT = "default"

// Picker items shared by the project page, the New session sheet and the chat inspector.
export function pickerItems(data: GitIdentities, withDefault: boolean): { value: string; label: string; detail?: string; group?: string }[] {
  const named = data.identities.map((identity) => ({ value: identity.id, label: identity.label, detail: identity.email }))
  const fallback = data.identities.find((identity) => identity.id === data.defaultId)
  return [
    ...(withDefault ? [{ value: DEFAULT, label: fallback ? `Default (${fallback.label})` : "Default" }] : []),
    ...named,
    { value: MACHINE, label: "Machine's git settings", group: "No identity" },
  ]
}

// GET /api/git-identities/scan?node=: what one machine uses today. Never private key bytes.
export type ScanKey = { path: string; fingerprint: string; state: "importable" | "passphrase" | "unreadable"; onGitHub?: boolean }
export type Scan = { machine: string; machineName: string; name: string; email: string; keys: ScanKey[]; github?: string }

export function readScan(value: unknown, machine: string, machineName: string): Scan {
  const row = object(value, "scan")
  return {
    machine, machineName,
    name: optional(row.name, "name", string) ?? "",
    email: optional(row.email, "email", string) ?? "",
    github: optional(row.github, "github", string) || undefined,
    keys: array(row.keys ?? [], "keys").map((raw, index) => {
      const key = object(raw, `keys[${index}]`)
      const state = string(key.state, `keys[${index}].state`)
      return {
        path: string(key.path, `keys[${index}].path`),
        fingerprint: string(key.fingerprint, `keys[${index}].fingerprint`),
        state: state === "importable" || state === "passphrase" ? state : "unreadable",
        onGitHub: optional(key.on_github, `keys[${index}].on_github`, boolean),
      }
    }),
  }
}

export type KeyChoice = ScanKey & { machine: string; machineName: string }
export type Candidate = {
  email: string
  name: string
  machines: string[]
  github?: string
  keys: KeyChoice[]
  // The key import picks first: one GitHub already knows, else any importable one.
  key?: KeyChoice
  plausible: boolean
}

const placeholder = /^(root|admin|user|ubuntu|ec2-user)@|@localhost$|\.local$|\.(lan|internal)$/i

// Groups what every machine uses by email: the same person on five VMs is one identity.
export function groupScans(scans: Scan[], known: string[] = []): Candidate[] {
  const byEmail = new Map<string, Candidate>()
  for (const scan of scans) {
    if (!scan.email) continue
    const email = scan.email.toLowerCase()
    const candidate = byEmail.get(email) ?? { email: scan.email, name: scan.name, machines: [], keys: [], plausible: !placeholder.test(email) && !known.includes(email) }
    candidate.machines.push(scan.machineName)
    candidate.github ??= scan.github
    for (const key of scan.keys) {
      if (!candidate.keys.some((other) => other.fingerprint === key.fingerprint)) candidate.keys.push({ ...key, machine: scan.machine, machineName: scan.machineName })
    }
    byEmail.set(email, candidate)
  }
  return [...byEmail.values()].map((candidate) => ({
    ...candidate,
    key: candidate.keys.find((key) => key.state === "importable" && key.onGitHub) ?? candidate.keys.find((key) => key.state === "importable"),
  })).sort((a, b) => Number(b.plausible) - Number(a.plausible) || b.machines.length - a.machines.length)
}

export function machineArg(machine: string, local?: string) {
  return machine === local ? LOCAL : machine
}
