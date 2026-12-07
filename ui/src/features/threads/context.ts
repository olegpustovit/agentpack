// Context size formatting and @mention parsing for agent threads.
import { atQuery, filterAtHints } from "@/features/conversation/composer-hints"

export const estimate = (text: string) => Math.ceil(text.length / 4)
export const tokens = (n: number) => (n < 1000 ? String(n) : `${+(n / 1000).toFixed(1)}k`)
export const measured = (used?: number, size?: number) => (used !== undefined && size ? `${Math.round((used / size) * 100)}% of ${tokens(size)}` : undefined)

/** Members the text names with @Name, in member order. */
export const mentioned = (text: string, members: { id: string; name: string }[]) =>
  members.filter(({ name }) => new RegExp(`(^|\\s)@${name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?![\\w-])`, "i").test(text)).map((member) => member.id)

/** The @fragment being typed, completed to member names; a finished name offers nothing, so Enter sends. */
export const mentionHints = (before: string, names: string[]) =>
  filterAtHints(before, names).filter((hint) => hint.value.slice(1).toLowerCase() !== atQuery(before)).map((hint) => ({ ...hint, description: "" }))
