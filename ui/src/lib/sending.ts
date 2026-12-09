type Send = { id: string; text: string }

export const sendingKey = (machine: string, sessionId: string) => `agentpack:draft:${machine}/${sessionId}:sending`

export function loadSending<T extends Send>(key: string): T[] {
  try {
    const stored: unknown = JSON.parse(sessionStorage.getItem(key) ?? "[]")
    return Array.isArray(stored) ? stored.filter((item) => typeof item?.id === "string" && typeof item.text === "string") : []
  } catch {
    return []
  }
}

export function saveSending(key: string, items: Send[]) {
  try {
    if (items.length) sessionStorage.setItem(key, JSON.stringify(items))
    else sessionStorage.removeItem(key)
  } catch { /* Storage may be unavailable. */ }
}
