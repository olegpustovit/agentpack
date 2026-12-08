import { useId, useState, type ReactNode } from "react"
import { Kbd, Pending } from "@/components/kit/feedback"
import { FieldError } from "@/components/kit/forms"
import { Button, buttonVariants } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { api, traceOf } from "@/lib/api"
import { cn } from "@/lib/utils"
import { useIntent } from "@/lib/intent"
import type { ElicitationField, ElicitationPayload, PermissionPayload, ThreadItem } from "./model"
import { conversationErrorMessage, conversationNeedsUpdate } from "./queries"

const isMac = typeof navigator !== "undefined" && /Mac|iP(hone|ad)/.test(navigator.platform)

// Buttons never wrap, so long answers get a full-width row each that does.
const stackedOption = "h-auto w-full justify-start py-(--s2) text-start whitespace-normal"
const long = (label: string) => label.length > 40

// Answer cards for permission and elicitation requests. The sessions home renders them too,
// so this file must stay free of markdown, diff and highlight imports (check-size.ts enforces it).
type RequestCardProps = {
  item: ThreadItem
  machine: string
  sessionId: string
  readOnly?: boolean
  onAnswer?: (active: boolean) => void
}

function RequestFailure({ machine, action, error, retry }: { machine: string; action: string; error: Error; retry?: () => void }) {
  const trace = traceOf(error)
  return (
    <div className="mt-(--s3) flex flex-wrap items-center gap-(--s2)">
      <FieldError>{conversationErrorMessage(machine, action, error)}{trace && <> · Trace <code>{trace}</code></>}</FieldError>
      {retry && !conversationNeedsUpdate(error) && <Button type="button" size="sm" onClick={retry}>Retry</Button>}
    </div>
  )
}

// An answered or dead request is one grey line, never the lime slab.
const settled = "flex min-h-(--row-h) items-center text-(length:--t-meta) text-(--text2)"

export function ElicitationCard({ item, machine, sessionId, readOnly, onAnswer, agent, who, count }: RequestCardProps & { agent?: string; who?: ReactNode; count?: string }) {
  const ask = item.data as ElicitationPayload & { optionIds?: string[]; allowMultiple?: boolean }
  const [selected, setSelected] = useState<string[]>([])
  const [values, setValues] = useState<Record<string, string | string[]>>({})
  const [retryAnswer, setRetryAnswer] = useState<() => void>()
  const answer = useIntent({
    request: (value: string, idempotencyKey) =>
      api(`/api/sessions/${encodeURIComponent(sessionId)}/conversation/elicitation`, {
        machine,
        method: "POST",
        idempotencyKey,
        body: { elicitation_id: ask.elicitationId, value },
      }),
    apply: () => {
      onAnswer?.(true)
      return () => onAnswer?.(false)
    },
    failed: (_error, _value, retry) => setRetryAnswer(() => retry),
  })
  const submitted = answer.isPending || answer.isSuccess ? answer.input : undefined
  const result = ask.result
  // Older workers logged the URL as the prompt.
  const link = ask.agentElicitationId ? ask.url ?? ask.prompt : undefined
  const stacked = (ask.choices ?? []).some(long)
  if (ask.resolved || ask.inactive || (submitted !== undefined && !answer.error)) {
    return (
      <div data-slot="elicitation-card" data-ui="request.ask">
        <p role="status" className={cn(settled, "[overflow-wrap:anywhere]")}>
          {ask.resolved ? `Answered: ${answerSummary(ask, result?.value)}` : ask.inactive ? "No longer active" : <Pending pending={answer.isPending}>Answered: {answerSummary(ask, submitted)}</Pending>}
        </p>
      </div>
    )
  }
  return (
    <div data-slot="elicitation-card" data-ui="request.ask" className="slab p-(--s6)">
      <div>
      {agent && <p className="mb-(--s2) flex items-center gap-(--s4) text-(length:--t-small)">{who}{agent} asks</p>}
      <div className="flex items-start gap-(--s4)">
        <p className="text-(length:--t-head) leading-tight font-[650] tracking-[-.01em]">{ask.prompt ?? "Input needed"}</p>
        {count && <span role="status" className="shrink-0 text-(length:--t-small) leading-5">{count}</span>}
      </div>
      {readOnly ? (
        <p className="mt-(--s2) text-(length:--fs-sm) text-(--text2)">Saved request · read-only</p>
      ) : ask.fields?.length ? (
        <ElicitationForm fields={ask.fields} values={values} setValues={setValues} disabled={!ask.elicitationId} onSubmit={(value) => answer.mutate(value)} />
      ) : link !== undefined ? (
        <div className="mt-(--s3) flex flex-wrap items-center gap-(--s2)">
          {/^https?:\/\//i.test(link) && (
            <a href={link} target="_blank" rel="noreferrer noopener" className={buttonVariants({ size: "sm", variant: "primary" })}>
              Open {new URL(link).host}
            </a>
          )}
          <Button type="button" size="sm" disabled={!ask.elicitationId || answer.isPending} onClick={() => answer.mutate("done")}>Done</Button>
          <Button type="button" size="sm" disabled={!ask.elicitationId || answer.isPending} onClick={() => answer.mutate("decline")}>Decline</Button>
        </div>
      ) : (
        <div
          className={`mt-(--s3) flex gap-(--s2) ${stacked ? "flex-col items-start" : "flex-wrap"}`}
          onKeyDown={ask.allowMultiple ? (event) => {
            if (event.nativeEvent.isComposing || event.keyCode === 229) return
            if (event.key === "Enter" && (event.metaKey || event.ctrlKey) && ask.elicitationId && !answer.isPending && selected.length > 0) {
              event.preventDefault()
              if (!event.repeat) answer.mutate(JSON.stringify(selected))
            }
          } : undefined}
        >
          {(ask.choices ?? []).map((choice, index) => {
            const value = ask.optionIds?.[index] ?? choice
            return (
              <Button
                key={value}
                type="button"
                size="default"
                variant={ask.allowMultiple && selected.includes(value) ? "primary" : "default"}
                className={stacked ? stackedOption : undefined}
                aria-pressed={ask.allowMultiple ? selected.includes(value) : undefined}
                disabled={!ask.elicitationId || answer.isPending}
                onClick={() => {
                  if (!ask.allowMultiple) answer.mutate(value)
                  else setSelected((current) => current.includes(value) ? current.filter((item) => item !== value) : [...current, value])
                }}
              >
                {choice}
              </Button>
            )
          })}
          {ask.allowMultiple && (
            <Button
              type="button"
              size="sm"
              variant="default"
              disabled={!ask.elicitationId || answer.isPending || selected.length === 0}
              aria-keyshortcuts="Meta+Enter Control+Enter"
              onClick={() => answer.mutate(JSON.stringify(selected))}
            >
              Submit
              <Kbd aria-hidden className="text-current opacity-70">{isMac ? "⌘↵" : "Ctrl+↵"}</Kbd>
            </Button>
          )}
        </div>
      )}
      {answer.error && <RequestFailure machine={machine} action="answer a question" error={answer.error} retry={retryAnswer} />}
      </div>
    </div>
  )
}

function ElicitationForm({ fields, values, setValues, disabled, onSubmit }: {
  fields: ElicitationField[]
  values: Record<string, string | string[]>
  setValues: (update: (values: Record<string, string | string[]>) => Record<string, string | string[]>) => void
  disabled: boolean
  onSubmit: (value: string) => void
}) {
  // One question with options and nothing else to fill answers on click.
  const quick = fields.length === 1 && !fields[0]!.multiple && (fields[0]!.options?.length ?? 0) > 0
  return (
    <form
      className="mt-(--s3) flex flex-col gap-(--s4)"
      onSubmit={(event) => {
        event.preventDefault()
        if (!quick && !disabled) onSubmit(JSON.stringify(values))
      }}
      onKeyDown={(event) => {
        if (event.nativeEvent.isComposing || event.keyCode === 229) return
        if (!quick && event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
          event.preventDefault()
          if (!disabled && !event.repeat) event.currentTarget.requestSubmit()
        }
      }}
    >
      {fields.map((field) => {
        const current = values[field.key]
        // Descriptions are text, not only a tooltip: a phone has no hover.
        const stacked = field.options?.some((option) => long(option.label) || option.description)
        return (
          <div key={field.key} className="flex flex-col gap-(--s2)">
            {(field.title || field.description) && (
              <p className="text-(length:--fs-sm) text-(--text)">
                {field.title && <span className="font-semibold">{field.title}</span>}
                {field.title && field.description && " · "}
                {field.description && <span className="text-(--text2)">{field.description}</span>}
              </p>
            )}
            {field.options?.length ? (
              <div className={`flex gap-(--s2) ${stacked ? "flex-col" : "flex-wrap"}`}>
                {field.options.map((option) => {
                  const picked = Array.isArray(current) ? current.includes(option.value) : current === option.value
                  return (
                    <Button
                      key={option.value}
                      type="button"
                      size="sm"
                      variant={picked ? "primary" : "default"}
                      aria-pressed={quick ? undefined : picked}
                      className={stacked ? stackedOption : undefined}
                      disabled={disabled}
                      onClick={() => {
                        if (quick) return onSubmit(JSON.stringify({ [field.key]: option.value }))
                        setValues((all) => {
                          const prior = all[field.key]
                          if (!field.multiple) return { ...all, [field.key]: prior === option.value ? "" : option.value }
                          const list = Array.isArray(prior) ? prior : []
                          return { ...all, [field.key]: list.includes(option.value) ? list.filter((item) => item !== option.value) : [...list, option.value] }
                        })
                      }}
                    >
                      {stacked ? (
                        <span className="min-w-0 [overflow-wrap:anywhere]">
                          {option.label}
                          {option.description && <span className={`block text-(length:--fs-sm) ${picked ? "opacity-80" : "text-(--text2)"}`}>{option.description}</span>}
                        </span>
                      ) : option.label}
                    </Button>
                  )
                })}
              </div>
            ) : (
              <Input
                aria-label={field.title || field.description || field.key}
                placeholder={field.title === "Other" ? "Your own answer (optional)" : undefined}
                value={typeof current === "string" ? current : ""}
                disabled={disabled}
                onChange={(event) => {
                  const text = event.currentTarget.value
                  setValues((all) => ({ ...all, [field.key]: text }))
                }}
              />
            )}
          </div>
        )
      })}
      {!quick && (
        <div>
          <Button type="submit" size="sm" variant="primary" disabled={disabled} aria-keyshortcuts="Meta+Enter Control+Enter">
            Submit
            <Kbd aria-hidden className="text-current opacity-70">{isMac ? "⌘↵" : "Ctrl+↵"}</Kbd>
          </Button>
        </div>
      )}
    </form>
  )
}

function answerSummary(ask: ElicitationPayload, value?: string): string {
  if (!value) return "—"
  if (ask.agentElicitationId) return value === "decline" ? "Declined" : "Done"
  if (!ask.fields?.length) return value
  try {
    const answers = JSON.parse(value) as Record<string, unknown>
    const parts = ask.fields.flatMap((field) => {
      const picked = ([] as unknown[]).concat(answers[field.key] ?? []).map(String).filter(Boolean)
      return picked.map((item) => field.options?.find((option) => option.value === item)?.label ?? item)
    })
    return parts.length ? parts.join(", ") : "skipped"
  } catch {
    return value
  }
}

function permissionVerb(tool?: string): string {
  switch (tool) {
    case "execute": case "terminal": case "Bash": return "run this command"
    case "edit": return "edit this file"
    case "read": return "read this file"
    case "fetch": return "fetch this page"
    default: return tool ? `use ${tool}` : "continue"
  }
}

type PermissionOption = NonNullable<PermissionPayload["options"]>[number]

function optionKind(option: PermissionOption): string | undefined {
  if (option.kind) return option.kind
  const label = option.label.toLowerCase()
  if (option.id === "allow-always" || label === "always allow") return "allow_always"
  if (option.id === "reject-always") return "reject_always"
  if (option.id === "allow-once" || label === "yes" || label === "allow once") return "allow_once"
  if (option.id.startsWith("reject") || label === "no" || label === "deny" || label === "reject") return "reject_once"
}

function optionLabel(option: PermissionOption): string {
  // Current adapters describe the actual effect in the option name. Older logs used Yes and No.
  if (option.kind) return option.label
  if (option.label === "Yes") return optionKind(option) === "allow_always" ? "Always allow" : "Allow once"
  return option.label === "No" ? "Reject" : option.label
}

// ACP leaves the scope, lifetime, and storage of remembered choices to the original agent.
function remembersPermission(kind?: string) {
  return kind === "allow_always" || kind === "reject_always"
}

function PermissionRecovery() {
  return (
    <details className="min-w-0 pl-[calc(var(--s3)+14px)] text-(length:--fs-xs) text-(--fg2)">
      <summary className="cursor-pointer text-(--accent)">Review remembered permission</summary>
      <div className="mt-(--s2) flex flex-col gap-(--s2)">
        <p>The choice is managed by the agent that asked. Its answer above describes the scope it offered.</p>
        <p>To remove a saved Claude Code rule, run <code>/permissions</code> in Claude Code from the same project on the machine that ran the chat. <a href="https://code.claude.com/docs/en/permissions#manage-permissions" target="_blank" rel="noreferrer" className="text-(--accent) underline">Claude Code permissions</a></p>
        <p>For a Codex command-prefix rule, review the rules in the Codex configuration used for the chat. <a href="https://developers.openai.com/codex/rules" target="_blank" rel="noreferrer" className="text-(--accent) underline">Codex command rules</a></p>
      </div>
    </details>
  )
}

export function PermissionCard({
  item,
  machine,
  sessionId,
  readOnly,
  agent,
  scope,
  who,
  count,
  onAnswer,
}: RequestCardProps & { agent?: string; scope?: string; who?: ReactNode; count?: string }) {
  const [more, setMore] = useState(false)
  const perm = item.data as PermissionPayload
  const scopeId = useId()
  const [retryAnswer, setRetryAnswer] = useState<() => void>()
  const answer = useIntent({
    request: (optionId: string, idempotencyKey) =>
      api(`/api/sessions/${encodeURIComponent(sessionId)}/conversation/permission`, {
        machine,
        method: "POST",
        idempotencyKey,
        body: { request_id: perm.requestId, option_id: optionId },
      }),
    apply: () => {
      onAnswer?.(true)
      return () => onAnswer?.(false)
    },
    failed: (_error, _value, retry) => setRetryAnswer(() => retry),
  })
  const options = perm.options ?? []
  const submitted = answer.isPending || answer.isSuccess ? answer.input : undefined
  if (perm.resolved || perm.inactive || submitted !== undefined) {
    const id = perm.resolved ? perm.result?.optionId : submitted
    const chosen = options.find((option) => option.id === id)
    const answerLabel = chosen ? optionLabel(chosen) : id
    const kind = chosen && optionKind(chosen)
    const verdict = kind?.startsWith("allow") ? "Allowed" : kind?.startsWith("reject") ? "Denied" : answerLabel ? `Answered ${answerLabel}` : "Answered"
    const status = perm.inactive && !perm.resolved ? "No longer active"
      : verdict
    const remembered = chosen && (perm.resolved || answer.isSuccess) && remembersPermission(optionKind(chosen))
    return (
      <div data-slot="permission-card" data-ui="request.permission">
        <p className={settled}>
          <span role="status" className="min-w-0 [overflow-wrap:anywhere]"><Pending pending={answer.isPending && !perm.resolved}>{status}{perm.summary ? `: ${perm.summary}` : ""}</Pending></span>
        </p>
        {remembered && <PermissionRecovery />}
      </div>
    )
  }
  const deny = options.find((option) => optionKind(option) === "reject_once")
  const allow = options.find((option) => optionKind(option) === "allow_once")
  const rest = options.filter((option) => option !== deny && option !== allow)
  const choice = (option: PermissionOption, primary: boolean, describedBy?: string) => (
    <Button key={option.id} type="button" variant={primary ? "primary" : "default"} disabled={!perm.requestId} aria-describedby={describedBy} onClick={() => answer.mutate(option.id)}
      className="cursor-pointer text-(length:--t-small) font-bold max-[760px]:h-11 max-[760px]:flex-1 pointer-coarse:h-11">
      {optionLabel(option)}
    </Button>
  )
  return (
    <div data-slot="permission-card" data-ui="request.permission" role="group" aria-label={`Permission request: ${perm.tool ?? "Permission"}`} tabIndex={-1} className="slab p-(--s6)">
      <div className="flex flex-wrap items-center gap-x-(--s6) gap-y-(--s4)">
        <div className="min-w-0 flex-1 basis-72">
          <div className="flex items-start gap-(--s4)">
            {who}
            <p className="text-(length:--t-head) leading-tight font-[650] tracking-[-.01em]">{perm.tool === "start_build" ? `${agent || "The agent"} wants to start a build` : `Allow ${agent || "the agent"} to ${permissionVerb(perm.tool)}?`}</p>
            {count && <span role="status" className="shrink-0 text-(length:--t-small) leading-5">{count}</span>}
          </div>
          {perm.summary && <pre data-slot="permission-command" className="mt-(--s2) max-h-32 overflow-auto font-(family-name:--mono) text-(length:--t-small) whitespace-pre-wrap break-words">{perm.summary}</pre>}
          {scope && <p data-slot="permission-scope" className="mt-(--s2) text-(length:--t-meta)">{scope}</p>}
        </div>
        {readOnly ? <p>Saved request · read-only</p> : (
          <div className="flex shrink-0 flex-wrap items-center justify-end gap-(--s4) max-[760px]:w-full">
            {(deny || allow) && rest.length > 0 && (
              <button type="button" aria-expanded={more} onClick={() => setMore(!more)} className="min-h-(--ctl) cursor-pointer text-(length:--t-small) font-bold hover:bg-(--press)">More options</button>
            )}
            {deny && choice(deny, false)}
            {allow && choice(allow, true)}
            {!deny && !allow && rest.map((option) => choice(option, false))}
          </div>
        )}
      </div>
      {!readOnly && more && (deny || allow) && (
        <div className="mt-(--s4) flex flex-wrap items-start justify-end gap-3">
          {rest.map((option, index) => {
            const id = remembersPermission(optionKind(option)) ? `${scopeId}-${index}` : undefined
            return (
              <div key={option.id} className="flex flex-col gap-1">
                {choice(option, false, id)}
                {id && <p id={id} className="text-(length:--t-meta)">The CLI remembers this choice</p>}
              </div>
            )
          })}
        </div>
      )}
      {answer.error && <RequestFailure machine={machine} action="answer a permission request" error={answer.error} retry={retryAnswer} />}
    </div>
  )
}
