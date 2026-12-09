import { useState } from "react"
import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query"
import { LoadError, RowSkeleton } from "@/components/kit/feedback"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton, Sheet, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { StatusDot } from "@/components/kit/status-dot"
import { agentsQuery, signOutConfirm } from "@/features/agents/queries"
import { SignIn } from "@/features/agents/sign-in"
import { identityQuery, useMachines, type Machine } from "@/features/machines/queries"
import { api, ApiError, errorText, LOCAL, routeMissing } from "@/lib/api"
import { harnessName } from "@/lib/format"
import { useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { useNow } from "@/lib/use-now"
import { word } from "@/features/sessions/galley"
import { Row, RowWord, Slot } from "@/features/system/row"
import { sharedSignInsQuery, signInStatus, vaultAgents } from "./vault-model"

// An expired sign-in is one plain line at the top of the page; the numbers below stay the loudest thing.
export function ExpiredSignIns() {
  const expired = (useQuery(sharedSignInsQuery).data ?? []).filter((row) => row.state === "expired")
  const [signingIn, setSigningIn] = useState<string>()
  if (!expired.length && !signingIn) return null
  return (
    <>
      {expired.length > 0 && (
        <ul aria-label="Needs you" className="mt-(--s4)">
          {expired.map((row) => (
            <li key={row.harness} className="flex flex-wrap items-center gap-(--s5) text-(length:--t-body)">
              <span>{`${harnessName(row.harness)} is signed out`}</span>
              <button type="button" aria-label={`Sign in to ${harnessName(row.harness)}`} onClick={() => setSigningIn(row.harness)} className={word}>Sign in</button>
            </li>
          ))}
        </ul>
      )}
      <Sheet open={signingIn !== undefined} onOpenChange={(open) => !open && setSigningIn(undefined)}>
        {signingIn && <SignInSheet key={signingIn} harness={signingIn} />}
      </Sheet>
    </>
  )
}

// Working sign-ins, by name. Expired ones are at the top of the page; the rest wait under Add.
export function VaultAgents({ onSignIn }: { onSignIn: (harness: string) => void }) {
  const shared = useQuery(sharedSignInsQuery)
  const machines = useMachines()
  const localNode = useQuery(identityQuery).data?.node.id
  const now = useNow(true, 60_000)
  if (routeMissing(shared.error)) return <Row label="Agent sign-ins need an update of this machine." />
  if (shared.error instanceof ApiError && shared.error.status === 403) return <Row label="Only the gateway owner can see agent sign-ins." />
  if (shared.error) return <LoadError what="agent sign-ins" error={shared.error} retry={() => void shared.refetch()} />
  if (!shared.data) return <RowSkeleton />
  return shared.data.filter((row) => row.state === "shared" && vaultAgents.includes(row.harness)).map((row) => (
    <Row key={row.harness} label={harnessName(row.harness)} note={signInStatus(row, now)}>
      <Slot><RowWord onClick={() => onSignIn(row.harness)}>Sign in again</RowWord></Slot>
      <HealthyMenu harness={row.harness} machines={machines} publisher={row.publisher ? (row.publisher === localNode ? LOCAL : row.publisher) : undefined} onSignIn={() => onSignIn(row.harness)} />
    </Row>
  ))
}

function HealthyMenu({ harness, machines, publisher, onSignIn }: { harness: string; machines: Machine[]; publisher?: string; onSignIn: () => void }) {
  const queryClient = useQueryClient()
  const [menu, setMenu] = useState(false)
  const [confirming, setConfirming] = useState(false)
  const name = harnessName(harness)
  // Sign out where the sign-in came from; this machine when that one is offline.
  const target = machines.find((item) => item.id === publisher && item.online) ?? machines.find((item) => item.id === LOCAL)
  const accounts = useQuery({ ...agentsQuery(target?.id ?? LOCAL), enabled: menu && Boolean(target) })
  const canSignOut = accounts.data?.find((item) => item.harness === harness)?.signOut
  const signOut = useIntent({
    scope: { id: `vault-agent-sign-out:${harness}` },
    request: (machine: Machine) => api(`/api/agents/${encodeURIComponent(harness)}/logout`, { machine: machine.id, method: "POST" }),
    apply: () => {
      const key = sharedSignInsQuery.queryKey
      const previous = queryClient.getQueryData(key)
      void queryClient.cancelQueries({ queryKey: key })
      queryClient.setQueryData(key, (old) => old?.map((row) => row.harness === harness ? { ...row, state: "stopped" } : row))
      return () => queryClient.setQueryData(key, (old) => old?.map((row) => row.harness === harness ? previous?.find((item) => item.harness === harness) ?? row : row))
    },
    accepted: () => queryClient.invalidateQueries({ queryKey: ["agents"] }),
    failed: (error, machine, retry) => hud.error(`Couldn't sign ${name} out on ${machine.name}: ${routeMissing(error) ? "needs an update" : errorText(error)}`, retry, error),
  })
  return (
    <>
      <Menu open={menu} onOpenChange={setMenu}>
        <MenuTrigger render={<RowMoreButton aria-label={`${name} actions`} className="opacity-100" />} />
        <MenuContent align="end">
          <MenuItem onClick={onSignIn}>Sign in again…</MenuItem>
          {canSignOut && <MenuItem danger onClick={() => setConfirming(true)}>Sign out…</MenuItem>}
        </MenuContent>
      </Menu>
      <ConfirmAlert open={confirming} onOpenChange={setConfirming}>
        {confirming && target && <ConfirmAlertContent
          {...signOutConfirm(name, target.name)}
          destructiveLabel="Sign out"
          onConfirm={() => { setConfirming(false); signOut.mutate(target) }}
        />}
      </ConfirmAlert>
    </>
  )
}

// The sign-in is shared with every machine, so where its login command runs is not a choice: this
// machine first, else the first online one with the CLI.
export function SignInSheet({ harness }: { harness: string }) {
  const name = harnessName(harness)
  const machines = useMachines().filter((item) => item.online)
  const answers = useQueries({ queries: machines.map((machine) => agentsQuery(machine.id)) })
  const [pinned, setPinned] = useState<string>()
  const accountOn = (index: number) => answers[index]?.data?.find((item) => item.harness === harness)
  // Wait for every machine ahead in line before picking one.
  const first = answers.findIndex((answer, index) => answer.isPending || accountOn(index)?.installed)
  const auto = first >= 0 && !answers[first]!.isPending ? machines[first] : undefined
  const index = machines.findIndex((item) => item.id === pinned)
  // Pin the pick, so a machine coming online later does not restart a sign-in in progress; move on
  // only when the pinned machine goes offline.
  if (index < 0 && auto) setPinned(auto.id)
  const machine = machines[index]
  const account = machine ? accountOn(index) : undefined
  const failure = machine ? answers[index]?.error : answers.find((answer) => answer.error)?.error
  return (
    <SheetContent>
      <SheetTitle>Sign in to {name}</SheetTitle>
      <SheetDescription>{`${name} sign-ins are shared with every enrolled machine. Sign-in links expire if not completed in time.`}</SheetDescription>
      {machine && answers[index]!.isPending ? <RowSkeleton />
        : machine && account?.methods.length ? <SignIn key={machine.id} machine={machine.id} machineName={machine.name} harness={harness} methods={account.methods} />
        : machine ? <p className="text-(length:--fs-sm) text-(--fg2)">{`Run ${name} in a terminal on ${machine.name} to sign in.`}</p>
          : first >= 0 ? <RowSkeleton />
            : routeMissing(failure) ? <StatusDot state="needsUpdate" />
              : failure ? <LoadError what={`${name} sign-in methods`} error={failure} retry={() => answers.forEach((answer) => { if (answer.error) void answer.refetch() })} />
                : <p className="text-(length:--fs-sm) text-(--fg2)">{`No online machine has ${name} installed.`}</p>}
    </SheetContent>
  )
}
