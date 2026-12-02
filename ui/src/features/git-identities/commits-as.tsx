import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { Hash, Section } from "@/components/kit/data"
import { FieldError, FormGroup, FormRow, PopupSelect } from "@/components/kit/forms"
import { SegmentedControl, SegmentedControlItem } from "@/components/kit/list"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { StatusGlyph } from "@/components/kit/status-dot"
import { Button } from "@/components/ui/button"
import { api, errorText, routeMissing } from "@/lib/api"
import { hud } from "@/lib/hud"
import { identitiesQuery, identityState, MACHINE, pickerItems, readResolved, reasonText, resolvedQuery, scopeLabel, type GitIdentities, type Resolved, type Scope } from "./model"

const INHERIT = "inherit"

function inheritedLabel(resolved: Resolved, data: GitIdentities): string {
  const identity = data.identities.find((item) => item.id === resolved.identity)
  if (resolved.via === "owner") return identity ? identity.label : "Machine's git settings"
  if (resolved.via === "default" && identity) return `Default (${identity.label})`
  return "Default"
}

// Project page: who agents commit as in this project, where that comes from, and what will go wrong.
export function ProjectGitGroup({ machine, machineName, directory }: { machine: string; machineName: string; directory: string }) {
  const queryClient = useQueryClient()
  const identities = useQuery(identitiesQuery)
  const resolved = useQuery(resolvedQuery(machine, directory))
  const bind = useMutation({
    mutationFn: (body: { scope?: Scope; identity?: string; replace?: boolean; remove?: boolean }) => api("/api/git-identity-bindings", {
      machine, method: body.remove ? "DELETE" : "PUT", body: { path: directory, ...body },
    }),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: ["git-identities"] }),
  })
  if (routeMissing(identities.error) || routeMissing(resolved.error)) {
    return <FormGroup title="Git"><FormRow label={<span className="flex items-center gap-(--s2)"><StatusGlyph state="needsUpdate" />Needs update</span>} description={`Update Agentpack on ${machineName} to choose who agents commit as.`} /></FormGroup>
  }
  if (!identities.data || !resolved.data) return null
  const data = identities.data
  const current = resolved.data
  const own = current.via === "repo" || current.via === "folder"
  const value = own ? current.identity ?? MACHINE : INHERIT
  const identity = data.identities.find((item) => item.id === current.identity)
  const remote = current.remote
  const items = [{ value: INHERIT, label: inheritedLabel(current.via === "repo" || current.via === "folder" ? { ...current, via: "default", identity: data.defaultId } : current, data), detail: current.via === "owner" ? scopeLabel("owner", current.target ?? "") : undefined },
    ...pickerItems(data, false)]
  const scope: Scope = own ? current.via as Scope : remote ? "repo" : "folder"
  const warnings = [
    identity?.github && current.canPush === false && remote && `@${identity.github.login} can't push to ${remote.split("/").slice(1).join("/")}.`,
    identity && identityState(identity) === "notVerified" && `Commits won't show Verified: ${identity.email} isn't on @${identity.github?.login}.`,
  ].filter(Boolean) as string[]
  const footer = [
    current.repoEmail && identity && current.repoEmail !== identity.email && `This repository's own git config says ${current.repoEmail}; agents ignore it.`,
    "Running chats keep the identity they started with.",
  ].filter(Boolean).join(" ")
  return (
    <FormGroup title="Git" footer={footer}>
      <FormRow label="Commits as" description={identity ? `${identity.name} <${identity.email}> · ${reasonText(current, machineName)}` : reasonText(current, machineName)}>
        <PopupSelect label="Commits as" value={value} disabled={bind.isPending} items={items}
          onValueChange={(next) => bind.mutate(next === INHERIT ? { remove: true } : { scope, identity: next === MACHINE ? "" : next })} />
      </FormRow>
      {own && (
        <FormRow label="Applies to">
          <SegmentedControl aria-label="Applies to" value={[scope]} onValueChange={([next]) => next && next !== scope && bind.mutate({ scope: next as Scope, identity: current.identity ?? "", replace: true })}>
            {remote && <SegmentedControlItem value="repo">This repository</SegmentedControlItem>}
            {remote && <SegmentedControlItem value="owner">{scopeLabel("owner", remote)}</SegmentedControlItem>}
            <SegmentedControlItem value="folder">{scopeLabel("folder", directory, machineName)}</SegmentedControlItem>
          </SegmentedControl>
        </FormRow>
      )}
      {warnings.map((warning) => (
        <FormRow key={warning} label={<span className="flex items-center gap-(--s2)"><StatusGlyph state="needsYou" />{warning}</span>} />
      ))}
      {data.identities.length === 0 && (
        <FormRow label="No git identities yet" description="Agents here use the machine's own git settings.">
          <Link to="/settings/$pane" params={{ pane: "connections" }} className="text-(length:--fs-sm) text-(--accent) hover:underline">Add in Vault…</Link>
        </FormRow>
      )}
      {bind.error && <FormRow label={<FieldError>{errorText(bind.error, "Couldn't change the identity.")}</FieldError>} />}
    </FormGroup>
  )
}

// New session: a compact pop-up beside Agent and Model. A change applies to this session only.
export function SessionGitSelect({ machine, directory, value, onChange, onProject }: { machine: string; directory: string; value?: string; onChange: (value?: string) => void; onProject: () => void }) {
  const identities = useQuery(identitiesQuery)
  const resolved = useQuery(resolvedQuery(machine, directory))
  if (!identities.data || !resolved.data || identities.data.identities.length === 0) return null
  const data = identities.data
  const inherited = data.identities.find((item) => item.id === resolved.data.identity)
  const items = [
    { value: INHERIT, label: inherited ? `Git: ${inherited.label}` : "Git: machine", detail: reasonText(resolved.data) },
    ...pickerItems(data, false).filter((item) => item.value !== resolved.data.identity).map((item) => ({ ...item, label: `Git: ${item.label}`, group: item.group ?? "This session only" })),
    { value: "project", label: "Set for this project…", group: " " },
  ]
  return (
    <span data-ui="sidebar.pick-git" className="contents">
      <PopupSelect label="Git identity" value={value ?? INHERIT} items={items}
        onValueChange={(next) => next === "project" ? onProject() : onChange(next === INHERIT ? undefined : next)} />
    </span>
  )
}

// Chat inspector: what the agent actually got. The environment is fixed at start, so a change restarts.
export function SessionGitSection({ machine, sessionId, readOnly }: { machine: string; sessionId: string; readOnly?: boolean }) {
  const queryClient = useQueryClient()
  const identities = useQuery(identitiesQuery)
  const resolved = useQuery({
    queryKey: ["git-identities", "session", machine, sessionId],
    queryFn: async () => readResolved(await api<unknown>(`/api/sessions/${encodeURIComponent(sessionId)}/git-identity`, { machine })),
    retry: false,
  })
  const [next, setNext] = useState<string>()
  const restart = useMutation({
    mutationFn: (identity: string) => api(`/api/sessions/${encodeURIComponent(sessionId)}/restart`, { machine, method: "POST", body: { git_identity: identity } }),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: ["git-identities", "session", machine, sessionId] }),
    onError: (error) => hud.error(`Couldn't restart the chat: ${errorText(error)}`),
  })
  if (!identities.data || !resolved.data) return null
  const identity = identities.data.identities.find((item) => item.id === resolved.data.identity)
  const target = identities.data.identities.find((item) => item.id === next)
  const missing = resolved.data.identity && !identity
  return (
    <Section title="Commits as">
      <div className="flex min-w-0 flex-col gap-(--s2)">
        <span className="font-medium">{identity?.label ?? (missing ? "Deleted identity" : "Machine's git settings")}</span>
        {identity && <span className="text-(--fg2)">{`${identity.name} <${identity.email}>`}</span>}
        <span className="text-(--fg3)">{reasonText(resolved.data)}</span>
        {identity?.key && <Hash value={identity.key.fingerprint} className="self-start text-(--fg3)" />}
        {missing && <p className="flex items-center gap-(--s2) text-(--fg2)"><StatusGlyph state="needsYou" />Restart to commit as your default.</p>}
        {!readOnly && (
          <PopupSelect label="Change identity" value={resolved.data.identity ?? MACHINE}
            items={pickerItems(identities.data, false).map((item) => ({ ...item, label: item.value === (resolved.data.identity ?? MACHINE) ? item.label : `Restart with ${item.label}` }))}
            onValueChange={(value) => value !== (resolved.data.identity ?? MACHINE) && setNext(value)} />
        )}
      </div>
      <ConfirmAlert open={next !== undefined} onOpenChange={(open) => !open && setNext(undefined)}>
        {next !== undefined && <ConfirmAlertContent
          title={`Restart with ${target?.label ?? "the machine's git settings"}?`}
          description="The agent restarts and keeps the conversation. Its next commits use the new identity."
          destructive={false}
          destructiveLabel="Restart"
          onConfirm={() => { restart.mutate(next === MACHINE ? "" : next); setNext(undefined) }}
        />}
      </ConfirmAlert>
      {restart.isPending && <Button size="sm" disabled className="mt-(--s2)">Restarting…</Button>}
    </Section>
  )
}
