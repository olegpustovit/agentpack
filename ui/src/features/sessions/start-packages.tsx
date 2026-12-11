import { useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { RowSkeleton } from "@/components/kit/feedback"
import { connectionsQuery, loginsFor } from "@/features/settings/connections-model"
import type { CatalogItem } from "@/lib/api-types"
import { plural } from "@/lib/format"
import { cn } from "@/lib/utils"
import { meta, quiet, value as underlined } from "./galley"
import { catalogQuery, useSettled } from "./package-queries"
import { Picker } from "./picker"
import { ProjectSignInStatus, useProjectSignIn } from "./project-sign-in"

const pickKey = (item: CatalogItem) => item.spec ?? "mcp:" + (item.server?.name ?? item.name)

// Packages for a repo that is not cloned yet: the gateway adds them to the clone before the agent starts.
export function StartPackages({ picks, onChange }: { picks: CatalogItem[]; onChange: (picks: CatalogItem[]) => void }) {
  const [text, setText] = useState("")
  const search = useSettled(text.trim())
  const catalog = useQuery(catalogQuery(search))
  const connections = useQuery(connectionsQuery(false))
  const signIn = useProjectSignIn(() => connections.refetch({ throwOnError: true }))
  const chosen = new Set(picks.map(pickKey))
  const found = (catalog.data?.items ?? []).filter((item) => (item.spec || item.server) && !chosen.has(pickKey(item)))
  // A login already made for a server's URL is reused by itself; only a server without one asks.
  const unsigned = connections.data ? picks.filter((item) => item.server?.url && !loginsFor(item.server.url, connections.data.credentials).length) : []
  return <>
    <Picker label="Packages" className={cn(quiet, picks.length > 0 && underlined)} value={picks.length ? plural(picks.length, "package") : "Packages"}
      search={text} onSearch={setText}
      items={[...picks.map((item) => ({ value: pickKey(item), label: item.name, detail: "Added" })),
        ...found.map((item) => ({ value: pickKey(item), label: item.name, detail: item.publisher ?? item.source }))]}
      onPick={(key) => onChange(chosen.has(key) ? picks.filter((item) => pickKey(item) !== key) : [...picks, ...found.filter((item) => pickKey(item) === key)])}
      empty={catalog.isPending || search !== text.trim() ? <RowSkeleton className="mx-(--s4)" />
        : catalog.isError ? <p className={cn(meta, "px-(--s4) py-(--s2)")}>Couldn't reach the catalog.</p> : undefined}
      foot={catalog.isError ? [{ label: "Retry", onClick: () => void catalog.refetch() }] : undefined} />
    {!signIn.pending && unsigned.map((item) => (
      <button key={pickKey(item)} type="button" className={quiet} onClick={() => signIn.connect(item.name, item.server!.url!, item.name)}>{"Sign in to " + item.name}</button>
    ))}
    <ProjectSignInStatus signIn={signIn} />
  </>
}
