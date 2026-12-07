import { useEffect, useState, type ReactNode } from "react"
import { Link, useNavigate, useRouterState } from "@tanstack/react-router"
import { useCrew } from "@/features/crew/store"
import { ListDetail } from "@/features/shell/list-detail"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { cn } from "@/lib/utils"

const sections = ["usage", "machines", "settings"] as const

// Desktop: the section words are the left column. A phone shows the page itself and scrolls.
export default function SystemLayout({ children }: { children: ReactNode }) {
  const phone = useIsPhone()
  const crew = useCrew().agents.length > 0
  const { path, hash } = useRouterState({ select: (state) => ({ path: state.location.pathname, hash: state.location.hash }) })
  const linked = sections.find((id) => id === hash) ?? (hash ? "settings" : "usage")
  const [seen, setSeen] = useState<(typeof sections)[number]>()
  const navigate = useNavigate()
  // The word follows what is on screen: the last section whose heading has reached the top.
  useEffect(() => {
    if (path !== "/system") return
    function spy(event: Event) {
      const box = event.target
      if (!(box instanceof HTMLElement) || !box.querySelector("#usage")) return
      // Near the top, not a third down: Machines is short and Settings would take its mark.
      const line = box.getBoundingClientRect().top + 96
      setSeen(sections.findLast((id) => (document.getElementById(id)?.getBoundingClientRect().top ?? Infinity) <= line) ?? "usage")
    }
    document.addEventListener("scroll", spy, true)
    return () => document.removeEventListener("scroll", spy, true)
  }, [path])
  const current = path !== "/system" ? "machines" : seen ?? linked
  // Buttons, not links: the router marks every link to /system as current, whatever its hash.
  function go(id: (typeof sections)[number]) {
    setSeen(undefined)
    if (path === "/system" && hash === id) document.getElementById(id)?.scrollIntoView({ block: "start" })
    else void navigate({ to: "/system", hash: id })
  }
  const item = "flex min-h-(--row-list) w-full cursor-pointer items-center border-l-[3px] border-transparent px-[9px] text-left text-(length:--t-body) font-medium capitalize text-(--text) hover:bg-(--press) max-[760px]:px-(--margin)"
  const words = (
    <nav aria-label="System" className="flex flex-col">
      <div className="flex h-10 shrink-0 items-center justify-between gap-(--s4) mt-[20px] px-(--s5) mb-(--s3)">
        <p aria-hidden className="page-title">System</p>
        <Link to="/" data-ui="toolbar.view-sessions" className="inline-flex min-h-(--ctl) items-center text-(length:--t-body) font-bold hover:bg-(--press)">‹ {crew ? "Agents" : "Build"}</Link>
      </div>
      {sections.map((id) => (
        <button key={id} type="button" onClick={() => go(id)} aria-current={id === current ? "true" : undefined}
          className={cn(item, id === current && "border-(--text) font-bold")}>
          {id}
        </button>
      ))}
      <Link to="/agents/crew" className={item}>Agents</Link>
    </nav>
  )
  return <ListDetail list={phone && path === "/system" ? children : words}>{children}</ListDetail>
}
