import { onSignOut } from "@/lib/persist"
import type { StartInput } from "./start"

type StoredStart = Omit<StartInput, "folderReady">
const startKey = (id: string) => "agentpack:draft:start:" + id

// A first message may contain files larger than sessionStorage can hold. The sessionStorage
// marker keeps recovery scoped to this tab, while the files stay in IndexedDB.
function withStarts<T>(mode: IDBTransactionMode, operation: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    const opening = indexedDB.open("agentpack-starts", 1)
    opening.onupgradeneeded = () => opening.result.createObjectStore("starts")
    opening.onerror = () => reject(opening.error)
    opening.onsuccess = () => {
      const db = opening.result
      const tx = db.transaction("starts", mode)
      const result = operation(tx.objectStore("starts"))
      tx.oncomplete = () => { db.close(); resolve(result.result) }
      tx.onabort = () => { db.close(); reject(tx.error) }
    }
  })
}

export async function saveStart(id: string, input: StartInput) {
  const { folderReady: _, files, ...rest } = input
  try {
    // Record text-only starts synchronously, including a reload during the initial request.
    sessionStorage.setItem(startKey(id), JSON.stringify({ ...rest, hasFiles: Boolean(files?.length) }))
    if (files?.length) await withStarts("readwrite", (store) => store.put(files, id))
  } catch {
    // The in-memory intent can still send and retry when this browser blocks storage.
  }
}

export async function loadStart(id: string, machine: string): Promise<StoredStart | undefined> {
  const raw = sessionStorage.getItem(startKey(id))
  if (!raw) return undefined
  const { hasFiles, ...input }: StoredStart & { hasFiles: boolean } = JSON.parse(raw)
  if (input.machine !== machine || input.view !== "chat") return undefined
  const files = hasFiles ? await withStarts<File[] | undefined>("readonly", (store) => store.get(id)) : undefined
  if (hasFiles && !files?.length) throw new Error("This browser couldn't restore the first message's attachments.")
  return { ...input, files }
}

export function forgetStart(id: string, hasFiles: boolean) {
  try { sessionStorage.removeItem(startKey(id)) } catch { /* Storage is blocked. */ }
  if (hasFiles) void withStarts("readwrite", (store) => store.delete(id)).catch(() => undefined)
}

onSignOut(() => { void withStarts("readwrite", (store) => store.clear()).catch(() => undefined) })
