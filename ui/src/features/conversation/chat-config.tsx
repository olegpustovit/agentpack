import { useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { Fragment, useEffect, useState } from "react"
import { Check, ChevronRight, ListChecks, RotateCcw, Shield, ShieldCheck, ShieldOff } from "lucide-react"
import { Pending } from "@/components/kit/feedback"
import { Menu, MenuContent, MenuItem, MenuTrigger, menuRow, menuSurface } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { DropdownMenuSub, DropdownMenuSubContent, DropdownMenuSubTrigger } from "@/components/ui/dropdown-menu"
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { pendingChatClaim } from "@/features/sessions/start"
import { ompSettingsQuery, quickRoles } from "@/features/settings/omp-model"
import type { SessionInfo } from "@/lib/api-types"
import { api } from "@/lib/api"
import { hud } from "@/lib/hud"
import { useIntent } from "@/lib/intent"
import { agentSnapshotQuery, conversationErrorMessage, conversationNeedsUpdate } from "./queries"
import { configRole, dangerousMode, parseConfigOptions, type ConfigOption } from "./config-options"
import { LevelSlider } from "./level-slider"
import type { ThreadState } from "./model"

// The agent's options (permissions, model, effort and the rest) as the log, the worker or the last
// snapshot reports them, with values set here shown until the agent confirms them.
export function useChatConfig({ machine, sessionId, info, parent, live, starting, logConfig }: {
  machine: string
  sessionId: string
  info?: SessionInfo
  parent: Pick<ThreadState, "agentConfig" | "agentMode">
  live: boolean
  starting: boolean
  logConfig: boolean
}) {
  const queryClient = useQueryClient()
  const [changes, setChanges] = useState<Record<string, { id: string; value: string | boolean; accepted?: boolean }>>({})
  const { data: legacyConfig, error: configError } = useQuery({
    queryKey: ["conversation-config", machine, sessionId],
    // Only a running agent has options; a stopped chat has no worker, and its 404 is not a version gap.
    enabled: live && !logConfig,
    queryFn: () => api<unknown>(`/api/sessions/${encodeURIComponent(sessionId)}/conversation/config-options`, { machine }),
    retry: false,
  })
  const snapshot = useQuery(agentSnapshotQuery(machine, info)).data
  const configRaw = parent.agentConfig ?? legacyConfig ?? snapshot?.config
  const configOptions = parseConfigOptions(configRaw).map((option) =>
    option.type === "select" && configRole(option) === "permissions" && parent.agentMode && option.items.some((item) => item.value === parent.agentMode)
      ? { ...option, value: parent.agentMode }
      : option,
  )
  const provisionalConfig = starting && configOptions.length > 0
  const selectOptions = configOptions.filter((option) => option.type === "select")
  const permissionsOption = selectOptions.find((option) => configRole(option) === "permissions")
  const modelOption = selectOptions.find((option) => configRole(option) === "model")
  // An Oh My Pi chat can switch to a role's model (and thinking), as set on the machine running it.
  const ompSettings = useQuery({ ...ompSettingsQuery(machine), enabled: live && info?.harness === "omp", retry: false }).data
  const roles = ompSettings && modelOption ? quickRoles(ompSettings, modelOption.items.filter((item) => !item.disabledReason).map((item) => item.value)) : []
  const effortOption = selectOptions.find((option) => configRole(option) === "effort")
  const extraOptions = configOptions.filter((option) => configRole(option) === "other")
  const setConfig = useIntent({
    scope: { id: `conversation-config:${machine}:${sessionId}` },
    request: async ({ key, value }: { key: string; value: string | boolean }) => {
      const claimed = await pendingChatClaim(sessionId)
      return api(`/api/sessions/${encodeURIComponent(claimed?.id ?? sessionId)}/conversation/config`, {
        machine,
        method: "POST",
        body: { key, value },
      })
    },
    apply: ({ key, value }, id) => {
      setChanges((current) => ({ ...current, [key]: { id, value } }))
      return () => setChanges((current) => current[key]?.id === id ? withoutKey(current, key) : current)
    },
    accepted: (_, { key }, id) => {
      setChanges((current) => current[key]?.id === id ? { ...current, [key]: { ...current[key], accepted: true } } : current)
      if (!starting && !logConfig) return queryClient.invalidateQueries({ queryKey: ["conversation-config", machine, sessionId] })
    },
    failed: (error, { key }, retry) => {
      hud.error(
        conversationErrorMessage(machine, `set ${key}`, error),
        conversationNeedsUpdate(error) ? undefined : retry, error,
      )
    },
  })
  function setConfigValue(key: string, value: string | boolean) {
    setConfig.mutate({ key, value })
  }
  useEffect(() => {
    const confirmed = parseConfigOptions(configRaw)
    setChanges((current) => {
      let next = current
      for (const option of confirmed) {
        const change = current[option.id]
        const value = configRole(option) === "permissions" ? parent.agentMode ?? option.value : option.value
        if (change?.accepted && change.value === value) next = withoutKey(next, option.id)
      }
      return next
    })
  }, [configRaw, parent.agentMode, changes])
  const configValues = Object.fromEntries(Object.entries(changes).map(([key, change]) => [key, change.value]))
  const pending = (key?: string) => Boolean(key && changes[key] && !changes[key].accepted)
  return { configError, snapshot, configValues, setConfigValue, pending, provisionalConfig, permissionsOption, modelOption, effortOption, extraOptions, roles }
}

type ChatConfig = ReturnType<typeof useChatConfig>
type SelectOption = Extract<ConfigOption, { type: "select" }>

const spacer = <span aria-hidden className="size-[15px]" />
const menuHeading = "px-[11px] pt-(--s2) pb-(--s1) text-(length:--fs-xs) font-semibold text-(--fg3)"
const menuSeparator = <div role="separator" className="mx-[11px] my-[5px] h-px bg-(--menu-sep)" />

function valueOf(config: ChatConfig, option: SelectOption): string {
  const value = config.configValues[option.id]
  return typeof value === "string" ? value : option.value
}

// "Bypass permissions" reads as "Bypass" in the row; the menu keeps the agent's words.
export function shortModeLabel(label: string): string {
  return label.replace(/\s+permissions$/i, "")
}

// The agents' own level words, with Xhigh spelled out.
export function levelLabel(label: string): string {
  return /^x-?high$/i.test(label) ? "Extra high" : label
}

function ModeIcon({ item, className }: { item?: { value: string; label: string; kind?: string }; className?: string }) {
  const Icon = !item ? Shield : dangerousMode(item) ? ShieldOff : item.kind === "plan" || /^plan$/i.test(item.value) ? ListChecks : item.kind === "auto_review" ? ShieldCheck : Shield
  return <Icon aria-hidden className={className} />
}

// Permissions: an icon and a short word. Full access is red with a broken shield, so it never relies on colour.
// It stays usable while the agent waits on you: that is when switching to bypass helps.
export function PermissionControl({ config, needsUpdate }: { config: ChatConfig; needsUpdate: boolean }) {
  const option = config.permissionsOption
  if (!option) return null
  const value = valueOf(config, option)
  const selected = option.items.find((item) => item.value === value)
  const danger = selected ? dangerousMode(selected) : false
  return (
    <Menu>
      <MenuTrigger
        render={
          <Button
            type="button"
            size="sm"
            variant="ghost"
            data-slot="permission-control"
            data-ui="composer.permissions"
            data-danger={danger}
            aria-label={`Permissions: ${selected?.label ?? value}`}
            disabled={needsUpdate}
            className="h-(--ctl) min-w-0 shrink border-0 bg-transparent px-0 text-(length:--t-meta) font-normal text-(--text2) data-[danger=true]:text-(--danger) data-popup-open:text-(--text)"
          >
            <Pending pending={config.pending(option.id)} className="min-w-0 truncate">{shortModeLabel(selected?.label ?? value)}</Pending>
          </Button>
        }
      />
      <MenuContent side="top" align="start" sideOffset={6} className="w-max">
        <p className={menuHeading}>Permissions</p>
        {option.items.map((item, index) => {
          const itemDanger = dangerousMode(item)
          return (
            <Fragment key={item.value}>
              {itemDanger && index > 0 && !dangerousMode(option.items[index - 1]!) && menuSeparator}
              <MenuItem
                role="menuitemradio"
                aria-checked={item.value === value}
                data-ui="composer.permissions-item"
                danger={itemDanger}
                icon={item.value === value ? <Check aria-hidden /> : spacer}
                disabled={!!item.disabledReason}
                onClick={() => item.value !== value && config.setConfigValue(option.id, item.value)}
              >
                {item.label}
              </MenuItem>
            </Fragment>
          )
        })}
      </MenuContent>
    </Menu>
  )
}

export type ContinueWith = {
  current: string
  agents: { id: string; label: string; disabled?: boolean; note?: string }[]
  onOpenChange: (open: boolean) => void
  onPick: (id: string) => void
}

const optionUsage = { fast: "composer.fast" } as const

// Model and effort: one button ("Opus 5.5 High"). It opens the effort slider with the model above it;
// the model opens the model list, which also holds the agent's other options and Continue with.
export function ModelEffortControl({ config, harness, needsUpdate, continueWith }: {
  config: ChatConfig
  harness?: string
  needsUpdate: boolean
  continueWith?: ContinueWith
}) {
  const navigate = useNavigate()
  const { configValues, setConfigValue, modelOption, effortOption, extraOptions, roles } = config
  const fast = extraOptions.find((option) => option.type === "boolean" && /fast/i.test(`${option.id} ${option.name}`))
  const fastOn = fast ? (configValues[fast.id] ?? fast.value) === true : false
  // Not locked while a change saves: values show at once, and the slider takes key presses in a row.
  const locked = needsUpdate
  const model = modelOption?.items.find((item) => item.value === valueOf(config, modelOption))
  const modelLabel = model ? model.label.replace(/\s*\(recommended\)$/i, "") : modelOption?.value
  const effortValue = effortOption ? valueOf(config, effortOption) : undefined
  const levels = effortOption?.items.filter((item) => item.value !== "default" && !item.disabledReason) ?? []
  const effortIndex = levels.findIndex((item) => item.value === effortValue)
  const effortItem = effortOption?.items.find((item) => item.value === effortValue)
  const effortLabel = effortItem ? levelLabel(effortItem.label) : effortValue
  const showEffort = !!effortOption && effortValue !== "default"
  const resettable = effortOption?.items.some((item) => item.value === "default") && effortValue !== "default"
  if (!modelOption && !effortOption && extraOptions.length === 0 && !continueWith) return null
  const title = needsUpdate ? "Model and effort are unavailable for this chat." : undefined
  const hasMenu = !!modelOption || extraOptions.length > 0 || !!continueWith || harness === "omp" || !!resettable

  return (
    <Popover>
      <PopoverTrigger
        render={
          <Button
            type="button"
            size="sm"
            variant="ghost"
            data-slot="model-effort"
            data-ui="composer.model-effort"
            aria-label={[modelLabel ?? harnessName(harness ?? "agent"), effortOption && `${effortLabel} effort`, fastOn && "Fast mode"].filter(Boolean).join(", ")}
            title={title}
            disabled={locked}
            className="h-(--ctl) min-w-0 shrink gap-5 border-0 bg-transparent px-0 text-(length:--t-meta) font-normal text-(--text2) data-popup-open:text-(--text)"
          >
            <Pending pending={config.pending(modelOption?.id) || config.pending(effortOption?.id) || config.pending(fast?.id)} className="flex min-w-0 items-center gap-5">
            {fastOn && <span>fast</span>}
            {/* Phones show the level alone; the popover names the model. */}
            <span className="min-w-0 truncate">{modelLabel ?? harnessName(harness ?? "agent")}</span>
            {showEffort && <span className="shrink-0">{effortLabel?.toLowerCase()}</span>}
            </Pending>
          </Button>
        }
      />
      <PopoverContent side="top" align="end" sideOffset={6} className="w-68 gap-(--s4)  bg-(--raised) p-(--s4) text-(length:--fs) text-(--fg) shadow-(--e-pop) ring-0">
        <div className="flex min-w-0 flex-col items-center">
            {effortOption && <span className="text-(length:--fs-lg) leading-tight font-semibold text-(--accent)">{effortLabel}</span>}
            {hasMenu && (
              <Menu onOpenChange={(open) => !open && continueWith?.onOpenChange(false)}>
                <MenuTrigger
                  render={
                    <Button type="button" size="sm" variant="ghost" data-ui="composer.model" disabled={locked} className="max-w-full min-w-0 gap-(--s1) px-(--s2) text-(--fg2) data-popup-open:bg-muted">
                      <span className="min-w-0 truncate">{modelLabel ?? "Options"}</span>
                      <ChevronRight aria-hidden className="size-3.5" />
                    </Button>
                  }
                />
                <MenuContent side="top" align="center" sideOffset={6} className="max-h-[min(var(--available-height),28rem)] w-max min-w-56">
                  {roles.length > 0 && modelOption && (
                    <>
                      <p className={menuHeading}>Roles</p>
                      {roles.map((role) => (
                        <MenuItem
                          key={role.id}
                          icon={spacer}
                          onClick={() => {
                            setConfigValue(modelOption.id, role.selector)
                            if (role.level && effortOption?.items.some((item) => item.value === role.level && !item.disabledReason)) setConfigValue(effortOption.id, role.level)
                          }}
                        >
                          {role.name}
                          <span className="ms-auto ps-(--s4) text-(--fg3)">{[modelOption.items.find((item) => item.value === role.selector)?.label ?? role.selector, role.level].filter(Boolean).join(" · ")}</span>
                        </MenuItem>
                      ))}
                      {menuSeparator}
                    </>
                  )}
                  {modelOption && (
                    <>
                      <p className={menuHeading}>Model</p>
                      {modelOption.items.map((item) => (
                        <MenuItem
                          key={item.value}
                          role="menuitemradio"
                          aria-checked={item === model}
                          data-ui="composer.model-item"
                          icon={item === model ? <Check aria-hidden /> : spacer}
                          disabled={!!item.disabledReason}
                          onClick={() => item !== model && setConfigValue(modelOption.id, item.value)}
                        >
                          {item.label}{item.disabledReason && <span className="text-(--fg2)"> · {item.disabledReason}</span>}
                        </MenuItem>
                      ))}
                    </>
                  )}
                  {resettable && (
                    <>
                      {modelOption && menuSeparator}
                      <MenuItem icon={<RotateCcw aria-hidden />} data-ui="composer.effort-default" disabled={locked} onClick={() => setConfigValue(effortOption!.id, "default")}>Default effort</MenuItem>
                    </>
                  )}
                  {extraOptions.map((option, index) => {
                    const current = configValues[option.id] ?? option.value
                    return (
                      <Fragment key={option.id}>
                        {(modelOption || index > 0) && menuSeparator}
                        {option.type === "boolean" ? (
                          <MenuItem
                            role="menuitemcheckbox"
                            data-ui={option === fast ? optionUsage.fast : undefined}
                            aria-checked={current === true}
                            closeOnClick={false}
                            icon={current === true ? <Check aria-hidden /> : spacer}
                            onClick={() => setConfigValue(option.id, current !== true)}
                          >
                            {option.name}
                          </MenuItem>
                        ) : (
                          <>
                            <p className={menuHeading}>{option.name}</p>
                            {option.items.map((item) => (
                              <MenuItem
                                key={item.value}
                                role="menuitemradio"
                                aria-checked={current === item.value}
                                icon={current === item.value ? <Check aria-hidden /> : spacer}
                                onClick={() => current !== item.value && setConfigValue(option.id, item.value)}
                              >
                                {item.label}
                              </MenuItem>
                            ))}
                          </>
                        )}
                      </Fragment>
                    )
                  })}
                  {harness === "omp" && (
                    <>
                      {menuSeparator}
                      <MenuItem icon={spacer} onClick={() => void navigate({ to: "/settings/$pane", params: { pane: "omp" } })}>Oh My Pi settings…</MenuItem>
                    </>
                  )}
                  {continueWith && (
                    <>
                      {menuSeparator}
                      <DropdownMenuSub onOpenChange={continueWith.onOpenChange}>
                        <DropdownMenuSubTrigger data-ui="composer.continue-with" className={cn(menuRow, "data-open:bg-(--accent-fill) data-open:text-(--accent-fg) data-popup-open:bg-(--accent-fill) data-popup-open:text-(--accent-fg)")}>
                          {spacer}<span className="min-w-0 flex-1 truncate">Continue with</span>
                        </DropdownMenuSubTrigger>
                        <DropdownMenuSubContent className={menuSurface}>
                          {continueWith.agents.map((agent) => (
                            <MenuItem
                              key={agent.id}
                              role="menuitemradio"
                              aria-checked={agent.id === continueWith.current}
                              data-ui="composer.continue-with-item"
                              icon={agent.id === continueWith.current ? <Check aria-hidden /> : spacer}
                              disabled={agent.id === continueWith.current || agent.disabled}
                              onClick={() => continueWith.onPick(agent.id)}
                            >
                              {agent.label}{agent.note && <span className="text-(--fg2)"> · {agent.note}</span>}
                            </MenuItem>
                          ))}
                        </DropdownMenuSubContent>
                      </DropdownMenuSub>
                    </>
                  )}
                </MenuContent>
              </Menu>
            )}
        </div>
        {effortOption && levels.length > 1 && (
          <LevelSlider
            label={effortOption.name}
            levels={levels.map((item) => levelLabel(item.label))}
            value={effortIndex}
            disabled={locked}
            onChange={(index) => setConfigValue(effortOption.id, levels[index]!.value)}
          />
        )}
      </PopoverContent>
    </Popover>
  )
}

function withoutKey<T>(values: Record<string, T>, key: string): Record<string, T> {
  const rest = { ...values }
  delete rest[key]
  return rest
}
