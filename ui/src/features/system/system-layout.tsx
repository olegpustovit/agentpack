import type { ReactNode } from "react"
import { columnHead, ViewTabs } from "@/features/shell/column-head"
import { ListDetail } from "@/features/shell/list-detail"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { SectionNav } from "./system-page"

// Desktop: the section words are the left column. A phone shows them above the section.
export default function SystemLayout({ children }: { children: ReactNode }) {
  const phone = useIsPhone()
  const words = (
    <>
      <div className={columnHead}><ViewTabs /></div>
      <SectionNav />
    </>
  )
  return <ListDetail list={phone ? children : words}>{children}</ListDetail>
}
