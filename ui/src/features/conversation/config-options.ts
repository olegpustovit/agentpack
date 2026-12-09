// `kind` is the ACP mode family (`standard`, `plan`, `auto_review`, `full_access`) when the agent reports one.
type ConfigChoice = { value: string; label: string; disabledReason?: string; group?: string; kind?: string }

export type ConfigOption =
  | {
      type: "select"
      id: string
      name: string
      category?: string
      value: string
      items: ConfigChoice[]
    }
  | {
      type: "boolean"
      id: string
      name: string
      category?: string
      value: boolean
    }

export type ConfigValues = Record<string, string | boolean>

export type ConfigRole = "permissions" | "model" | "effort" | "other"

export function configRole(option: ConfigOption): ConfigRole {
  const category = (option.category ?? option.id).toLowerCase().replace(/[-_ ]/g, "")
  if (category === "mode") return "permissions"
  if (category === "model") return "model"
  if (category === "thoughtlevel" || category === "reasoningeffort" || category === "effort") return "effort"
  return "other"
}

// Modes that let the agent act without asking: Claude's bypassPermissions, Codex full-access, yolo modes.
export function dangerousMode(item: { value: string; label: string; kind?: string }): boolean {
  if (item.kind) return item.kind === "full_access"
  return /bypass|full.?access|yolo|dangerous/i.test(`${item.value} ${item.label}`)
}

function record(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" ? value as Record<string, unknown> : undefined
}

function choices(raw: unknown, group?: string): ConfigChoice[] {
  if (!Array.isArray(raw)) return []
  return raw.flatMap((entry) => {
    const option = record(entry)
    if (!option) return []
    if (group === undefined && Array.isArray(option.options)) return choices(option.options, typeof option.name === "string" ? option.name : "")
    const value = String(option.value ?? option.id ?? "")
    if (!value) return []
    const disabledReason = typeof option.disabledReason === "string" && option.disabledReason
      ? option.disabledReason
      : option.disabled === true || option.available === false
        ? typeof option.description === "string" ? option.description : "Unavailable for this agent"
        : undefined
    const kind = record(record(record(option._meta)?.jetbrains)?.air)?.kind
    return [{
      value, label: String(option.name ?? option.label ?? value), ...(disabledReason && { disabledReason }), ...(group && { group }),
      ...(typeof kind === "string" && kind && { kind }),
    }]
  })
}

function parseOptions(raw: unknown): ConfigOption[] {
  if (!Array.isArray(raw)) return []
  const out: ConfigOption[] = []
  for (const entry of raw) {
    const row = record(entry)
    if (!row) continue
    const id = String(row.id ?? "")
    if (!id) continue
    const name = String(row.name ?? id)
    const category = typeof row.category === "string" && row.category ? row.category : undefined
    if (row.type === "boolean") {
      if (typeof row.currentValue === "boolean") out.push({ type: "boolean", id, name, ...(category ? { category } : {}), value: row.currentValue })
      continue
    }
    if (row.type !== "select") continue
    const items = choices(row.options)
    if (items.length > 0) {
      const current = String(row.currentValue ?? "")
      out.push({ type: "select", id, name, ...(category ? { category } : {}), value: current || items[0]!.value, items })
    }
  }
  return out
}

export function parseConfigOptions(raw: unknown): ConfigOption[] {
  const response = record(raw)
  if (Array.isArray(raw)) return parseOptions(raw)
  if (!response) return []
  if (response.configOptions !== undefined) return parseOptions(response.configOptions)

  const modes = record(response.modes)
  const currentModeId = typeof modes?.currentModeId === "string" ? modes.currentModeId : ""
  if (!currentModeId || !Array.isArray(modes?.availableModes)) return []
  const items = modes.availableModes.flatMap((entry) => {
    const mode = record(entry)
    return typeof mode?.id === "string" && mode.id
      ? [{ value: mode.id, label: typeof mode.name === "string" ? mode.name : mode.id }]
      : []
  })
  return items.some((item) => item.value === currentModeId)
    ? [{ type: "select", id: "mode", name: "Permissions", value: currentModeId, items }]
    : []
}


export function resolveConfigOptions(current: unknown, snapshot: unknown, mode?: string): ConfigOption[] {
  const live = parseConfigOptions(current)
  const options = live.length ? live : parseConfigOptions(snapshot)
  return mode ? options.map((option) =>
    option.type === "select" && configRole(option) === "permissions" && option.items.some((item) => item.value === mode)
      ? { ...option, value: mode }
      : option,
  ) : options
}
