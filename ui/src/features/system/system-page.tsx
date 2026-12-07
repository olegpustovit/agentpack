import { useEffect, useRef, type ReactNode } from "react"
import { useQuery } from "@tanstack/react-query"
import { useRouterState } from "@tanstack/react-router"
import { MachinesSection } from "@/features/machines/topology"
import { Attention, SettingsSection } from "@/features/settings/settings-view"
import { sharedSignInsQuery } from "@/features/settings/vault-model"
import { UsageSection } from "@/features/usage/usage-view"

// Old routes land on an anchor. Content above it grows as data arrives, so keep it in place until the person scrolls.
function useAnchor(hash: string) {
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const body = ref.current?.firstElementChild
    const box = ref.current
    if (!box || !body) return
    if (!hash) return void box.scrollTo(0, 0)
    const go = () => document.getElementById(hash)?.scrollIntoView({ block: "start" })
    const observer = new ResizeObserver(go)
    observer.observe(body)
    const stop = () => observer.disconnect()
    const events = ["wheel", "touchstart", "pointerdown", "keydown"] as const
    for (const name of events) box.addEventListener(name, stop, { once: true, passive: true })
    return () => {
      stop()
      for (const name of events) box.removeEventListener(name, stop)
    }
  }, [hash])
  return ref
}

export function Chapter({ id, title, action, children }: { id: string; title: string; action?: ReactNode; children: ReactNode }) {
  return (
    <section id={id} aria-labelledby={`${id}-title`} className="min-w-0 scroll-mt-(--s5) pt-24 first-of-type:pt-0 max-[760px]:pt-(--s6)">
      <div className="flex items-baseline gap-(--s4)">
        <h2 id={`${id}-title`} className="min-w-0 flex-1 text-(length:--t-hero) leading-[1.05] font-[650] tracking-[-0.035em]">{title}</h2>
        {action}
      </div>
      {children}
    </section>
  )
}

export function SystemPage() {
  const hash = useRouterState({ select: (state) => state.location.hash })
  const ref = useAnchor(hash)
  const expired = useQuery(sharedSignInsQuery).data?.some((row) => row.state === "expired") ?? false
  return (
    <div ref={ref} className="h-full min-h-0 overflow-y-auto">
      <div className="w-full max-w-[calc(var(--measure)+var(--margin)*2)] px-(--margin) pt-(--s6) pb-[40vh] max-[760px]:pt-(--s3)">
        <h1 tabIndex={-1} className="sr-only">System</h1>
        <Attention />
        {/* One lime region: an expired sign-in outranks a low limit. */}
        <UsageSection quiet={expired} />
        <MachinesSection />
        <SettingsSection />
      </div>
    </div>
  )
}
