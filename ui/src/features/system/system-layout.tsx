import type { ReactNode } from "react"
import { Link, useRouterState } from "@tanstack/react-router"
import { cn } from "@/lib/utils"

const sections = ["usage", "machines", "settings"] as const
const back = "inline-flex min-h-11 items-center text-[18px] hover:bg-(--press)"

// Desktop: a 360px column of words beside the page. Phone: one back word above it.
export default function SystemLayout({ children }: { children: ReactNode }) {
  const { path, hash } = useRouterState({ select: (state) => ({ path: state.location.pathname, hash: state.location.hash }) })
  const page = path === "/system"
  const current = !page ? "machines" : sections.find((id) => id === hash) ?? (hash && !["usage", "machines"].includes(hash) ? "settings" : "usage")
  return (
    <div className="flex h-full min-h-0 bg-(--bg) max-[760px]:flex-col">
      <nav aria-label="System" className="flex w-[360px] shrink-0 flex-col items-start px-(--margin) pt-(--s5) max-[760px]:w-auto max-[760px]:pt-0">
        {page ? <Link to="/sessions" className={back}>‹ Chats</Link> : <Link to="/system" hash="machines" className={cn(back, "min-[761px]:hidden")}>‹ System</Link>}
        {!page && <Link to="/sessions" className={cn(back, "max-[760px]:hidden")}>‹ Chats</Link>}
        <div className="mt-(--s6) flex flex-col items-start max-[760px]:hidden">
          {sections.map((id) => (
            <Link key={id} to="/system" hash={id} aria-current={id === current ? "true" : undefined}
              className={cn("min-h-12 text-(length:--t-head) tracking-[-0.02em] capitalize", id === current ? "font-[650] text-(--text)" : "font-normal text-(--text2) hover:text-(--text)")}>
              {id}
            </Link>
          ))}
        </div>
      </nav>
      <div data-slot="page" className="min-h-0 min-w-0 flex-1">{children}</div>
    </div>
  )
}
