import type { ReactNode } from "react"

// The settings view shows the title and scope; a pane stacks its groups.
export function Pane({ title, children }: { title: string; children: ReactNode }) {
  return <section aria-label={title} className="flex min-w-0 flex-col gap-(--s7)">{children}</section>
}
