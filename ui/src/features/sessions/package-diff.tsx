import { plural } from "@/lib/format"
import type { PackageDiff } from "./package-mutations"

const signs = { add: "+", update: "~", remove: "−" } as const
const actions = { add: "Add", update: "Update", remove: "Remove" } as const

export function DiffList({ diff }: { diff: PackageDiff }) {
  const changes = (["add", "update", "remove"] as const).flatMap((kind) => diff[kind].map((module) => ({ kind, module })))
  if (changes.length === 0) return <p className="text-(length:--fs-sm)">No package changes</p>
  return (
    <>
      <p className="text-(length:--fs-sm) text-(--fg2)">{plural(changes.length, "change")}</p>
      <ul aria-label="Package changes" className="flex flex-col gap-(--s1) text-(length:--fs-sm)">
        {changes.map((change) => (
          <li key={`${change.kind}\0${change.module}`}>
            <span aria-hidden className="inline-block w-4">
              {signs[change.kind]}
            </span>
            {`${actions[change.kind]} ${change.module}`}
          </li>
        ))}
      </ul>
    </>
  )
}
