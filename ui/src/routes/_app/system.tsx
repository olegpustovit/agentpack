import { createFileRoute } from "@tanstack/react-router"
import { SystemPage } from "@/features/system/system-page"
import { looseSearch } from "@/lib/search"

// range is Usage's day, week or month; the rest belong to Vault's sign-in return and Problems.
export const Route = createFileRoute("/_app/system")({
  validateSearch: looseSearch({ range: "text", issue: "text", status: "text", callback: "text", oauth_login: "text", connection: "text" }),
  component: SystemPage,
})
