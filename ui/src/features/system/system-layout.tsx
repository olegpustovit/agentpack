import type { ReactNode } from "react"
import { Link, useRouterState } from "@tanstack/react-router"
import { ListDetail } from "@/features/shell/list-detail"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { cn } from "@/lib/utils"

const sections = ["usage", "machines", "settings"] as const

// Desktop: the section words are the left column. A phone shows the page itself and scrolls.
export default function SystemLayout({ children }: { children: ReactNode }) {
  const phone = useIsPhone()
  const { path, hash } = useRouterState({ select: (state) => ({ path: state.location.pathname, hash: state.location.hash }) })
  const current = path !== "/system" ? "machines" : sections.find((id) => id === hash) ?? (hash ? "settings" : "usage")
  const words = (
    <nav aria-label="System" className="flex flex-col items-start px-(--margin) pt-8">
      {sections.map((id) => (
        <Link key={id} to="/system" hash={id} aria-current={id === current ? "true" : undefined}
          className={cn("min-h-14 text-[40px] leading-tight tracking-[-0.03em] capitalize", id === current ? "font-[650] text-(--text)" : "text-(--text2) hover:text-(--text)")}>
          {id}
        </Link>
      ))}
    </nav>
  )
  return <ListDetail list={phone && path === "/system" ? children : words}>{children}</ListDetail>
}
