import { request } from "@/lib/api"
import { onSignOut } from "@/lib/persist"
import { isPreviewImage } from "./composer-attach"

export type PendingAttachment = {
  sha: string
  mime: string
  width: number
  height: number
  previewUrl: string
}

export async function uploadConversationBlob(
  machine: string,
  sessionId: string,
  file: File,
): Promise<PendingAttachment> {
  // request() turns a proxy's error page (Cloudflare during a restart) into a sentence.
  const { text } = await request(`/api/sessions/${encodeURIComponent(sessionId)}/conversation/blobs`, { machine, upload: file })
  let data: { sha?: string; mime?: string }
  try {
    data = JSON.parse(text) as typeof data
  } catch {
    throw new Error("invalid upload response")
  }
  if (!data.sha) throw new Error("invalid upload response")
  const mime = data.mime || file.type || "image/png"
  const image = isPreviewImage(mime)
  const bitmap = image ? await loadImageSize(file) : { width: 0, height: 0 }
  return {
    sha: data.sha,
    mime,
    width: bitmap.width,
    height: bitmap.height,
    // The browser already has the bytes; a peer gateway may not know the blob's location yet.
    // Revoked by the composer on remove or send; a restored draft previews from the server instead.
    previewUrl: image ? URL.createObjectURL(file) : "",
  }
}

export function loadImageSize(file: File): Promise<{ width: number; height: number }> {
  return new Promise((resolve, reject) => {
    const img = new Image()
    const objectUrl = URL.createObjectURL(file)
    img.onload = () => {
      resolve({ width: img.naturalWidth, height: img.naturalHeight })
      URL.revokeObjectURL(objectUrl)
    }
    img.onerror = () => {
      URL.revokeObjectURL(objectUrl)
      reject(new Error("could not read image"))
    }
    img.src = objectUrl
  })
}

export type SavedAttachment = Omit<PendingAttachment, "previewUrl"> & { name: string }

// Attachments are saved next to the text draft so switching chats keeps them. Only the blob's
// identity is stored: the bytes are already on the server.
export function saveAttachments(key: string, attachments: (PendingAttachment & { name: string })[]) {
  try {
    if (attachments.length === 0) sessionStorage.removeItem(key)
    else sessionStorage.setItem(key, JSON.stringify(attachments.map(({ sha, mime, width, height, name }) => ({ sha, mime, width, height, name }))))
  } catch {
    // Storage can be blocked; attachments then live only in memory.
  }
}

export function loadAttachments(key: string, preview: (sha: string) => string): (PendingAttachment & { name: string })[] {
  try {
    const saved = JSON.parse(sessionStorage.getItem(key) ?? "[]") as SavedAttachment[]
    if (!Array.isArray(saved)) return []
    return saved
      .filter((item) => typeof item?.sha === "string" && /^[0-9a-f]{64}$/i.test(item.sha))
      .map((item) => ({ sha: item.sha, mime: item.mime ?? "image/png", width: item.width ?? 0, height: item.height ?? 0, name: item.name ?? "image", previewUrl: isPreviewImage(item.mime ?? "image/png") ? preview(item.sha) : "" }))
  } catch {
    return []
  }
}

export function revokePreview(url: string) {
  if (url.startsWith("blob:")) URL.revokeObjectURL(url)
}

export type DraftUpload = { id: string; name: string }
const files = new Map<string, File>()
const database = "agentpack-draft-files"

function stagedFile<T>(mode: IDBTransactionMode, operation: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    const opening = indexedDB.open(database, 1)
    opening.onupgradeneeded = () => opening.result.createObjectStore("files")
    opening.onerror = () => reject(opening.error)
    opening.onsuccess = () => {
      const db = opening.result
      const transaction = db.transaction("files", mode)
      const result = operation(transaction.objectStore("files"))
      transaction.oncomplete = () => { db.close(); resolve(result.result) }
      transaction.onabort = () => { db.close(); reject(transaction.error) }
    }
  })
}

export function stageFile(id: string, file: File) {
  files.set(id, file)
  return stagedFile("readwrite", (store) => store.put(file, id))
}

export async function readStagedFile({ id, name }: DraftUpload): Promise<File> {
  const file = files.get(id) ?? await stagedFile<File | undefined>("readonly", (store) => store.get(id))
  if (!file) throw new Error(`Attach ${name} again to continue.`)
  return file
}

export function forgetStagedFile(id: string) {
  files.delete(id)
  void stagedFile("readwrite", (store) => store.delete(id)).catch(() => undefined)
}

onSignOut(() => {
  files.clear()
  void stagedFile("readwrite", (store) => store.clear()).catch(() => undefined)
})
