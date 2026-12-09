import { queryOptions } from "@tanstack/react-query"
import { api, ApiError } from "@/lib/api"
import { array, boolean, number, object, optional, string } from "@/lib/validate"

// A git identity: who agents commit as, with the key they push and sign with and the GitHub login gh uses.
// Secrets never reach the browser; only the public key and its fingerprint do.
export type GitIdentity = {
  id: string
  // What the person calls it (Work, Personal); name is the git author name, often the same on every identity.
  label: string
  name: string
  email: string
  github?: { login: string; verified: string[]; noreply: string; connected: boolean; scopes: string[] }
  githubSSHAliases?: string[]
  key?: { fingerprint: string; publicKey: string; onGitHub: boolean }
  uses: number
}

export type Scope = "repo" | "owner" | "folder"
export type GitBinding = { scope: Scope; target: string; node?: string; identity: string }
export type GitIdentities = { identities: GitIdentity[]; defaultId?: string; bindings: GitBinding[] }

// What a folder resolves to, and why. `via` "machine" means nothing is injected: the machine's own git config applies.
export type Resolved = {
  identity?: string
  via: "session" | Scope | "github" | "default" | "machine"
  target?: string
  remote?: string
  repoEmail?: string
  canPush?: boolean
  githubSetup?: string
}

export type IdentityState = "ready" | "notVerified" | "noKey"

export function readIdentities(value: unknown): GitIdentities {
  const root = object(value, "git")
  return {
    defaultId: optional(root.default, "default", string) || undefined,
    identities: array(root.identities ?? [], "identities").map((raw, index) => readIdentity(raw, `identities[${index}]`)),
    bindings: array(root.bindings ?? [], "bindings").map((raw, index): GitBinding | undefined => {
      const path = `bindings[${index}]`
      const row = object(raw, path)
      const scope = string(row.scope, `${path}.scope`)
      if (scope !== "repo" && scope !== "owner" && scope !== "folder") return undefined
      return {
        scope,
        target: string(row.target, `${path}.target`),
        node: optional(row.node_id, `${path}.node_id`, string) || undefined,
        identity: optional(row.identity, `${path}.identity`, string) ?? "",
      }
    }).filter((binding) => binding !== undefined),
  }
}

export function readIdentity(raw: unknown, path = "identity"): GitIdentity {
  const row = object(raw, path)
  const github = optional(row.github, `${path}.github`, object)
  const key = optional(row.key, `${path}.key`, object)
  return {
    id: string(row.id, `${path}.id`),
    label: optional(row.label, `${path}.label`, string) || string(row.name, `${path}.name`),
    name: string(row.name, `${path}.name`),
    email: string(row.email, `${path}.email`),
    uses: optional(row.uses, `${path}.uses`, number) ?? 0,
    githubSSHAliases: optional(row.github_ssh_aliases, "github_ssh_aliases", array)?.map((alias, i) => string(alias, "github_ssh_aliases[" + i + "]")),
    github: github && {
      connected: optional(github.connected, `${path}.github.connected`, boolean) ?? true,
      scopes: array(github.scopes ?? [], `${path}.github.scopes`).map((scope, i) => string(scope, `${path}.github.scopes[${i}]`)),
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
}

export function readResolved(value: unknown): Resolved {
  const row = object(value, "resolved")
  const via = optional(row.via, "via", string)
  return {
    identity: optional(row.identity, "identity", string) || undefined,
    via: via === "session" || via === "repo" || via === "owner" || via === "folder" || via === "github" || via === "default" ? via : "machine",
    target: optional(row.target, "target", string) || undefined,
    remote: optional(row.remote, "remote", string) || undefined,
    repoEmail: optional(row.repo_email, "repo_email", string) || undefined,
    canPush: optional(row.can_push, "can_push", boolean),
    githubSetup: optional(row.github_setup, "github_setup", string),
  }
}

export const needsGitUpdate = (error: unknown) => error instanceof ApiError && error.status === 404
const retryRead = (count: number, error: unknown) => !needsGitUpdate(error) && !(error instanceof ApiError && error.status === 403) && count < 2

// Under ["git-identities"], so a git_identities state event refetches every reader.
export const identitiesQuery = queryOptions({
  queryKey: ["git-identities"],
  queryFn: async () => readIdentities(await api<unknown>("/api/git-identities")),
  retry: retryRead,
})

export const resolvedQuery = (machine: string, directory: string, remote?: string) => queryOptions({
  queryKey: ["git-identities", "resolved", machine, remote ?? directory],
  queryFn: async () => readResolved(await api<unknown>(`/api/git-identity?${new URLSearchParams(remote ? { remote } : { path: directory })}`, { machine })),
  retry: retryRead,
})

export const sessionIdentityQuery = (machine: string, sessionId: string) => queryOptions({
  queryKey: ["git-identities", "session", machine, sessionId],
  queryFn: async () => readResolved(await api<unknown>(`/api/sessions/${encodeURIComponent(sessionId)}/git-identity`, { machine })),
  retry: retryRead,
})

export function identityState(identity: GitIdentity): IdentityState {
  if (identity.github && !identity.github.verified.includes(identity.email) && identity.email !== identity.github.noreply) return "notVerified"
  if (!identity.key) return "noKey"
  return "ready"
}

// Scopes a GitHub sign-in can add. gh always grants repo, read:org and gist; agentpack always asks
// for admin:public_key, admin:ssh_signing_key and user:email to publish keys and read emails.
export const BASE_SCOPES = ["repo", "read:org", "gist", "admin:public_key", "admin:ssh_signing_key", "user:email"]
export const GITHUB_SCOPES = [
  { scope: "read:packages", description: "Install private packages from GitHub Packages, such as npm and containers." },
  { scope: "write:packages", description: "Publish packages to GitHub Packages." },
  { scope: "workflow", description: "Push changes to GitHub Actions workflow files." },
  { scope: "project", description: "Read and edit GitHub Projects." },
]
export type ScopeChoice = { picked: string[]; other: string }

// What a sign-in asks for at first: the identity's current scopes beyond the base set, or read:packages for a new one.
export function scopeChoice(granted?: string[]): ScopeChoice {
  const extra = granted?.length ? granted.filter((scope) => !BASE_SCOPES.includes(scope)) : ["read:packages"]
  const known = GITHUB_SCOPES.map((item) => item.scope)
  return { picked: extra.filter((scope) => known.includes(scope)), other: extra.filter((scope) => !known.includes(scope)).join(", ") }
}

// The gateway validates each name, so a typo comes back as the sign-in error.
export const chosenScopes = ({ picked, other }: ScopeChoice) => [...picked, ...other.split(/[\s,]+/).filter(Boolean)]

export const stateWord: Record<IdentityState, string> = { ready: "Ready", notVerified: "Not verified", noKey: "No key" }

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
    case "owner": return resolved.target ? `From all ${ownerOf(resolved.target)} repositories` : "Set for the repository owner"
    case "folder": return `Set for this folder${machineName ? ` on ${machineName}` : ""}`
    case "github": return resolved.target ? `Matches @${resolved.target}` : "Matches the GitHub owner"
    case "default": return "Your default"
    case "machine": return "Uses the machine's own git settings"
  }
}

export const MACHINE = "machine"

// Picker items shared by the project page, the New session sheet and the chat inspector.
export function pickerItems(data: GitIdentities): { value: string; label: string; detail?: string; group?: string }[] {
  return [
    ...data.identities.map((identity) => ({ value: identity.id, label: identity.label, detail: identity.email })),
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

export type Profile = { login: string; name: string; emails: string[]; noreply: string; private: boolean }

export function readProfile(value: unknown): Profile {
  const row = object(value, "profile")
  return {
    login: string(row.login, "login"),
    name: optional(row.name, "name", string) ?? "",
    emails: array(row.emails ?? [], "emails").map((email, index) => string(email, `emails[${index}]`)),
    noreply: optional(row.noreply, "noreply", string) ?? "",
    private: optional(row.private, "private", boolean) ?? false,
  }
}
