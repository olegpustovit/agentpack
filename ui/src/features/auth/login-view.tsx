import { useEffect, useState, type FormEvent } from "react"
import { useQuery, useQueryClient, type UseQueryResult } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { Pending, RowSkeleton, Working } from "@/components/kit/feedback"
import { Field, FieldError, FieldGrid, FieldLabel } from "@/components/kit/forms"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { statusQuery } from "@/features/status/queries"
import { ApiError, api, traceOf } from "@/lib/api"
import { useIntent } from "@/lib/intent"
import type { Status } from "@/lib/api-types"
import { AuthCard } from "./auth-card"
import { loginErrors, type LoginErrors, type LoginFields } from "./model"
import { consentPath, returnToLabel, safeReturnTo } from "./return-to"

const joinCheckTimeout = 60_000

function JoinProgress({ status }: { status: UseQueryResult<Status> }) {
  const [since, setSince] = useState(Date.now)
  const [timedOut, setTimedOut] = useState(false)
  useEffect(() => {
    const timer = window.setTimeout(() => setTimedOut(true), joinCheckTimeout)
    return () => window.clearTimeout(timer)
  }, [since])

  const phase = status.data?.join_phase
  const node = status.data?.node_name
  const working = phase !== "waiting_for_approval"
  const trace = traceOf(status.error)

  return (
    <>
      <div className="flex flex-col gap-(--s2)">
        <h1 className="text-(length:--fs-lg) font-semibold">{timedOut ? "Join check timed out" : working ? "Join your mesh" : "Waiting for approval"}</h1>
        {node && <p className="text-(--fg2)"><bdi>{node}</bdi> · this machine</p>}
      </div>
      {timedOut ? <FieldError>Couldn’t finish joining within a minute.</FieldError>
        : status.isError ? <FieldError>Couldn’t check the gateway’s join status. {trace && <code>{trace}</code>}</FieldError>
          : working ? <Working label="Waiting for accounts" since={since} />
            : <p>Approve this machine under System → Machines on the existing gateway.</p>}
      {(timedOut || status.isError) && (
        <Button type="button" onClick={() => {
          setTimedOut(false)
          setSince(Date.now())
          void status.refetch()
        }}>
          Retry
        </Button>
      )}
    </>
  )
}

export function LoginView({ returnTo }: { returnTo?: string }) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const status = useQuery({ ...statusQuery, refetchInterval: (query) => query.state.data?.joining ? 1000 : false })
  const [fields, setFields] = useState<LoginFields>({ email: "", password: "", confirm: "", currentPassword: "" })
  const [errors, setErrors] = useState<LoginErrors>({})
  const claim = status.data?.claimed === false
  const legacy = claim && status.data?.legacy === true
  const next = safeReturnTo(returnTo)
  const [retryLogin, setRetryLogin] = useState<() => void>()
  const login = useIntent({
    request: (submitted: LoginFields) => api(claim ? "/api/claim" : "/api/login", {
      body: { email: submitted.email.trim(), ...(legacy ? { current_password: submitted.currentPassword } : { password: submitted.password }) },
      signal: AbortSignal.timeout(15_000),
    }),
    failed: (_, _input, retry) => setRetryLogin(() => retry),
    accepted: async () => {
      await queryClient.invalidateQueries({ queryKey: statusQuery.queryKey })
      if (next?.startsWith(consentPath)) window.location.replace(next)
      else if (next) await navigate({ href: next, replace: true })
      else await navigate({ to: "/sessions", replace: true })
    },
  })

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!status.data || status.data.joining || login.isPending) return
    const next = loginErrors(status.data, fields)
    setErrors(next)
    if (!Object.keys(next).length) login.mutate(fields)
  }

  function change(key: keyof LoginFields, value: string) {
    setFields({ ...fields, [key]: value })
    setErrors({ ...errors, [key]: undefined })
    if (!login.isPending) login.reset()
  }

  const failure = login.error instanceof ApiError ? login.error.message : login.error && "Couldn't reach the gateway. Check the connection and try again."
  const serverField = claim && failure?.includes("email") ? "email" : legacy ? "currentPassword" : "password"
  const trace = traceOf(login.error)
  const visible = { ...errors, ...(failure ? { [serverField]: failure } : {}) }
  const labels = { email: legacy ? "Email for the owner account" : "Email", password: "Password", confirm: "Confirm password", currentPassword: "Current gateway password" }
  const keys: (keyof LoginFields)[] = legacy ? ["email", "currentPassword"] : claim ? ["email", "password", "confirm"] : ["email", "password"]
  const node = status.data?.node_name
  const ready = status.data?.join_phase === "ready"

  if (status.data?.joining) {
    return <AuthCard><JoinProgress key={status.data.join_phase} status={status} /></AuthCard>
  }

  return (
    <AuthCard>
      <form noValidate aria-busy={login.isPending} onSubmit={submit} className="flex flex-col gap-(--s5)">
        <div className="flex flex-col gap-(--s2)">
          <h1 className="text-(length:--fs-lg) font-semibold">{claim ? <>Claim {node ? <bdi>{node}</bdi> : "your gateway"}</> : ready ? "Ready to sign in" : "Sign in to Agentpack"}</h1>
          {claim && node && <p className="text-(length:--fs-sm) text-(--fg2)">This machine</p>}
          <p className="text-(--fg2)">{claim ? "Create the first owner account for this gateway." : ready ? "Use your existing Agentpack account on this mesh." : "Use your email and password to open your sessions."}</p>
          {claim && (
            <p id="claim-password-requirement" className="text-(length:--fs-sm) text-(--fg2)">
              {legacy ? "Use the current gateway password (12 to 72 bytes). It will become the password for your owner account." : "Use a password that is 12 to 72 bytes long."}
            </p>
          )}
        </div>
        {next && (
          <dl className="grid gap-(--s1) rounded-(--r-row) bg-(--track) px-(--s4) py-(--s3)">
            <dt className="text-(length:--fs-sm) text-(--fg2)">{claim ? "After claiming" : "After sign-in"}</dt>
            <dd className="font-semibold"><bdi>{returnToLabel(next)}</bdi></dd>
          </dl>
        )}
        {!status.data ? status.isError ? <><FieldError>Couldn’t check gateway status. {traceOf(status.error) && <code>{traceOf(status.error)}</code>}</FieldError><Button type="button" onClick={() => void status.refetch()}>Retry</Button></> : <div role="status" aria-label="Loading"><RowSkeleton lines={2} /><RowSkeleton lines={2} /></div> : <>
          <FieldGrid>
            {keys.map((key) => {
              const help = claim && key === (legacy ? "currentPassword" : "password") ? "claim-password-requirement" : undefined
              const error = visible[key] ? `login-${key}-error` : undefined
              return (
                <Field key={key} className="flex-col items-stretch gap-(--s2)" data-invalid={visible[key] ? "true" : undefined}>
                  <FieldLabel className="w-auto text-left" htmlFor={`login-${key}`}>{labels[key]}</FieldLabel>
                  <Input id={`login-${key}`} type={key === "email" ? "email" : "password"} value={fields[key]} onChange={(event) => change(key, event.target.value)} autoComplete={key === "email" ? "username" : key === "currentPassword" || !claim ? "current-password" : "new-password"} aria-invalid={!!visible[key]} aria-describedby={[help, error].filter(Boolean).join(" ") || undefined} />
                  {error && <FieldError id={error}>{visible[key]} {failure && key === serverField && trace && <code>{trace}</code>}</FieldError>}
                  {failure && key === serverField && <Button type="button" size="sm" variant="ghost" onClick={retryLogin}>Retry</Button>}
                </Field>
              )
            })}
          </FieldGrid>
          <Pending pending={login.isPending} className="grid">
            <Button type="submit" variant="primary">{claim ? "Claim gateway" : "Sign in"}</Button>
          </Pending>
        </>}
      </form>
    </AuthCard>
  )
}
