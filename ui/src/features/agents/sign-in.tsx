import { type ReactNode, useRef, useState } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Check, Copy, ExternalLink, Lock } from "lucide-react"
import { Button, buttonVariants } from "@/components/ui/button"
import { Pending, RowSkeleton } from "@/components/kit/feedback"
import { FieldError } from "@/components/kit/forms"
import { api, ApiError, routeMissing, traceOf } from "@/lib/api"
import { harnessName } from "@/lib/format"
import { useIntent } from "@/lib/intent"
import { hud, useCopied } from "@/lib/hud"
import { useMachines } from "@/features/machines/queries"
import { agentPath, agentsQuery, readStep, type AgentMethod, type LoginStep } from "./queries"

const pasteHint = {
  code: "Paste the code the page shows after you approve.",
  url: "Paste the address the page lands on after you approve. An error page there is fine.",
}

function failure(error: unknown, action: string): string {
  if (routeMissing(error)) return `Update Agentpack on this machine to ${action}.`
  return error instanceof Error ? error.message : String(error)
}

// Signs an agent in on a machine through the agent's own login: the machine prints a link (and a
// code), the person opens it here, and pastes back what the page gives them when asked.
export function SignIn({
  machine,
  machineName,
  harness,
  methods,
  onSignedIn,
  onCancel,
  path,
  title,
  pending = false,
  params,
  children,
}: {
  machine: string
  machineName: string
  harness: string
  methods: AgentMethod[]
  onSignedIn?: (step: LoginStep) => void
  onCancel?: () => void
  /** Another login with the same steps, such as a git identity's GitHub sign-in. */
  path?: `/api/${string}`
  title?: string
  pending?: boolean
  /** Extra fields for the start request, such as the GitHub scopes to ask for. */
  params?: Record<string, unknown>
  /** Shown above the sign-in button until the sign-in starts. */
  children?: ReactNode
}) {
  const queryClient = useQueryClient()
  const [step, setStep] = useState<LoginStep>()
  const [pasted, setPasted] = useState("")
  const starting = useRef<symbol | undefined>(undefined)
  const completed = useRef<string | undefined>(undefined)
  const name = title ?? harnessName(harness)
  const base = path ?? agentPath(harness)
  const complete = (next: LoginStep) => {
    if (next.state !== "done" || completed.current === next.id) return
    completed.current = next.id
    if (!path) void queryClient.invalidateQueries({ queryKey: agentsQuery(machine).queryKey })
    onSignedIn?.(next)
  }
  function stop(id: string) {
    const request = () => void api(`${base}/${encodeURIComponent(id)}`, { machine, method: "DELETE" })
      .catch((error: unknown) => hud.error(`Couldn’t cancel the sign-in on ${machineName}.`, request, error))
    request()
  }
  const start = useIntent({
    scope: { id: `agent-sign-in:${machine}:${base}` },
    request: async ({ method, attempt }: { method: string; attempt: symbol }) => {
      if (starting.current !== attempt) return
      const next = readStep(await api<unknown>(base, { machine, body: { ...params, method }, signal: AbortSignal.timeout(15_000) }))
      if (starting.current === attempt) {
        setStep(next)
        complete(next)
      } else if (next.state === "waiting") {
        stop(next.id)
      }
    },
    failed: () => { /* Keep the chosen method for Retry. */ },
  })
  // The sign-in runs on the machine, possibly a peer whose events don't reach this browser, so
  // its state is polled while the person is signing in.
  const status = useQuery({
    queryKey: ["agent-login", machine, base, step?.id],
    queryFn: async ({ signal }) => {
      const next = readStep(await api<unknown>(`${base}/${encodeURIComponent(step!.id)}`, { machine, signal: AbortSignal.any([signal, AbortSignal.timeout(10_000)]) }))
      complete(next)
      return next
    },
    enabled: step?.state === "waiting",
    refetchInterval: (query) => (!query.state.error && (query.state.data?.state === "waiting" || !query.state.data) ? 2000 : false),
    retry: false,
  })
  const submit = useIntent({
    request: async ({ id, input }: { id: string; input: string }) => readStep(await api<unknown>(`${base}/${encodeURIComponent(id)}`, { machine, body: { input }, signal: AbortSignal.timeout(15_000) })),
    accepted: (next, { id, input: sent }) => {
      if (step?.id !== id) return
      if (next.state !== "failed") setPasted((current) => current.trim() === sent ? "" : current)
      if (next.state !== "waiting") {
        queryClient.setQueryData(["agent-login", machine, base, step?.id], next)
        complete(next)
      }
    },
    failed: () => { /* Keep the pasted input for Retry. */ },
  })
  // A gateway restart or a newer attempt can make this login unknown to the machine.
  const needsUpdate = path && status.error instanceof ApiError && status.error.status === 404
  const missing = needsUpdate || (status.error instanceof ApiError && status.error.status === 410) || routeMissing(status.error)
  const current: LoginStep | undefined = missing && step
    ? { ...step, state: "failed", error: needsUpdate ? "Needs update" : `This attempt is no longer available on ${machineName}.` }
    : status.data ?? step
  function begin(method: string) {
    if (start.isPending && start.input?.method === method) return
    const attempt = Symbol()
    starting.current = attempt
    start.mutate({ method, attempt })
  }
  const cancel = () => {
    starting.current = undefined
    if (step?.state === "waiting" && current?.state === "waiting") {
      stop(step.id)
    }
    setStep(undefined)
    start.reset()
    submit.reset()
  }

  if (current?.state === "done") {
    return (
      <p role="status" className="flex items-center gap-(--s2) text-(length:--fs-sm) text-(--fg2)">
        <Check aria-hidden className="size-4 text-(--ok-word)" />
        <Pending pending={pending}>Signed in to {name} on {machineName}</Pending>
      </p>
    )
  }
  if (!current) {
    return (
      <div className="flex flex-col gap-(--s3)">
        {children}
        <div className="flex flex-wrap justify-end gap-(--s2)" aria-busy={start.isPending}>
          {onCancel && <Button type="button" size="sm" onClick={() => { cancel(); onCancel() }}>Cancel</Button>}
          {methods.map((method, index) => (
            <Pending key={method.id} pending={start.isPending && start.input?.method === method.id}>
              <Button type="button" size="sm" variant={index === 0 ? "primary" : "default"} onClick={() => begin(method.id)}>
                {methods.length === 1 ? `Sign in with ${method.label}` : method.label}
              </Button>
            </Pending>
          ))}
        </div>
        {start.error && <div className="flex items-center justify-between gap-(--s2)">
          <FieldError>{failure(start.error, `sign ${name} in`)} {traceOf(start.error) && <code>{traceOf(start.error)}</code>}</FieldError>
          {!routeMissing(start.error) && <Button type="button" size="sm" onClick={() => start.input && begin(start.input.method)}>Retry</Button>}
        </div>}
      </div>
    )
  }
  if (current.state === "failed") {
    return (
      <div className="flex flex-col gap-(--s3)">
        <FieldError>{needsUpdate ? "Needs update" : current.error ? `Sign-in failed. ${current.error}` : "Sign-in failed."} {traceOf(status.error) && <code>{traceOf(status.error)}</code>}</FieldError>
        <div className="flex justify-end">
          {!needsUpdate && <Button type="button" size="sm" onClick={cancel}>Retry</Button>}
        </div>
      </div>
    )
  }
  const host = current.url ? new URL(current.url).host : ""
  return (
    <div className="flex flex-col gap-(--s4)">
      <ol className="grid gap-(--s4) text-(length:--fs)">
        <li className="grid grid-cols-[20px_1fr] items-start gap-(--s3)">
          <span aria-hidden className="grid size-5 place-items-center bg-(--track) text-(length:--fs-xs) text-(--fg2) tabular-nums">1</span>
          <div className="flex min-w-0 flex-col items-start gap-(--s2)">
            <span>Open the sign-in page{host && <span className="text-(--fg3)"> · {host}</span>}</span>
            {current.url && (
              <a href={current.url} target="_blank" rel="noreferrer noopener" className={buttonVariants({ size: "sm" })}>
                <ExternalLink aria-hidden />
                Open sign-in page
              </a>
            )}
          </div>
        </li>
        {current.code && (
          <li className="grid grid-cols-[20px_1fr] items-start gap-(--s3)">
            <span aria-hidden className="grid size-5 place-items-center bg-(--track) text-(length:--fs-xs) text-(--fg2) tabular-nums">2</span>
            <div className="flex min-w-0 flex-col items-start gap-(--s2)">
              <span>Enter this code there</span>
              <span className="flex flex-wrap items-center gap-(--s3)">
                <span data-slot="login-code" className="text-[22px] font-semibold tracking-[.12em] tabular-nums select-all">{current.code}</span>
                <CopyCodeButton code={current.code} />
              </span>
            </div>
          </li>
        )}
        {current.input && (
          <li className="grid grid-cols-[20px_1fr] items-start gap-(--s3)">
            <span aria-hidden className="grid size-5 place-items-center bg-(--track) text-(length:--fs-xs) text-(--fg2) tabular-nums">2</span>
            <form
              className="flex min-w-0 flex-col gap-(--s2)"
              aria-busy={submit.isPending}
              onSubmit={(event) => {
                event.preventDefault()
                if (pasted.trim() && !submit.isPending) submit.mutate({ id: current.id, input: pasted.trim() })
              }}
            >
              <label htmlFor={`signin-${harness}`}>{pasteHint[current.input]}</label>
              <div className="flex gap-(--s2)">
                <input
                  id={`signin-${harness}`}
                  value={pasted}
                  onChange={(event) => setPasted(event.target.value)}
                  autoComplete="off"
                  spellCheck={false}
                  placeholder={current.input === "url" ? "https://…" : "Code"}
                  className="h-(--ctl-h) min-w-0 flex-1 bg-(--track) px-(--s4) text-(length:--fs) text-(--fg) outline-none placeholder:text-(--fg3) focus:ring-2 focus:ring-(--accent-soft)"
                />
                <Pending pending={submit.isPending}><Button type="submit" size="sm" variant="primary" disabled={!pasted.trim()}>Continue</Button></Pending>
              </div>
              {submit.error && <div className="flex items-center justify-between gap-(--s2)">
                <FieldError>{failure(submit.error, `sign ${name} in`)} {traceOf(submit.error) && <code>{traceOf(submit.error)}</code>}</FieldError>
                <Button type="button" size="sm" onClick={() => submit.input && submit.mutate(submit.input)}>Retry</Button>
              </div>}
            </form>
          </li>
        )}
      </ol>
      {status.error && !missing && (
        <FieldError>{`Couldn't check the sign-in on ${machineName}.`} {traceOf(status.error) && <code>{traceOf(status.error)}</code>}</FieldError>
      )}
      <div className="flex flex-wrap items-center gap-(--s3) text-(length:--fs-sm) text-(--fg2)">
        <span className="flex-1">
          {current.expiresAt && `Expires at ${new Date(current.expiresAt).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}`}
        </span>
        {status.error && !missing && <Button type="button" size="sm" onClick={() => void status.refetch()}>Retry</Button>}
        <Button type="button" size="sm" onClick={() => { cancel(); onCancel?.() }}>Cancel</Button>
      </div>
    </div>
  )
}

// A chat whose agent isn't signed in: the start failure becomes this card, and signing in starts the chat.
function CopyCodeButton({ code }: { code: string }) {
  const [copied, copy] = useCopied()
  return (
    <Button type="button" size="sm" variant="ghost" onClick={() => copy(code)}>
      {copied ? <Check aria-hidden /> : <Copy aria-hidden />}
      {copied ? "Copied" : "Copy code"}
    </Button>
  )
}

export function SignInCard({ machine, harness, methods, reason, onSignedIn }: { machine: string; harness: string; methods?: AgentMethod[]; reason?: string; onSignedIn: () => void }) {
  const machineName = useMachines().find((item) => item.id === machine)?.name ?? machine
  // Older gateways didn't put the methods in the notice; ask the machine then.
  const agents = useQuery({ ...agentsQuery(machine), enabled: !methods?.length })
  const known = methods?.length ? methods : agents.data?.find((item) => item.harness === harness)?.methods
  const name = harnessName(harness)
  return (
    <div
      data-slot="signin-card"
      role="group"
      aria-label={`Sign in to ${name}`}
      className=" border-[0.5px] border-(--warn) bg-(--window) px-(--s5) pt-(--s5) pb-(--s4) shadow-(--shadow-card)"
    >
      <div className="flex items-start gap-(--s4)">
        <span aria-hidden className="grid size-7 shrink-0 place-items-center bg-[color-mix(in_oklch,var(--warn)_20%,transparent)] text-(--warn-word)">
          <Lock className="size-4" />
        </span>
        <div className="min-w-0 flex-1">
          <p className="pt-(--s1) text-(length:--fs) font-semibold text-(--fg)">{reason || `${name} isn't signed in on ${machineName}.`}</p>
          <p className="mt-(--s2) text-(length:--fs-sm) text-(--fg2)">Sign in to continue this chat.</p>
          <div className="mt-(--s4)">
            {known?.length ? (
              <SignIn machine={machine} machineName={machineName} harness={harness} methods={known} onSignedIn={onSignedIn} />
            ) : agents.isPending ? (
              <RowSkeleton />
            ) : agents.error && !routeMissing(agents.error) ? (
              <div className="flex items-center gap-(--s3)">
                <FieldError>Couldn’t find sign-in methods. {traceOf(agents.error) && <code>{traceOf(agents.error)}</code>}</FieldError>
                <Button size="sm" onClick={() => void agents.refetch()}>Retry</Button>
              </div>
            ) : (
              <p className="text-(length:--fs-sm) text-(--fg2)">{routeMissing(agents.error) ? `Update Agentpack on ${machineName} to sign in from here.` : `Run ${name} in a terminal on ${machineName} to sign in.`}</p>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}
