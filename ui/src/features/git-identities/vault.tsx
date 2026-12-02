import { useState } from "react"
import { Check, Copy, ExternalLink, Plus } from "lucide-react"
import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query"
import { Hash, Section } from "@/components/kit/data"
import { Banner, Empty, RowSkeleton, Spinner } from "@/components/kit/feedback"
import { Field, FieldError, FieldGrid, FieldLabel, FormGroup, FormRow, PopupSelect } from "@/components/kit/forms"
import { SegmentedControl, SegmentedControlItem } from "@/components/kit/list"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton, Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { StatusDot, StatusGlyph } from "@/components/kit/status-dot"
import { Button, buttonVariants } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Switch } from "@/components/ui/switch"
import { DropdownMenuSeparator } from "@/components/ui/dropdown-menu"
import { SignIn } from "@/features/agents/sign-in"
import { identityQuery, useMachines } from "@/features/machines/queries"
import { api, ApiError, errorText, LOCAL } from "@/lib/api"
import { hud, useCopied } from "@/lib/hud"
import { plural } from "@/lib/format"
import { useIntent } from "@/lib/intent"
import { groupScans, identitiesQuery, identityState, needsGitUpdate, readIdentity, readProfile, readScan, stateWord, type Candidate, type GitIdentity, type Profile } from "./model"

const LOGIN = "/api/git-identities/github/login"
const bindings = (count: number) => plural(count, "binding")
const countIdentities = (count: number) => `${count} ${count === 1 ? "identity" : "identities"}`

// Vault → Git identities: who agents commit as, on every machine.
export function GitIdentities() {
  const identities = useQuery(identitiesQuery)
  const [sheet, setSheet] = useState<"add" | "import" | { signIn: string }>()
  const group = (children: React.ReactNode) => <Section title="Git identities">{children}</Section>
  if (needsGitUpdate(identities.error)) return group(<FormGroup><FormRow label={<StatusDot state="needsUpdate" />} description="Update Agentpack on this machine to manage git identities." /></FormGroup>)
  if (identities.error instanceof ApiError && identities.error.status === 403) return group(<FormGroup><FormRow label="Only the gateway owner can manage git identities." /></FormGroup>)
  if (identities.error) return group(<Banner tone="warn" action={<Button size="sm" onClick={() => void identities.refetch()}>Retry</Button>}>Couldn't load git identities.</Banner>)
  if (!identities.data) return group(<RowSkeleton lines={2} />)
  const data = identities.data
  const fallback = data.identities.find((identity) => identity.id === data.defaultId)
  return (
    <Section title="Git identities">
      {data.identities.length > 0 && (
        <div className="mb-(--s3) flex flex-wrap justify-end gap-(--s2)">
          <Button size="sm" variant="ghost" onClick={() => setSheet("import")}>Import from machines…</Button>
          <Button size="sm" onClick={() => setSheet("add")}><Plus aria-hidden data-icon="inline-start" />Add identity…</Button>
        </div>
      )}
      {data.identities.length === 0 ? (
        <FormGroup>
          <Empty title="No git identities">
            Agents commit with each machine's own git settings. Add an identity to use the same one on every machine.
            <span className="mt-(--s4) flex flex-wrap justify-center gap-(--s3)">
              <Button size="sm" variant="primary" onClick={() => setSheet("import")}>Import from machines…</Button>
              <Button size="sm" onClick={() => setSheet("add")}>Add identity…</Button>
            </span>
          </Empty>
        </FormGroup>
      ) : (
        <FormGroup footer={fallback ? `Agents commit as ${fallback.label} unless a project or session picks another.` : "No default: agents use each machine's git settings unless a project picks an identity."}>
          {data.identities.map((identity) => (
            <IdentityRow key={identity.id} identity={identity} isDefault={identity.id === data.defaultId} onSignIn={() => setSheet({ signIn: identity.id })} />
          ))}
        </FormGroup>
      )}
      <Sheet open={sheet !== undefined} onOpenChange={(open) => !open && setSheet(undefined)}>
        {sheet === "add" && <AddIdentitySheet onDone={() => setSheet(undefined)} />}
        {sheet === "import" && <ImportSheet known={data.identities.map((identity) => identity.email.toLowerCase())} onDone={() => setSheet(undefined)} />}
        {typeof sheet === "object" && <ReauthSheet identity={data.identities.find((identity) => identity.id === sheet.signIn)} onDone={() => setSheet(undefined)} />}
      </Sheet>
    </Section>
  )
}

function useIdentityAction<T>(run: (input: T) => Promise<unknown>, failure: string) {
  const queryClient = useQueryClient()
  return useIntent({
    request: run,
    accepted: () => queryClient.invalidateQueries({ queryKey: ["git-identities"] }),
    failed: (error, _, retry) => hud.error(`${failure}. ${errorText(error)}`, retry),
  })
}

function Avatar({ name }: { name: string }) {
  return <span aria-hidden className="grid size-7 shrink-0 place-items-center rounded-full bg-(--track) text-(length:--fs-sm) font-semibold text-(--fg2)">{name.trim().charAt(0).toUpperCase() || "?"}</span>
}

function IdentityRow({ identity, isDefault, onSignIn }: { identity: GitIdentity; isDefault: boolean; onSignIn: () => void }) {
  const [deleting, setDeleting] = useState(false)
  const [removeKey, setRemoveKey] = useState(true)
  const [copied, copy] = useCopied()
  const state = identityState(identity)
  const path = `/api/git-identities/${encodeURIComponent(identity.id)}` as const
  const queryClient = useQueryClient()
  const useNoreply = useMutation({
    mutationFn: (email: string) => api(path, { method: "PATCH", body: { email } }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["git-identities"] }),
  })
  const makeDefault = useIdentityAction((id: string) => api("/api/git-identities/default", { method: "PUT", body: { id } }), "Couldn't change the default")
  const createKey = useIdentityAction(() => api(`${path}/key`, { method: "POST", body: { upload: Boolean(identity.github) } }), `Couldn't create a key for ${identity.label}`)
  const upload = useIdentityAction(() => api(`${path}/github/keys`, { method: "POST" }), "GitHub didn't accept the key")
  const remove = useIdentityAction((removeGitHubKey: boolean) => api(path, {
    method: "DELETE",
    query: removeGitHubKey ? { remove_github_key: "true" } : undefined,
  }), `Couldn't delete ${identity.label}`)
  const canRemoveGitHubKey = Boolean(identity.github && identity.key?.onGitHub)
  const facts = [`${identity.name} <${identity.email}>`, identity.github && `@${identity.github.login}`, !identity.key && "no key", identity.uses > 0 && bindings(identity.uses)].filter(Boolean).join(" · ")
  return (
    <FormRow
      label={<span className="flex items-center gap-(--s4)">
        <Avatar name={identity.label} />
        <span className="min-w-0 font-medium wrap-anywhere">{identity.label}</span>
        {isDefault && <span className="rounded-(--r-xs) bg-(--accent-tint) px-(--s2) text-(length:--fs-xs) font-medium text-(--accent)">Default</span>}
      </span>}
      description={<span className="flex flex-wrap items-center gap-x-(--s3) ps-[calc(28px+var(--s4))]">
        <span className="wrap-anywhere">{facts}</span>
        {state === "notVerified" && <span className="flex items-center gap-(--s2)"><StatusGlyph state="needsYou" />{stateWord.notVerified}</span>}
        {identity.key && <Hash value={identity.key.fingerprint} className="text-(--fg3)" />}
        {identity.key && identity.github && !identity.key.onGitHub && <span className="text-(--warn-word)">Key not on GitHub</span>}
      </span>}
      detail={state === "notVerified" && identity.github && (
        <div className="flex min-w-0 flex-col gap-(--s2) ps-[calc(28px+var(--s4))] text-(length:--fs-sm) text-(--fg2) wrap-anywhere">
          <span>To show Verified on GitHub, use an email verified by @{identity.github.login}.</span>
          <span className="flex flex-wrap gap-(--s2)">
            {identity.github.noreply && <Button size="sm" disabled={useNoreply.isPending} onClick={() => useNoreply.mutate(identity.github!.noreply)}>Use noreply</Button>}
            <a className={buttonVariants({ size: "sm", variant: "ghost" })} href="https://github.com/settings/emails" target="_blank" rel="noreferrer noopener"><ExternalLink aria-hidden data-icon="inline-start" />Add email on GitHub</a>
          </span>
          {useNoreply.error && <FieldError>{errorText(useNoreply.error)}</FieldError>}
        </div>
      )}
    >
      {identity.key && (
        <Button size="sm" variant="ghost" aria-label={copied ? "Copied" : "Copy public key"} onClick={() => copy(identity.key!.publicKey)}>
          {copied ? <Check aria-hidden /> : <Copy aria-hidden />}
        </Button>
      )}
      <Menu>
        <MenuTrigger render={<RowMoreButton aria-label={`${identity.label} actions`} className="opacity-100" />} />
        <MenuContent align="end">
          <MenuItem disabled={makeDefault.isPending} onClick={() => makeDefault.mutate(isDefault ? "" : identity.id)}>
            {isDefault ? "Clear default" : "Use by default"}
          </MenuItem>
          <MenuItem onClick={onSignIn}>{identity.github ? "Sign in to GitHub again…" : "Sign in to GitHub…"}</MenuItem>
          {identity.key && identity.github && !identity.key.onGitHub && <MenuItem onClick={() => upload.mutate(undefined)}>Add key to GitHub</MenuItem>}
          {!identity.key && <MenuItem disabled={createKey.isPending} onClick={() => createKey.mutate(undefined)}>Create key</MenuItem>}
          <DropdownMenuSeparator />
          <MenuItem danger disabled={remove.isPending} onClick={() => { setRemoveKey(true); setDeleting(true) }}>Delete…</MenuItem>
        </MenuContent>
      </Menu>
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
    </FormRow>
  )
}

// gh's own device login runs on this machine; the sheet shows its code, then GitHub's profile fills the form.
function AddIdentitySheet({ onDone }: { onDone: () => void }) {
  const [host, setHost] = useState<"github" | "other">("github")
  return (
    <SheetContent>
      <SheetTitle>Add git identity</SheetTitle>
      <SheetDescription>Agents on every machine commit, push and sign as this identity wherever it applies.</SheetDescription>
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
  const profile = useQuery({
    queryKey: ["git-identity-login-profile", step],
    queryFn: async () => readProfile(await api<unknown>(`${LOGIN}/${encodeURIComponent(step!)}/profile`)),
    enabled: Boolean(step),
    staleTime: Infinity,
    retry: false,
  })
  if (!step) {
    return <SignIn machine={LOCAL} machineName={machine?.name ?? "this machine"} harness="github" title="GitHub" path={LOGIN}
      methods={[{ id: "browser", label: "GitHub" }]} onSignedIn={(done) => setStep(done.id)} onCancel={onDone} />
  }
  if (profile.error) return <>
    <FieldError>{needsGitUpdate(profile.error) ? "Needs update" : "Couldn't read the GitHub account."}</FieldError>
    <SheetActions><Button variant="primary" onClick={() => setStep(undefined)}>Sign in again</Button></SheetActions>
  </>
  if (!profile.data) return <p role="status" className="flex items-center gap-(--s3) text-(--fg2)"><Spinner /> Reading your GitHub account…</p>
  return <ConfirmForm key={step} login={step} profile={profile.data} machineName={machine?.name} onDone={onDone} />
}

function ConfirmForm({ login, profile, machineName, onDone }: { login: string; profile: Profile; machineName?: string; onDone: () => void }) {
  const queryClient = useQueryClient()
  const [label, setLabel] = useState("")
  const [name, setName] = useState(profile.name || profile.login)
  const [email, setEmail] = useState((profile.private && profile.noreply) || profile.emails[0] || profile.noreply)
  const [createKey, setCreateKey] = useState(true)
  const [upload, setUpload] = useState(true)
  const save = useMutation({
    mutationFn: () => api("/api/git-identities", { method: "POST", body: { label: label.trim() || undefined, name: name.trim(), email, github_login: login, key: createKey ? "create" : "none", upload: createKey && upload } }),
    onSuccess: () => { void queryClient.invalidateQueries({ queryKey: ["git-identities"] }); onDone() },
  })
  return (
    <form className="flex flex-col gap-(--dlg-gap)" onSubmit={(event) => { event.preventDefault(); if (name.trim() && email) save.mutate() }}>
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
      {save.error && <FieldError>{errorText(save.error, "Couldn't create the identity.")}</FieldError>}
      <SheetActions><Button type="submit" variant="primary" disabled={!name.trim() || !email || save.isPending}>{save.isPending ? "Creating…" : "Create identity"}</Button></SheetActions>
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
  const save = useMutation({
    mutationFn: async () => readIdentity(await api<unknown>("/api/git-identities", { method: "POST", body: { label: label.trim() || undefined, name: name.trim(), email: email.trim(), key, ...(key === "paste" ? { private_key: privateKey } : {}) } })),
    onSuccess: (identity) => {
      void queryClient.invalidateQueries({ queryKey: ["git-identities"] })
      const publicKey = identity.key?.publicKey
      if (publicKey) setCreated(publicKey)
      else onDone()
    },
  })
  if (created) {
    return (
      <div className="flex flex-col gap-(--dlg-gap)">
        <p className="text-(length:--fs-sm)">Add this key to GitLab, or your host, for push and signing.</p>
        <code className="block rounded-(--r-ctl) bg-(--track) p-(--s4) font-(family-name:--mono) text-(length:--fs-sm) break-all select-all">{created}</code>
        <SheetActions cancelLabel="Done">
          <Button type="button" variant="primary" onClick={() => copy(created)}>{copied ? <Check aria-hidden /> : <Copy aria-hidden />}{copied ? "Copied" : "Copy public key"}</Button>
        </SheetActions>
      </div>
    )
  }
  const valid = name.trim() && /.+@.+/.test(email) && (key !== "paste" || privateKey.includes("PRIVATE KEY"))
  return (
    <form className="flex flex-col gap-(--dlg-gap)" onSubmit={(event) => { event.preventDefault(); if (valid) save.mutate() }}>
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
            className="w-full rounded-(--r-ctl) bg-(--track) p-(--s3) font-(family-name:--mono) text-(length:--fs-sm) outline-none focus:ring-2 focus:ring-(--accent-soft)" />
          <p className="text-(length:--fs-sm) text-(--fg2)">Keys with a passphrase can't be used: agents can't type it.</p>
        </Field>
      )}
      {save.error && <FieldError>{errorText(save.error, "Couldn't create the identity.")}</FieldError>}
      <SheetActions><Button type="submit" variant="primary" disabled={!valid || save.isPending}>{save.isPending ? "Creating…" : "Create identity"}</Button></SheetActions>
    </form>
  )
}

function ReauthSheet({ identity, onDone }: { identity?: GitIdentity; onDone: () => void }) {
  const queryClient = useQueryClient()
  const machine = useMachines().find((item) => item.id === LOCAL)
  const attach = useMutation({
    mutationFn: (login: string) => api(`/api/git-identities/${encodeURIComponent(identity!.id)}/github`, { method: "PUT", body: { github_login: login } }),
    onSuccess: () => { void queryClient.invalidateQueries({ queryKey: ["git-identities"] }); onDone() },
  })
  if (!identity) return null
  return (
    <SheetContent>
      <SheetTitle>Sign in to GitHub for {identity.label}</SheetTitle>
      <SheetDescription>gh and HTTPS pushes use this login wherever {identity.label} applies.</SheetDescription>
      <SignIn machine={LOCAL} machineName={machine?.name ?? "this machine"} harness="github" title="GitHub" path={LOGIN}
        methods={[{ id: "browser", label: "GitHub" }]} onSignedIn={(step) => attach.mutate(step.id)} onCancel={onDone} />
      {attach.isError && <>
        <FieldError>{errorText(attach.error)}</FieldError>
        <SheetActions><Button variant="primary" onClick={() => attach.mutate(attach.variables)}>Retry</Button></SheetActions>
      </>}
    </SheetContent>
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
  const save = useMutation({
    mutationFn: () => api("/api/git-identities/import", { method: "POST", body: {
      default: known.length === 0 ? fallback : undefined,
      items: chosen.map((candidate) => {
        const key = candidate.keys.find((item) => `${item.machine}:${item.path}` === keys[candidate.email]) ?? candidate.key
        return { name: candidate.name, email: candidate.email, github: candidate.github, key: key ? { node: key.machine, path: key.path } : null }
      }),
    } }),
    onSuccess: () => { void queryClient.invalidateQueries({ queryKey: ["git-identities"] }); onDone() },
  })
  return (
    <SheetContent className="w-160">
      <SheetTitle>Import from machines</SheetTitle>
      <SheetDescription>What each machine commits as today, grouped by email. Machines keep their own git settings for your shells and other tools.</SheetDescription>
      {pending && <p role="status" className="flex items-center gap-(--s3) text-(--fg2)"><Spinner /> Asking {plural(machines.length, "machine")}…</p>}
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
          Couldn't scan {failed.map((machine) => machine.name).join(", ")}.
        </Banner>
      )}
      {known.length === 0 && chosen.length > 1 && fallback && (
        <FormGroup>
          <FormRow label="Default for agents" description="Used wherever no project picks another.">
            <PopupSelect label="Default for agents" value={fallback} onValueChange={setDefaultEmail} items={chosen.map((candidate) => ({ value: candidate.email, label: candidate.name, detail: candidate.email }))} />
          </FormRow>
        </FormGroup>
      )}
      {save.error && <FieldError>{errorText(save.error, "Couldn't import.")}</FieldError>}
      <SheetActions>
        <Button variant="primary" disabled={chosen.length === 0 || save.isPending} onClick={() => save.mutate()}>{`Import ${countIdentities(chosen.length)}`}</Button>
      </SheetActions>
    </SheetContent>
  )
}
