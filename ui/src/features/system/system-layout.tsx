import { useEffect, useState, type ReactNode } from "react"
import { Link, useRouterState } from "@tanstack/react-router"
import { ListDetail } from "@/features/shell/list-detail"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { cn } from "@/lib/utils"

const sections = ["usage", "machines", "settings"] as const

// Desktop: the section words are the left column. A phone shows the page itself and scrolls.
export default function SystemLayout({ children }: { children: ReactNode }) {
  const phone = useIsPhone()
  const { path, hash } = useRouterState({ select: (state) => ({ path: state.location.pathname, hash: state.location.hash }) })
  const linked = sections.find((id) => id === hash) ?? (hash ? "settings" : "usage")
  const [seen, setSeen] = useState<(typeof sections)[number]>()
  // The word follows what is on screen: the last section whose top has passed the upper third.
  useEffect(() => {
    if (path !== "/system") return
    function spy(event: Event) {
      const box = event.target
      if (!(box instanceof HTMLElement) || !box.querySelector("#usage")) return
      const line = box.getBoundingClientRect().top + box.clientHeight / 3
      const end = box.scrollTop > 0 && box.scrollHeight - box.scrollTop - box.clientHeight < 2
      setSeen(end ? "settings" : sections.findLast((id) => (document.getElementById(id)?.getBoundingClientRect().top ?? Infinity) <= line) ?? "usage")
    }
    document.addEventListener("scroll", spy, true)
    return () => document.removeEventListener("scroll", spy, true)
  }, [path])
  const current = path !== "/system" ? "machines" : seen ?? linked
  const words = (
    <nav aria-label="System" className="flex flex-col items-start px-(--margin) pt-(--s6)">
      <p aria-hidden className="pb-(--s5) text-(length:--t-hero) leading-[1.15] font-bold tracking-[-.03em]">System</p>
      {sections.map((id) => (
        <Link key={id} to="/system" hash={id} aria-current={id === current ? "true" : undefined}
          className={cn("inline-flex min-h-(--ctl) items-center text-(length:--t-body) capitalize", id === current ? "font-bold text-(--text) underline decoration-2 underline-offset-4" : "text-(--text2) hover:text-(--text)")}>
          {id}
        </Link>
      ))}
    </nav>
  )
  return <ListDetail list={phone && path === "/system" ? children : words}>{children}</ListDetail>
}
