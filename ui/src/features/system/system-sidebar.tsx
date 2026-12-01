import { Link, useMatchRoute } from "@tanstack/react-router"
import { ChartColumn, Gauge, Network, type LucideIcon } from "lucide-react"
import { GroupHeader, SourceList, SourceRow } from "@/components/kit/list"
import { sections, useBadges } from "@/features/settings/sections"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { cn } from "@/lib/utils"

const settingsDataUi = {
  general: "settings.nav-general",
  connections: "settings.nav-vault",
  notifications: "settings.nav-notifications",
} as const

// Six rows: what the mesh used, what is left, the machines, then the three settings people open.
// On a desktop they are a rail of icons with the label under each; phones keep the full-width list.
export function SystemSidebar() {
  const rail = !useIsPhone()
  const matchRoute = useMatchRoute()
  const underUsage = Boolean(matchRoute({ to: "/usage" }))
  const badges = useBadges()
  const current = sections.find((item) => matchRoute({ to: "/settings/$pane", params: { pane: item.id } }))

  // A flex column shrinks its rows once they overflow; these keep their height.
  const row = rail ? "h-auto shrink-0 flex-col justify-center gap-(--s1) px-(--s1) py-(--s3) text-center" : "shrink-0"
  const label = (Icon: LucideIcon, text: string, badge?: string) => rail
    ? (
      <>
        <span className="relative">
          <Icon aria-hidden className="size-5 opacity-80" strokeWidth={1.75} />
          {badge && <span aria-hidden className="absolute -top-0.5 -right-1 size-2 rounded-full bg-(--warn) ring-2 ring-(--canvas)" />}
        </span>
        <span className="w-full truncate text-(length:--fs-xs) leading-tight">{text}</span>
      </>
    )
    : (
      <>
        <Icon aria-hidden className="size-(--fs) shrink-0 opacity-70" />
        <span className="min-w-0 truncate">{text}</span>
        {badge && (
          <span className="ml-auto flex shrink-0 items-center gap-(--s2) text-(length:--fs-sm) opacity-70">
            <span aria-hidden className="size-1.5 rounded-full bg-(--warn)" />
            {badge}
          </span>
        )}
      </>
    )

  return (
    <SourceList aria-label="System" className={rail ? "h-full w-20 shrink-0 gap-(--s1) pt-(--s3)" : "h-full pt-(--s3) max-[760px]:w-full"}>
      {/* Only the Usage page's own search carries over. */}
      <SourceRow className={row} data-ui="settings.usage" render={<Link to="/usage" search={underUsage ? true : {}} />} selected={underUsage}>
        {label(ChartColumn, "Usage")}
      </SourceRow>
      <SourceRow className={row} data-ui="settings.limits" render={<Link to="/usage/limits" />} selected={Boolean(matchRoute({ to: "/usage/limits" }))}>
        {label(Gauge, "Limits")}
      </SourceRow>
      <SourceRow className={row} data-ui="settings.topology" render={<Link to="/machines/topology" />} selected={Boolean(matchRoute({ to: "/machines", fuzzy: true }))}>
        {label(Network, "Topology")}
      </SourceRow>
      <div role="group" aria-label="Settings" className={cn("flex shrink-0 flex-col", rail ? "gap-(--s1)" : "mt-(--s3)")}>
        {rail ? <div aria-hidden className="mx-auto my-(--s3) h-px w-8 bg-(--line)" /> : <GroupHeader>Settings</GroupHeader>}
        {sections.filter((item) => !item.parent).map((item) => (
          <SourceRow
            key={item.id}
            className={row}
            data-ui={settingsDataUi[item.id as keyof typeof settingsDataUi]}
            render={<Link to="/settings/$pane" params={{ pane: item.id }} />}
            selected={(current?.parent ?? current?.id) === item.id}
            aria-label={rail && badges[item.id] ? `${item.label}, ${badges[item.id]}` : undefined}
          >
            {label(item.icon, item.label, badges[item.id])}
          </SourceRow>
        ))}
      </div>
    </SourceList>
  )
}
