import { useState, type ReactNode } from "react"
import { Plus } from "lucide-react"
import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query"
import { AgentTile } from "@/components/kit/agent-tile"
import { Section } from "@/components/kit/data"
import { RowSkeleton, Spinner } from "@/components/kit/feedback"
import { FormGroup, FormRow } from "@/components/kit/forms"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton, Sheet, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { StatusDot } from "@/components/kit/status-dot"
import { Button } from "@/components/ui/button"
import { agentsQuery, signOutConfirm } from "@/features/agents/queries"
import { SignIn } from "@/features/agents/sign-in"
import { identityQuery, useMachines, type Machine } from "@/features/machines/queries"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { api, ApiError, errorText, LOCAL, routeMissing } from "@/lib/api"
import { harnessName } from "@/lib/format"
import { hud } from "@/lib/hud"
import { useNow } from "@/lib/use-now"
import { LoadError } from "./panes"
import { sharedSignInsQuery, signInStatus, vaultAgents, type SharedSignIn } from "./vault-model"

export function VaultAgents() {
  const shared = useQuery(sharedSignInsQuery)
  const machines = useMachines()
  const localNode = useQuery(identityQuery).data?.node.id
  const now = useNow(true, 60_000)
  const [signingIn, setSigningIn] = useState<string>()
  const machineID = (node: string) => (node === localNode ? LOCAL : node)
  const group = (children: ReactNode, action?: ReactNode) => <Section title="Agent sign-ins" action={action}><FormGroup>{children}</FormGroup></Section>

  if (routeMissing(shared.error)) return group(<FormRow label={<StatusDot state="needsUpdate" />} description="Update Agentpack on this machine to see agent sign-ins." />)
  if (shared.error instanceof ApiError && shared.error.status === 403) return group(<FormRow label="Only the gateway owner can see agent sign-ins." />)
  if (shared.error) return <LoadError what="agent sign-ins" error={shared.error} retry={() => void shared.refetch()} />
  if (!shared.data) return <RowSkeleton lines={2} />
  // Only working or expired sign-ins get a row; the rest wait in the Sign in menu.
  const rows = shared.data.filter((item) => item.state === "shared" || item.state === "expired")
  const listed = vaultAgents.filter((harness) => rows.some((item) => item.harness === harness))
  const others = vaultAgents.filter((harness) => !listed.includes(harness))
  const more = others.length > 0 && (
    <Menu>
      <MenuTrigger render={<Button size="sm" aria-label="Sign in to another agent…"><Plus aria-hidden className="size-3.5" />Sign in…</Button>} />
      <MenuContent align="end">
        {others.map((harness) => <MenuItem key={harness} onClick={() => setSigningIn(harness)}>{harnessName(harness)}</MenuItem>)}
      </MenuContent>
    </Menu>
  )
  return (
    <>
      {listed.length ? group(listed.map((harness) => {
        const row = rows.find((item) => item.harness === harness)
        return <AgentRow key={harness} harness={harness} row={row} status={signInStatus(row, now)} machines={machines}
          publisher={row?.publisher ? machineID(row.publisher) : undefined} onSignIn={() => setSigningIn(harness)} />
      }), more) : group(<FormRow label={<span className="text-(--fg2)">No agents signed in</span>}>{more}</FormRow>)}
      <Sheet open={signingIn !== undefined} onOpenChange={(open) => !open && setSigningIn(undefined)}>
        {signingIn && <SignInSheet key={signingIn} harness={signingIn} />}
      </Sheet>
    </>
  )
}

function AgentRow({ harness, row, status, machines, publisher, onSignIn }: { harness: string; row?: SharedSignIn; status: string; machines: Machine[]; publisher?: string; onSignIn: () => void }) {
  const phone = useIsPhone()
  const name = harnessName(harness)
  const expired = row?.state === "expired"
  const indent = "ps-[calc(18px+var(--s4))]"
  const signIn = row?.state !== "shared"
    ? <Button size="sm" aria-label={`Sign in to ${name}…`} onClick={onSignIn}>Sign in…</Button>
    : undefined
  return (
    <FormRow
      label={<span className="flex items-center gap-(--s4)">
        <AgentTile harness={harness} state={expired ? "needsYou" : "idle"} label={expired ? `${name}, sign-in expired` : name} className="[--dot-ring:var(--window)]" />
        {name}
      </span>}
      description={<span className={`block ${indent}`}>{status}</span>}
      // Phones put the action under the status line.
      detail={phone && signIn && <div className={indent}>{signIn}</div>}
    >
      {row?.state === "shared"
        ? <HealthyMenu harness={harness} machines={machines} publisher={publisher} onSignIn={onSignIn} />
        : phone ? undefined : signIn}
    </FormRow>
  )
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
function SignInSheet({ harness }: { harness: string }) {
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
