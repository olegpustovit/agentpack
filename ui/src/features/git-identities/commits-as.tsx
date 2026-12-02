import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { Hash, Section } from "@/components/kit/data"
import { FieldError, FormGroup, FormRow, PopupSelect } from "@/components/kit/forms"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { StatusGlyph } from "@/components/kit/status-dot"
import { Button } from "@/components/ui/button"
import { api, errorText } from "@/lib/api"
import { useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { identitiesQuery, identityState, MACHINE, needsGitUpdate, pickerItems, reasonText, resolvedQuery, scopeLabel, sessionIdentityQuery, type GitIdentities, type Resolved, type Scope } from "./model"

const INHERIT = "inherit"

function inheritedLabel(resolved: Resolved, data: GitIdentities): string {
  const identity = data.identities.find((item) => item.id === resolved.identity)
  if (resolved.via === "owner" && identity) return identity.label
  if (resolved.via === "default" && identity) return `Default (${identity.label})`
  return "Inherit"
}

// Project page: who agents commit as in this project, where that comes from, and what will go wrong.
export function ProjectGitGroup({ machine, machineName, directory }: { machine: string; machineName: string; directory: string }) {
  const queryClient = useQueryClient()
  const identities = useQuery(identitiesQuery)
  const resolved = useQuery(resolvedQuery(machine, directory))
  const bind = useMutation({
    mutationFn: (binding: { scope: Scope; identity: string; replace?: boolean } | null) => api("/api/git-identity-bindings", {
      machine,
      method: binding === null ? "DELETE" : "PUT",
      body: { path: directory, ...binding },
    }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["git-identities"] }),
  })
  if (needsGitUpdate(identities.error) || needsGitUpdate(resolved.error)) {
    return <FormGroup title="Git"><FormRow label={<span className="flex items-center gap-(--s2)"><StatusGlyph state="needsUpdate" />Needs update</span>} description={`Update Agentpack on ${machineName} to choose who agents commit as.`} /></FormGroup>
  }
  if (!identities.data || !resolved.data) return null
  const data = identities.data
  const current = resolved.data
  const { via } = current
  const bound = via === "repo" || via === "folder"
  const value = bound ? current.identity ?? MACHINE : INHERIT
  const identity = data.identities.find((item) => item.id === current.identity)
  const remote = current.remote
  const items = [{ value: INHERIT, label: inheritedLabel(current, data), detail: current.via === "owner" ? reasonText(current) : undefined },
    ...pickerItems(data)]
  const scope: Scope = bound ? via : remote ? "repo" : "folder"
  const scopes = (remote ? ["repo", "owner", "folder"] as const : ["folder"] as const)
    .map((item) => ({ value: item, label: scopeLabel(item, remote ?? directory, machineName) }))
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
      <FormRow label="Commits as"
        description={<span className="wrap-anywhere">{identity ? `${identity.name} <${identity.email}> · ${reasonText(current, machineName)}` : reasonText(current, machineName)}</span>}
        detail={bind.error && <FieldError>{needsGitUpdate(bind.error) ? "Needs update" : `Couldn't change the identity. ${errorText(bind.error)}`}</FieldError>}>
        <PopupSelect label="Commits as" value={value} disabled={bind.isPending} items={items}
          onValueChange={(next) => bind.mutate(next === INHERIT ? null : { scope, identity: next === MACHINE ? "" : next })} />
      </FormRow>
      {bound && remote && (
        <FormRow label="Applies to">
          <PopupSelect label="Applies to" value={scope} disabled={bind.isPending} items={scopes}
            onValueChange={(next) => {
              const selected = scopes.find((item) => item.value === next)
              if (selected) bind.mutate({ scope: selected.value, identity: current.identity ?? "", replace: true })
            }} />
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
    </FormGroup>
  )
}

// New session: a compact pop-up beside Agent and Model. A change applies to this session only.
export function SessionGitSelect({ machine, directory, value, onChange, onProject }: { machine: string; directory: string; value?: string; onChange: (value?: string) => void; onProject: () => void }) {
  const identities = useQuery(identitiesQuery)
  const resolved = useQuery(resolvedQuery(machine, directory))
  if (needsGitUpdate(identities.error) || needsGitUpdate(resolved.error)) return <GitNeedsUpdate />
  if (!identities.data || !resolved.data || identities.data.identities.length === 0) return null
  const data = identities.data
  const inherited = data.identities.find((item) => item.id === resolved.data.identity)
  const items = [
    { value: INHERIT, label: inherited ? `Git: ${inherited.label}` : "Git: machine", detail: reasonText(resolved.data) },
    ...pickerItems(data).map((item) => ({ ...item, label: `Git: ${item.label}`, group: item.group ?? "This session only" })),
    { value: "project", label: "Set for this project…", group: " " },
  ]
  return (
    <span data-ui="sidebar.pick-git" className="contents">
      <PopupSelect label="Git identity" value={value ?? INHERIT} items={items}
        onValueChange={(next) => next === "project" ? onProject() : onChange(next === INHERIT ? undefined : next)} />
    </span>
  )
}

function GitNeedsUpdate() {
  return <span className="flex items-center gap-(--s2) text-(length:--fs-sm) text-(--fg2)"><StatusGlyph state="needsUpdate" />Needs update</span>
}

// Chat inspector: what the agent actually got. The environment is fixed at start, so a change restarts.
export function SessionGitSection({ machine, sessionId, readOnly }: { machine: string; sessionId: string; readOnly?: boolean }) {
  const queryClient = useQueryClient()
  const identities = useQuery(identitiesQuery)
  const options = sessionIdentityQuery(machine, sessionId)
  const resolved = useQuery(options)
  const [next, setNext] = useState<string>()
  const restart = useIntent({
    request: (identity: string, operationId) => api(`/api/sessions/${encodeURIComponent(sessionId)}/restart`, {
      machine, method: "POST", body: { operation_id: operationId, git_identity: identity },
    }),
    accepted: () => queryClient.invalidateQueries({ queryKey: options.queryKey }),
    failed: (error, _, retry) => hud.error(`Couldn't restart the chat. ${errorText(error)}`, retry),
  })
  if (needsGitUpdate(identities.error) || needsGitUpdate(resolved.error)) return <Section title="Commits as"><GitNeedsUpdate /></Section>
  if (!identities.data || !resolved.data) return null
  const identity = identities.data.identities.find((item) => item.id === resolved.data.identity)
  const target = identities.data.identities.find((item) => item.id === next)
  const missing = resolved.data.identity && !identity
  return (
    <Section title="Commits as">
      <div className="flex min-w-0 flex-col items-start gap-(--s2) wrap-anywhere">
        <span className="font-medium">{identity?.label ?? (missing ? "Deleted identity" : "Machine's git settings")}</span>
        {identity && <span className="text-(--fg2)">{`${identity.name} <${identity.email}>`}</span>}
        <span className="text-(--fg3)">{reasonText(resolved.data)}</span>
        {identity?.key && <Hash value={identity.key.fingerprint} className="self-start text-(--fg3)" />}
        {missing && <p className="flex items-center gap-(--s2) text-(--fg2)"><StatusGlyph state="needsYou" />Restart and choose another identity.</p>}
        {!readOnly && (restart.isPending ? (
          <Button size="sm" disabled>Restarting</Button>
        ) : (
          <PopupSelect label="Change identity" value={resolved.data.identity ?? MACHINE}
            items={pickerItems(identities.data).map((item) => ({ ...item, label: item.value === (resolved.data.identity ?? MACHINE) ? item.label : `Restart with ${item.label}` }))}
            onValueChange={(value) => value !== (resolved.data.identity ?? MACHINE) && setNext(value)} />
        ))}
      </div>
      <ConfirmAlert open={next !== undefined} onOpenChange={(open) => !open && setNext(undefined)}>
        {next !== undefined && <ConfirmAlertContent
          title={target ? `Restart with “${target.label}”?` : "Restart with the machine's git settings?"}
          description="The agent restarts and keeps the conversation. Its next commits use the new identity."
          destructive={false}
          destructiveLabel="Restart"
          onConfirm={() => { restart.mutate(next === MACHINE ? "" : next); setNext(undefined) }}
        />}
      </ConfirmAlert>
    </Section>
  )
}
