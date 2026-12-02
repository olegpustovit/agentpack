import type { ServerLogin } from "@/features/settings/connections-model"
import { cn } from "@/lib/utils"

export const loginWords: Record<ServerLogin, string> = { connected: "Connected", needs_login: "Needs sign-in", none: "Not connected" }

// Filled when connected, warning when the login expired, hollow when there is none.
export function LoginGlyph({ login, className }: { login: ServerLogin; className?: string }) {
  const look = { connected: "bg-(--ok) border-(--ok)", needs_login: "bg-(--warn) border-(--warn)", none: "border-(--fg3)" }[login]
  return <span aria-hidden className={cn("inline-block size-(--s3) shrink-0 rounded-full border sel:border-(--accent-fg)", look, login !== "none" && "sel:bg-(--accent-fg)", className)} />
}
