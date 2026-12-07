import { useEffect, useRef, type ReactNode } from "react"
import { useQuery } from "@tanstack/react-query"
import { Ledger } from "@/features/crew/ledger"
import { useCrew } from "@/features/crew/store"
import { Link, useRouterState } from "@tanstack/react-router"
import { MachinesSection } from "@/features/machines/topology"
import { Attention, SettingsSection } from "@/features/settings/settings-view"
import { sharedSignInsQuery } from "@/features/settings/vault-model"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { UsageSection } from "@/features/usage/usage-view"
import { cn } from "@/lib/utils"

const sections = ["usage", "machines", "memory", "settings"] as const

// Any other anchor (vault, problems, …) is a place inside Settings. A machine's own page belongs to Machines.
function useSection() {
  const { path, hash } = useRouterState({ select: (state) => ({ path: state.location.pathname, hash: state.location.hash }) })
  const section: (typeof sections)[number] = path !== "/system" ? "machines" : sections.find((id) => id === hash) ?? (hash ? "settings" : "usage")
  return { path, hash, section }
}

export function SectionNav() {
  const { section } = useSection()
  const crew = useCrew().agents.length > 0
  return (
    <nav aria-label="System" className="flex flex-col max-[760px]:flex-row max-[760px]:gap-(--s6) max-[760px]:px-(--margin)">
      {sections.filter((id) => crew || id !== "memory").map((id) => (
        // The router marks every link to /system as current, whatever its hash.
        <Link key={id} to="/system" hash={id} activeProps={{}} aria-current={id === section ? "true" : undefined}
          className={cn("flex min-h-(--row-list) items-center border-l-[3px] border-transparent px-[9px] text-(length:--t-body) font-medium capitalize hover:bg-(--press) max-[760px]:border-b-[3px] max-[760px]:border-l-0 max-[760px]:px-0",
            id === section && "border-(--text) font-bold")}>
          {id}
        </Link>
      ))}
    </nav>
  )
}

export function Chapter({ id, title, action, children }: { id: string; title: string; action?: ReactNode; children: ReactNode }) {
  return (
    <section id={id} aria-labelledby={`${id}-title`} className="min-w-0">
      <div className="flex items-center gap-(--s4)">
        <h1 id={`${id}-title`} tabIndex={-1} className="page-title min-w-0 flex-1">{title}</h1>
        {action}
      </div>
      {children}
    </section>
  )
}

// One section at a time, from its top.
export function SystemPage() {
  const { hash, section } = useSection()
  const phone = useIsPhone()
  const ref = useRef<HTMLDivElement>(null)
  const expired = useQuery(sharedSignInsQuery).data?.some((row) => row.state === "expired") ?? false
  useEffect(() => {
    const box = ref.current
    if (!box) return
    box.scrollTo(0, 0)
    if (!hash || hash === section) return
    // An anchor inside Settings: content above it grows as data arrives, so follow until the person scrolls.
    const observer = new ResizeObserver(() => document.getElementById(hash)?.scrollIntoView({ block: "start" }))
    observer.observe(box.firstElementChild!)
    const stop = () => observer.disconnect()
    const events = ["wheel", "touchstart", "pointerdown", "keydown"] as const
    for (const name of events) box.addEventListener(name, stop, { once: true, passive: true })
    return stop
  }, [hash, section])
  return (
    <div ref={ref} className="h-full min-h-0 overflow-y-auto">
      <div className="page max-[760px]:pt-3!">
        {phone && <div className="-mx-(--margin) mb-(--s6)"><SectionNav /></div>}
        {section === "usage" ? <UsageSection quiet={expired} notice={<Attention />} /> : section === "machines" ? <MachinesSection /> : section === "memory" ? <Ledger title={<h1 id="memory-title" tabIndex={-1} className="page-title">Memory</h1>} /> : <SettingsSection />}
      </div>
    </div>
  )
}
