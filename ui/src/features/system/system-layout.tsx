import type { ReactNode } from "react"
import { ListDetail } from "@/features/shell/list-detail"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { SystemSidebar } from "./system-sidebar"

// Usage, machines and settings beside one rail. Five fixed destinations need no resizable sidebar;
// phones keep the list that leads to each page.
export default function SystemLayout({ children }: { children: ReactNode }) {
  if (useIsPhone()) return <ListDetail list={<SystemSidebar />}>{children}</ListDetail>
  return (
    <div className="flex h-full min-h-0">
      <SystemSidebar />
      <div className="min-w-0 flex-1 pe-(--gutter)">
        {/* The page: the one raised surface. Everything around it is canvas. */}
        <div data-slot="page" className="h-full min-h-0 overflow-hidden rounded-(--r-page) bg-(--page) shadow-(--e-page)">{children}</div>
      </div>
    </div>
  )
}
