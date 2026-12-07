import { useState } from "react"
import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query"
import { Spinner } from "@/components/kit/feedback"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton, Sheet, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { agentsQuery, signOutConfirm } from "@/features/agents/queries"
import { SignIn } from "@/features/agents/sign-in"
import { identityQuery, useMachines, type Machine } from "@/features/machines/queries"
import { api, ApiError, errorText, LOCAL, routeMissing } from "@/lib/api"
import { harnessName } from "@/lib/format"
import { hud } from "@/lib/hud"
import { useNow } from "@/lib/use-now"
import { Row } from "@/features/system/row"
import { LoadError } from "./panes"
import { sharedSignInsQuery, signInStatus, vaultAgents } from "./vault-model"

// An expired sign-in blocks work, so it sits at the top of the page, on the one lime fill.
export function ExpiredSignIns() {
  const expired = (useQuery(sharedSignInsQuery).data ?? []).filter((row) => row.state === "expired")
  const [signingIn, setSigningIn] = useState<string>()
  const now = useNow(true, 60_000)
  if (!expired.length && !signingIn) return null
  return (
    <>
      {expired.length > 0 && (
        <ul aria-label="Needs you" className="mb-16 bg-(--signal) max-[760px]:mb-10 text-(--on-signal)">
          {expired.map((row) => (
            <li key={row.harness} className="flex flex-wrap items-center gap-(--s4) p-(--s5)">
              <span className="min-w-0 flex-1">
                <span className="block text-(length:--t-head) leading-tight font-semibold tracking-[-0.02em]">{`${harnessName(row.harness)} is signed out`}</span>
                <span className="block text-(length:--t-meta)">{signInStatus(row, now)}</span>
              </span>
              <button type="button" aria-label={`Sign in to ${harnessName(row.harness)}`} onClick={() => setSigningIn(row.harness)}
                className="min-h-(--row-h-2) bg-(--on-signal) px-(--s5) text-(length:--t-body) font-semibold text-(--signal) outline-offset-2 focus-visible:outline-2 focus-visible:outline-(--on-signal)">
                Sign in
              </button>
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
  return (shared.data ?? []).filter((row) => row.state === "shared" && vaultAgents.includes(row.harness)).map((row) => (
    <Row key={row.harness} label={harnessName(row.harness)} note={signInStatus(row, now)}>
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
  const signOut = useMutation({
    mutationFn: (machine: Machine) => api(`/api/agents/${encodeURIComponent(harness)}/logout`, { machine: machine.id, method: "POST" }),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: ["agents"] }),
    onError: (error, machine) => hud.error(`Couldn't sign ${name} out on ${machine.name}: ${routeMissing(error) ? "needs an update" : errorText(error)}`, routeMissing(error) ? undefined : () => signOut.mutate(machine)),
  })
  return (
    <>
      <Menu open={menu} onOpenChange={setMenu}>
        <MenuTrigger render={<RowMoreButton aria-label={`${name} actions`} className="opacity-100" />} />
        <MenuContent align="end">
          <MenuItem onClick={onSignIn}>Sign in again…</MenuItem>
          {(accounts.isPending || canSignOut) && <MenuItem danger disabled={!canSignOut} onClick={() => setConfirming(true)}>Sign out…</MenuItem>}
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
  return (
    <SheetContent>
      <SheetTitle>Sign in to {name}</SheetTitle>
      <SheetDescription>{`${name} sign-ins are shared with every enrolled machine. Sign-in links expire if not completed in time.`}</SheetDescription>
      {machine && answers[index]!.isPending ? <Spinner />
        : machine && account?.methods.length ? <SignIn key={machine.id} machine={machine.id} machineName={machine.name} harness={harness} methods={account.methods} />
        : machine ? <p className="text-(length:--fs-sm) text-(--fg2)">{`Run ${name} in a terminal on ${machine.name} to sign in.`}</p>
          : first < 0 ? <p className="text-(length:--fs-sm) text-(--fg2)">{`No online machine has ${name} installed.`}</p>
            : <Spinner />}
    </SheetContent>
  )
}
