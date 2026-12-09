import { useState } from "react"
import { Check, Copy } from "lucide-react"
import { useMutationState, useQueries, useQuery, useQueryClient } from "@tanstack/react-query"
import { LoadError, Banner, Empty, Pending, RowSkeleton } from "@/components/kit/feedback"
import { Field, FieldError, FieldGrid, FieldLabel, FormGroup, FormRow, PopupSelect } from "@/components/kit/forms"
import { SegmentedControl, SegmentedControlItem } from "@/components/kit/list"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton, Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { Row, RowWord, Slot, Word } from "@/features/system/row"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Switch } from "@/components/ui/switch"
import { DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import { SignIn } from "@/features/agents/sign-in"
import { identityQuery, useMachines } from "@/features/machines/queries"
import { api, ApiError, errorText, LOCAL, traceOf } from "@/lib/api"
import { hud, useCopied } from "@/lib/hud"
import { plural } from "@/lib/format"
import { useIntent } from "@/lib/intent"
import { patchQuery } from "@/lib/query-client"
import { BASE_SCOPES, chosenScopes, GITHUB_SCOPES, groupScans, identitiesQuery, identityState, needsGitUpdate, readIdentity, readProfile, readScan, scopeChoice, stateWord, type Candidate, type ScopeChoice, type GitIdentities as IdentityList, type GitIdentity, type Profile } from "./model"

const LOGIN = "/api/git-identities/github/login"
const creatingIdentity = { id: "create-git-identity" }
type IdentityPreview = { name: string; email: string; label?: string }
const bindings = (count: number) => plural(count, "binding")
const countIdentities = (count: number) => `${count} ${count === 1 ? "identity" : "identities"}`

export type GitSheet = "add" | "import" | { signIn: string } | undefined

// Vault's git rows: who agents commit as, on every machine. Vault's Add opens the sheets.
export function GitIdentities({ sheet, setSheet }: { sheet: GitSheet; setSheet: (sheet: GitSheet) => void }) {
  const identities = useQuery(identitiesQuery)
  const pending = useMutationState({
    filters: { status: "pending", predicate: (mutation) => mutation.options.scope?.id === creatingIdentity.id },
    select: (mutation) => {
      const { id, input } = mutation.state.variables as { id: string; input: IdentityPreview | { items: IdentityPreview[] } }
      return { id, identities: ("items" in input ? input.items : [input]).map(({ name, email, label }) => ({ name, email, label })) }
    },
  })
  if (needsGitUpdate(identities.error)) return <Row label="Git identities need an update of this machine." />
  if (identities.error instanceof ApiError && identities.error.status === 403) return <Row label="Only the gateway owner can manage git identities." />
  if (identities.error) return <LoadError what="git identities" error={identities.error} retry={() => void identities.refetch()} />
  if (!identities.data) return <RowSkeleton lines={2} />
  const data = identities.data
  return (
    <>
      {pending.flatMap(({ id, identities }) => identities.map((identity, index) => data.identities.some((item) => item.email === identity.email) ? null : (
        <Row key={`${id}:${index}`} label={<Pending pending>{identity.label || identity.name}</Pending>} note={`commits as ${identity.email}`} />
      )))}
      {data.identities.map((identity) => (
        <IdentityRow key={identity.id} identity={identity} isDefault={identity.id === data.defaultId} onSignIn={() => setSheet({ signIn: identity.id })} />
      ))}
      <Sheet open={sheet !== undefined} onOpenChange={(open) => !open && setSheet(undefined)}>
        {sheet === "add" && <AddIdentitySheet onDone={() => setSheet(undefined)} />}
        {sheet === "import" && <ImportSheet known={data.identities.map((identity) => identity.email.toLowerCase())} onDone={() => setSheet(undefined)} />}
        {typeof sheet === "object" && <ReauthSheet identity={data.identities.find((identity) => identity.id === sheet.signIn)} onDone={() => setSheet(undefined)} />}
      </Sheet>
    </>
  )
}

function useIdentityAction<T>(run: (input: T) => Promise<unknown>, failure: string, apply?: (input: T, previous: IdentityList) => IdentityList) {
  const queryClient = useQueryClient()
  return useIntent({
    request: run,
    apply: apply && ((input) => patchQuery(queryClient, identitiesQuery.queryKey, (previous) => apply(input, previous))),
    accepted: () => queryClient.invalidateQueries({ queryKey: ["git-identities"] }),
    failed: (error, _, retry) => hud.error(`${failure}. ${errorText(error)}`, retry, error),
  })
}

function IdentityRow({ identity, isDefault, onSignIn }: { identity: GitIdentity; isDefault: boolean; onSignIn: () => void }) {
  const [deleting, setDeleting] = useState(false)
  const [disconnecting, setDisconnecting] = useState(false)
  const [aliases, setAliases] = useState<string>()
  const [removeKey, setRemoveKey] = useState(true)
  const [copied, copy] = useCopied()
  const state = identityState(identity)
  const path = `/api/git-identities/${encodeURIComponent(identity.id)}` as const
  const useNoreply = useIdentityAction((email: string) => api(path, { method: "PATCH", body: { email } }), "Couldn’t change the email", (email, old) => ({
    ...old, identities: old.identities.map((item) => item.id === identity.id ? { ...item, email } : item),
  }))
  const makeDefault = useIdentityAction((id: string) => api("/api/git-identities/default", { method: "PUT", body: { id } }), "Couldn't change the default",
    (id, old) => ({ ...old, defaultId: id || undefined }))
  const createKey = useIdentityAction(() => api(`${path}/key`, { method: "POST", body: { upload: Boolean(identity.github?.connected) } }), `Couldn't create a key for ${identity.label}`)
  const upload = useIdentityAction(() => api(`${path}/github/keys`, { method: "POST" }), "GitHub didn't accept the key")
  const remove = useIdentityAction((removeGitHubKey: boolean) => api(path, {
    method: "DELETE",
    query: removeGitHubKey ? { remove_github_key: "true" } : undefined,
  }), `Couldn't delete ${identity.label}`, (_, old) => ({
    ...old, identities: old.identities.filter((item) => item.id !== identity.id),
    defaultId: isDefault ? undefined : old.defaultId,
  }))
  const disconnect = useIdentityAction(() => api(`${path}/github`, { method: "DELETE" }), "Couldn't disconnect GitHub")
  const saveAliases = useIdentityAction((input: string) => api(`${path}/github/aliases`, {
    method: "PUT", body: { aliases: input.split(/[\s,]+/).filter(Boolean) },
  }), "Couldn't save SSH aliases")
  const connected = identity.github?.connected
  const canRemoveGitHubKey = Boolean(connected && identity.key?.onGitHub)
  const facts = ["commits as " + identity.email, isDefault && "default", identity.github && "@" + identity.github.login, identity.github && (connected ? "shared with enrolled machines" : "GitHub disconnected"), state === "notVerified" && stateWord.notVerified.toLowerCase(), !identity.key && "no key", identity.key && identity.github && !identity.key.onGitHub && "key not on GitHub"].filter(Boolean).join(" · ")
  return (
    <Row label={identity.label} note={<Pending pending={useNoreply.isPending || makeDefault.isPending || createKey.isPending || upload.isPending || disconnect.isPending || saveAliases.isPending}>{facts}</Pending>}
      detail={identity.github && (
        <div className="text-(length:--t-meta) text-(--text2)">
          {identity.github.scopes.length > 0 && <div>Scopes · {identity.github.scopes.join(", ")}</div>}
          {Boolean(identity.githubSSHAliases?.length) && <div>SSH aliases · {identity.githubSSHAliases?.join(", ")}</div>}
          {state === "notVerified" && identity.github.noreply && (
            <Word onClick={() => useNoreply.mutate(identity.github!.noreply)}>Use noreply to show Verified</Word>
          )}
        </div>
      )}
    >
      <Slot>{identity.key && <RowWord onClick={() => copy(identity.key!.publicKey)}>{copied ? "Copied" : "Copy public key"}</RowWord>}</Slot>
      <Menu>
        <MenuTrigger render={<RowMoreButton aria-label={`${identity.label} actions`} className="opacity-100" />} />
        <MenuContent align="end">
          {identity.key && <MenuItem onClick={() => copy(identity.key!.publicKey)}>{copied ? "Copied" : "Copy public key"}</MenuItem>}
          <MenuItem onClick={() => makeDefault.mutate(isDefault ? "" : identity.id)}>
            {isDefault ? "Clear default" : "Use by default"}
          </MenuItem>
          <MenuItem onClick={onSignIn}>{connected ? "Update GitHub permissions…" : "Sign in to GitHub…"}</MenuItem>
          {identity.github && <MenuItem onClick={() => setAliases(identity.githubSSHAliases?.join(", ") ?? "")}>Edit GitHub SSH aliases…</MenuItem>}
          {connected && <MenuItem onClick={() => setDisconnecting(true)}>Disconnect GitHub…</MenuItem>}
          {identity.key && connected && !identity.key.onGitHub && <MenuItem onClick={() => upload.mutate(undefined)}>Add key to GitHub</MenuItem>}
          {!identity.key && <MenuItem onClick={() => createKey.mutate(undefined)}>Create key</MenuItem>}
          <DropdownMenuSeparator />
          <MenuItem danger onClick={() => { setRemoveKey(true); setDeleting(true) }}>Delete…</MenuItem>
        </MenuContent>
      </Menu>
      <Sheet open={aliases !== undefined} onOpenChange={(open) => !open && setAliases(undefined)}>
        <SheetContent>
          <SheetTitle>GitHub SSH aliases</SheetTitle>
          <SheetDescription>Save host aliases once so agents can use them on every enrolled machine.</SheetDescription>
          <form className="flex flex-col gap-(--dlg-gap)" onSubmit={(event) => {
            event.preventDefault()
            if (aliases !== undefined) { saveAliases.mutate(aliases); setAliases(undefined) }
          }}>
            <Field><FieldLabel htmlFor={"git-aliases-" + identity.id}>Host names separated by commas</FieldLabel>
              <Input id={"git-aliases-" + identity.id} value={aliases ?? ""} onChange={(event) => setAliases(event.target.value)} placeholder="github-cx2" autoComplete="off" />
            </Field>
            <SheetActions><Button type="submit" variant="primary">Save aliases</Button></SheetActions>
          </form>
        </SheetContent>
      </Sheet>
      <ConfirmAlert open={disconnecting} onOpenChange={setDisconnecting}>
        {disconnecting && <ConfirmAlertContent
          title="Disconnect GitHub?"
          description="Fresh chats stop receiving this GitHub token after the change syncs. Running chats keep it until they restart. You can revoke it on GitHub immediately."
          destructiveLabel="Disconnect"
          onConfirm={() => { setDisconnecting(false); disconnect.mutate(undefined) }}
        />}
      </ConfirmAlert>
      <ConfirmAlert open={deleting} onOpenChange={setDeleting}>
        {deleting && <ConfirmAlertContent
          title={`Delete “${identity.label}”?`}
          description={<>
            {identity.uses > 0 ? `This also removes ${bindings(identity.uses)}. ` : ""}
            {"Running chats keep it until they restart."}
            {canRemoveGitHubKey && (
              <label className="mt-(--s3) flex items-center justify-center gap-(--s2)">
                <Switch checked={removeKey} onCheckedChange={setRemoveKey} aria-label="Also remove the key from GitHub" />
                Also remove the key from GitHub
              </label>
            )}
          </>}
          destructiveLabel="Delete"
          onConfirm={() => { setDeleting(false); remove.mutate(canRemoveGitHubKey && removeKey) }}
        />}
      </ConfirmAlert>
    </Row>
  )
}

// gh's own device login runs on this machine; the sheet shows its code, then GitHub's profile fills the form.
function AddIdentitySheet({ onDone }: { onDone: () => void }) {
  const [host, setHost] = useState<"github" | "other">("github")
  return (
    <SheetContent>
      <SheetTitle>Add git identity</SheetTitle>
      <SheetDescription>CLIs on every machine commit, push and sign as this identity wherever it applies.</SheetDescription>
      <SegmentedControl aria-label="Host" value={[host]} onValueChange={([value]) => value && setHost(value as "github" | "other")}>
        <SegmentedControlItem value="github">GitHub</SegmentedControlItem>
        <SegmentedControlItem value="other">Other host</SegmentedControlItem>
      </SegmentedControl>
      {host === "github" ? <GitHubIdentityForm onDone={onDone} /> : <OtherIdentityForm onDone={onDone} />}
    </SheetContent>
  )
}

function GitHubIdentityForm({ onDone }: { onDone: () => void }) {
  const machine = useMachines().find((item) => item.id === LOCAL)
  const [step, setStep] = useState<string>()
  const [scopes, setScopes] = useState(() => scopeChoice())
  const profile = useQuery({
    queryKey: ["git-identity-login-profile", step],
    queryFn: async () => readProfile(await api<unknown>(`${LOGIN}/${encodeURIComponent(step!)}/profile`)),
    enabled: Boolean(step),
    staleTime: Infinity,
    retry: false,
  })
  if (!step) {
    return <SignIn machine={LOCAL} machineName={machine?.name ?? "this machine"} harness="github" title="GitHub" path={LOGIN}
      methods={[{ id: "browser", label: "GitHub" }]} params={{ scopes: chosenScopes(scopes) }} onSignedIn={(done) => setStep(done.id)} onCancel={onDone}>
      <ScopeFields id="git-new" choice={scopes} onChange={setScopes} />
    </SignIn>
  }
  if (profile.error) return <>
    <FieldError>{needsGitUpdate(profile.error) ? "Needs update" : "Couldn't read the GitHub account."} {traceOf(profile.error) && <code>{traceOf(profile.error)}</code>}</FieldError>
    <SheetActions><Button onClick={() => setStep(undefined)}>Sign in again</Button><Button variant="primary" onClick={() => void profile.refetch()}>Retry</Button></SheetActions>
  </>
  if (!profile.data) return <RowSkeleton lines={2} />
  return <ConfirmForm key={step} login={step} profile={profile.data} machineName={machine?.name} onDone={onDone} />
}

function ConfirmForm({ login, profile, machineName, onDone }: { login: string; profile: Profile; machineName?: string; onDone: () => void }) {
  const queryClient = useQueryClient()
  const [label, setLabel] = useState("")
  const [name, setName] = useState(profile.name || profile.login)
  const [email, setEmail] = useState((profile.private && profile.noreply) || profile.emails[0] || profile.noreply)
  const [createKey, setCreateKey] = useState(true)
  const [upload, setUpload] = useState(true)
  const save = useIntent({
    scope: creatingIdentity,
    request: (body: IdentityPreview & { github_login: string; key: "create" | "none"; upload: boolean }) => api("/api/git-identities", { method: "POST", body }),
    accepted: async () => { await queryClient.invalidateQueries({ queryKey: identitiesQuery.queryKey }); onDone() },
    failed: () => {},
  })
  return (
    <form className="flex flex-col gap-(--dlg-gap)" onSubmit={(event) => { event.preventDefault(); if (name.trim() && email && !save.isPending) save.mutate({ label: label.trim() || undefined, name: name.trim(), email, github_login: login, key: createKey ? "create" : "none", upload: createKey && upload }) }}>
      <p className="flex items-center gap-(--s2) text-(length:--fs-sm) text-(--fg2)"><Check aria-hidden className="size-4 text-(--ok-word)" />Signed in as @{profile.login}</p>
      <FieldGrid>
        <Field><FieldLabel htmlFor="git-label">Label</FieldLabel><Input id="git-label" value={label} placeholder={`@${profile.login}`} onChange={(event) => setLabel(event.target.value)} autoComplete="off" /></Field>
        <Field><FieldLabel htmlFor="git-name">Author name</FieldLabel><Input id="git-name" value={name} onChange={(event) => setName(event.target.value)} autoComplete="off" /></Field>
        <Field>
          <FieldLabel>Email</FieldLabel>
          <PopupSelect label="Email" value={email} onValueChange={setEmail} items={[
            ...profile.emails.filter((value) => value !== profile.noreply).map((value) => ({ value, label: value, detail: "Verified" })),
            ...(profile.noreply ? [{ value: profile.noreply, label: profile.noreply, group: "Keep my email private" }] : []),
          ]} />
          {!email && <FieldError>Add a verified email on GitHub, then sign in again.</FieldError>}
        </Field>
      </FieldGrid>
      <FormGroup footer={`The GitHub login is stored in the Vault and shared with every machine, like agent sign-ins. It ran on ${machineName ?? "this machine"}.`}>
        <FormRow label="Create a key for pushing and signing" description="An ed25519 key that only agents using this identity get.">
          <Switch checked={createKey} onCheckedChange={setCreateKey} aria-label="Create a key for pushing and signing" />
        </FormRow>
        <FormRow label="Add it to GitHub" description="For push and for the Verified badge on commits.">
          <Switch checked={createKey && upload} disabled={!createKey} onCheckedChange={setUpload} aria-label="Add it to GitHub" />
        </FormRow>
      </FormGroup>
      {save.error && <FieldError>Couldn’t create the identity. {errorText(save.error)} {traceOf(save.error) && <code>{traceOf(save.error)}</code>}</FieldError>}
      <SheetActions>
        {save.error && <Button type="submit" variant="ghost">Retry</Button>}
        <Pending pending={save.isPending}><Button type="submit" variant="primary" disabled={!name.trim() || !email}>Create identity</Button></Pending>
      </SheetActions>
    </form>
  )
}

function OtherIdentityForm({ onDone }: { onDone: () => void }) {
  const queryClient = useQueryClient()
  const [label, setLabel] = useState("")
  const [name, setName] = useState("")
  const [email, setEmail] = useState("")
  const [key, setKey] = useState("create")
  const [privateKey, setPrivateKey] = useState("")
  const [created, setCreated] = useState<string>()
  const [copied, copy] = useCopied()
  const save = useIntent({
    scope: creatingIdentity,
    request: async (body: IdentityPreview & { key: string; private_key?: string }) => readIdentity(await api<unknown>("/api/git-identities", { method: "POST", body })),
    accepted: async (identity) => {
      await queryClient.invalidateQueries({ queryKey: identitiesQuery.queryKey })
      const publicKey = identity.key?.publicKey
      if (publicKey) setCreated(publicKey)
      else onDone()
    },
    failed: () => {},
  })
  if (created) {
    return (
      <div className="flex flex-col gap-(--dlg-gap)">
        <p className="text-(length:--fs-sm)">Add this key to GitLab, or your host, for push and signing.</p>
        <code className="block bg-(--track) p-(--s4) font-(family-name:--mono) text-(length:--fs-sm) break-all select-all">{created}</code>
        <SheetActions cancelLabel="Done">
          <Button type="button" variant="primary" onClick={() => copy(created)}>{copied ? <Check aria-hidden /> : <Copy aria-hidden />}{copied ? "Copied" : "Copy public key"}</Button>
        </SheetActions>
      </div>
    )
  }
  const valid = name.trim() && /.+@.+/.test(email) && (key !== "paste" || privateKey.includes("PRIVATE KEY"))
  return (
    <form className="flex flex-col gap-(--dlg-gap)" onSubmit={(event) => { event.preventDefault(); if (valid && !save.isPending) save.mutate({ label: label.trim() || undefined, name: name.trim(), email: email.trim(), key, ...(key === "paste" ? { private_key: privateKey } : {}) }) }}>
      <FieldGrid>
        <Field><FieldLabel htmlFor="git-other-label">Label</FieldLabel><Input id="git-other-label" value={label} placeholder="GitLab" onChange={(event) => setLabel(event.target.value)} autoComplete="off" /></Field>
        <Field><FieldLabel htmlFor="git-other-name">Author name</FieldLabel><Input id="git-other-name" value={name} onChange={(event) => setName(event.target.value)} autoComplete="off" /></Field>
        <Field><FieldLabel htmlFor="git-other-email">Email</FieldLabel><Input id="git-other-email" type="email" value={email} onChange={(event) => setEmail(event.target.value)} autoComplete="off" /></Field>
        <Field>
          <FieldLabel>Key</FieldLabel>
          <PopupSelect label="Key" value={key} onValueChange={setKey} items={[
            { value: "create", label: "Create new" },
            { value: "paste", label: "Paste private key" },
            { value: "none", label: "No key", detail: "machine's keys" },
          ]} />
        </Field>
      </FieldGrid>
      {key === "paste" && (
        <Field>
          <FieldLabel htmlFor="git-other-key">Private key</FieldLabel>
          <textarea id="git-other-key" rows={4} spellCheck={false} autoComplete="off" value={privateKey} onChange={(event) => setPrivateKey(event.target.value)}
            placeholder="-----BEGIN OPENSSH PRIVATE KEY-----"
            className="w-full bg-(--track) p-(--s3) font-(family-name:--mono) text-(length:--fs-sm) outline-none focus:ring-2 focus:ring-(--accent-soft)" />
          <p className="text-(length:--fs-sm) text-(--fg2)">Keys with a passphrase can't be used: agents can't type it.</p>
        </Field>
      )}
      {save.error && <FieldError>Couldn’t create the identity. {errorText(save.error)} {traceOf(save.error) && <code>{traceOf(save.error)}</code>}</FieldError>}
      <SheetActions>
        {save.error && <Button type="submit" variant="ghost">Retry</Button>}
        <Pending pending={save.isPending}><Button type="submit" variant="primary" disabled={!valid}>Create identity</Button></Pending>
      </SheetActions>
    </form>
  )
}

function ReauthSheet({ identity, onDone }: { identity?: GitIdentity; onDone: () => void }) {
  const queryClient = useQueryClient()
  const machine = useMachines().find((item) => item.id === LOCAL)
  const [scopes, setScopes] = useState(() => scopeChoice(identity?.github?.scopes))
  const attach = useIntent({
    request: (login: string) => api(`/api/git-identities/${encodeURIComponent(identity!.id)}/github`, { method: "PUT", body: { github_login: login } }),
    accepted: () => { void queryClient.invalidateQueries({ queryKey: ["git-identities"] }); onDone() },
    failed: () => { /* Keep the completed sign-in for Retry. */ },
  })
  if (!identity) return null
  return (
    <SheetContent>
      <SheetTitle>{identity.github?.connected ? "Update GitHub permissions" : "Sign in to GitHub"} for {identity.label}</SheetTitle>
      <SheetDescription>Sign in again with the permissions below. {identity.label} keeps its key and bindings, and every machine gets the new token.</SheetDescription>
      <SignIn machine={LOCAL} machineName={machine?.name ?? "this machine"} harness="github" title="GitHub" path={LOGIN}
        methods={[{ id: "browser", label: "GitHub" }]} params={{ scopes: chosenScopes(scopes) }} onSignedIn={(step) => attach.mutate(step.id)} onCancel={onDone} pending={attach.isPending}>
        <ScopeFields id={"git-scopes-" + identity.id} choice={scopes} onChange={setScopes} />
      </SignIn>
      {attach.isError && <>
        <FieldError>Couldn’t attach the GitHub account. {errorText(attach.error)} {traceOf(attach.error) && <code>{traceOf(attach.error)}</code>}</FieldError>
        <SheetActions><Button variant="primary" onClick={() => attach.input && attach.mutate(attach.input)}>Retry</Button></SheetActions>
      </>}
    </SheetContent>
  )
}

// The GitHub permissions a sign-in asks for, shown until it starts.
function ScopeFields({ id, choice, onChange }: { id: string; choice: ScopeChoice; onChange: (choice: ScopeChoice) => void }) {
  return (
    <FormGroup title="Permissions" footer={`Always included: ${BASE_SCOPES.join(", ")}.`}>
      {GITHUB_SCOPES.map(({ scope, description }) => (
        <FormRow key={scope} label={scope} description={description}>
          <Switch checked={choice.picked.includes(scope)} aria-label={scope}
            onCheckedChange={(on) => onChange({ ...choice, picked: on ? [...choice.picked, scope] : choice.picked.filter((item) => item !== scope) })} />
        </FormRow>
      ))}
      <Field>
        <FieldLabel htmlFor={id}>Other scopes</FieldLabel>
        <Input id={id} value={choice.other} placeholder="admin:org, read:user" autoComplete="off" spellCheck={false} onChange={(event) => onChange({ ...choice, other: event.target.value })} />
      </Field>
    </FormGroup>
  )
}

// One identity per email across every online machine; nothing on the machines changes.
function ImportSheet({ known, onDone }: { known: string[]; onDone: () => void }) {
  const queryClient = useQueryClient()
  const all = useMachines()
  const localNode = useQuery(identityQuery).data?.node.id
  const machines = all.filter((machine) => machine.online)
  const offline = all.filter((machine) => !machine.online)
  const scans = useQueries({
    queries: machines.map((machine) => ({
      queryKey: ["git-identities", "scan", machine.id],
      queryFn: async () => readScan(await api<unknown>("/api/git-identities/scan", { machine: machine.id }), machine.id === LOCAL ? localNode ?? LOCAL : machine.id, machine.name),
      retry: false,
    })),
  })
  const pending = scans.some((scan) => scan.isPending)
  const outdated = machines.filter((_, index) => needsGitUpdate(scans[index]?.error))
  const failed = machines.filter((_, index) => scans[index]?.error && !needsGitUpdate(scans[index]?.error))
  const candidates = groupScans(scans.flatMap((scan) => scan.data ? [scan.data] : []), known)
  const [checked, setChecked] = useState<Record<string, boolean>>({})
  const [keys, setKeys] = useState<Record<string, string>>({})
  const [defaultEmail, setDefaultEmail] = useState<string>()
  const isChecked = (candidate: Candidate) => !known.includes(candidate.email.toLowerCase()) && (checked[candidate.email] ?? candidate.plausible)
  const chosen = candidates.filter(isChecked)
  const fallback = defaultEmail && chosen.some((candidate) => candidate.email === defaultEmail) ? defaultEmail : chosen[0]?.email
  function selections() {
    return {
      default: known.length === 0 ? fallback : undefined,
      items: chosen.map((candidate) => {
        const key = candidate.keys.find((item) => `${item.machine}:${item.path}` === keys[candidate.email]) ?? candidate.key
        return { name: candidate.name, email: candidate.email, github: candidate.github, key: key ? { node: key.machine, path: key.path } : null }
      }),
    }
  }
  const save = useIntent({
    scope: creatingIdentity,
    request: (body: ReturnType<typeof selections>) => api("/api/git-identities/import", { method: "POST", body }),
    accepted: async () => { await queryClient.invalidateQueries({ queryKey: identitiesQuery.queryKey }); onDone() },
    failed: () => {},
  })
  return (
    <SheetContent className="w-160">
      <SheetTitle>Import from machines</SheetTitle>
      <SheetDescription>What each machine commits as today, grouped by email. Machines keep their own git settings for your shells and other tools.</SheetDescription>
      {pending && <RowSkeleton lines={2} />}
      {!pending && candidates.length === 0 && <Empty title="Nothing to import">No git name and email were found on the machines that answered.</Empty>}
      {candidates.length > 0 && (
        <FormGroup title={`Found on ${plural(new Set(candidates.flatMap((candidate) => candidate.machines)).size, "machine")}`}>
          {candidates.map((candidate) => {
            const keyLine = candidate.key ? undefined : candidate.keys.length === 0 ? "No key" : "No importable key"
            return (
              <FormRow key={candidate.email}
                label={<label className="flex items-center gap-(--s3)">
                  <Switch checked={isChecked(candidate)} disabled={known.includes(candidate.email.toLowerCase())} onCheckedChange={(value) => setChecked({ ...checked, [candidate.email]: value })} aria-label={`Import ${candidate.email}`} />
                  <span className="min-w-0 wrap-anywhere"><span className="font-medium">{candidate.name}</span> <span className="text-(--fg2)">{candidate.email}</span></span>
                </label>}
                description={<span className="ps-[calc(32px+var(--s3))]">{[known.includes(candidate.email.toLowerCase()) && "Already added", candidate.machines.join(", "), candidate.github && `@${candidate.github}`, keyLine].filter(Boolean).join(" · ")}</span>}
              >
                {candidate.key && candidate.keys.filter((key) => key.state === "importable").length > 1 ? (
                  <PopupSelect label={`Key for ${candidate.email}`} value={keys[candidate.email] ?? `${candidate.key.machine}:${candidate.key.path}`} onValueChange={(value) => setKeys({ ...keys, [candidate.email]: value })}
                    items={candidate.keys.filter((key) => key.state === "importable").map((key) => ({ value: `${key.machine}:${key.path}`, label: `${key.path.split("/").pop()} · ${key.machineName}`, detail: key.onGitHub ? "on GitHub" : undefined }))} />
                ) : candidate.key ? <span className="text-(length:--fs-sm)">{`${candidate.key.path.split("/").pop()} · ${candidate.key.machineName}`}</span> : null}
              </FormRow>
            )
          })}
        </FormGroup>
      )}
      {offline.length > 0 && <Banner tone="info">Offline · {offline.map((machine) => machine.name).join(", ")}</Banner>}
      {outdated.length > 0 && <Banner tone="warn">Needs update · {outdated.map((machine) => machine.name).join(", ")}</Banner>}
      {failed.length > 0 && (
        <Banner tone="warn" action={<Button size="sm" onClick={() => scans.forEach((scan) => {
          if (scan.error && !needsGitUpdate(scan.error)) void scan.refetch()
        })}>Retry</Button>}>
          Couldn't scan {failed.map((machine) => machine.name).join(", ")}. {scans.map((scan, index) => !needsGitUpdate(scan.error) && traceOf(scan.error) && <code key={machines[index]?.id}>{traceOf(scan.error)} </code>)}
        </Banner>
      )}
      {known.length === 0 && chosen.length > 1 && fallback && (
        <FormGroup>
          <FormRow label="Default for agents" description="Used wherever no project picks another.">
            <PopupSelect label="Default for agents" value={fallback} onValueChange={setDefaultEmail} items={chosen.map((candidate) => ({ value: candidate.email, label: candidate.name, detail: candidate.email }))} />
          </FormRow>
        </FormGroup>
      )}
      {save.error && <FieldError>Couldn’t import the identities. {errorText(save.error)} {traceOf(save.error) && <code>{traceOf(save.error)}</code>}</FieldError>}
      <SheetActions>
        {save.error && <Button variant="ghost" disabled={chosen.length === 0} onClick={() => save.mutate(selections())}>Retry</Button>}
        <Pending pending={save.isPending}><Button variant="primary" disabled={chosen.length === 0} onClick={() => { if (!save.isPending) save.mutate(selections()) }}>{`Import ${countIdentities(chosen.length)}`}</Button></Pending>
      </SheetActions>
    </SheetContent>
  )
}
