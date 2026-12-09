import { forgetStagedFile, readStagedFile, stageFile, type DraftUpload } from "@/features/conversation/upload-blob"
import type { StartInput } from "./start"

type StoredStart = Omit<StartInput, "folderReady" | "files"> & { uploads: DraftUpload[] }
const startKey = (id: string) => "agentpack:draft:start:" + id

export async function saveStart(id: string, input: StartInput) {
  const { folderReady: _, files, ...rest } = input
  const uploads = (files ?? []).map((file, index) => ({ id: id + "/" + index, name: file.name }))
  try {
    sessionStorage.setItem(startKey(id), JSON.stringify({ ...rest, uploads } satisfies StoredStart))
    await Promise.all(uploads.map((file, index) => stageFile(file.id, files![index]!)))
  } catch { /* The in-memory intent still works when storage is blocked. */ }
}

export async function loadStart(id: string, machine: string): Promise<StartInput | undefined> {
  const raw = sessionStorage.getItem(startKey(id))
  if (!raw) return undefined
  const { uploads, ...input }: StoredStart = JSON.parse(raw)
  if (input.machine !== machine || input.view !== "chat") return undefined
  return { ...input, files: await Promise.all(uploads.map(readStagedFile)) }
}

export function forgetStart(id: string, files: File[] | undefined) {
  try { sessionStorage.removeItem(startKey(id)) } catch { /* Storage is blocked. */ }
  files?.forEach((_, index) => forgetStagedFile(id + "/" + index))
}
