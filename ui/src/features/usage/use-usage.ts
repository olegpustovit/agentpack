import { useQuery } from "@tanstack/react-query"
import { getRouteApi } from "@tanstack/react-router"
import { useNow } from "@/lib/use-now"
import { bucketOf, rangeOf, windowOf } from "./model"
import { usageQuery } from "./queries"

const route = getRouteApi("/_app/system")

export function useUsage() {
  const range = rangeOf(route.useSearch().range)
  const win = windowOf(range, 0, useNow(false))
  const query = useQuery(usageQuery(win.starts[0]!, win.end))
  return { range, win, query, rows: (query.data?.hourly ?? []).filter((row) => bucketOf(win, row.hour * 1000) >= 0) }
}
