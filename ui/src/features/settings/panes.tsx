import type { ReactNode } from "react"
import { Banner } from "@/components/kit/feedback"
import { errorText, traceOf } from "@/lib/api"
import { Button } from "@/components/ui/button"

// The settings view shows the title and scope; a pane stacks its groups.
export function Pane({ title, children }: { title: string; children: ReactNode }) {
  return <section aria-label={title} className="flex min-w-0 flex-col gap-(--s7)">{children}</section>
}

// A failed load says what it was and offers a retry; the pane never shows stale data as fresh.
export function LoadError({ what, error, retry }: { what: string; error: unknown; retry: () => void }) {
  const trace = traceOf(error)
  return (
    <Banner tone="danger" action={<Button variant="ghost" onClick={retry}>Retry</Button>}>
      {`Couldn't load ${what}: ${errorText(error)}`} {trace && <code>{trace}</code>}
    </Banner>
  )
}

