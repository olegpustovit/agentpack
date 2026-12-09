import { isCancelledError, MutationCache, QueryCache, QueryClient, type DataTag, type QueryKey } from "@tanstack/react-query"
import { ApiError } from "./api"
import { reportError } from "./telemetry"

export function createQueryClient() {
  return new QueryClient({
    // A queryFn or mutation that throws never reaches the render error boundary; reportError skips expected failures.
    queryCache: new QueryCache({ onError: (error) => isCancelledError(error) || reportError(error) }),
    mutationCache: new MutationCache({ onError: (error) => reportError(error) }),
    defaultOptions: {
      queries: {
        staleTime: 30 * 1000,
        gcTime: 60 * 60 * 1000,
        refetchOnWindowFocus: true,
        retry: (count, error) => !(error instanceof ApiError && error.status < 500) && count < 2,
        // Browser tests assert what happens after retries, and backoff would be most of their runtime.
        retryDelay: navigator.webdriver ? 0 : undefined,
      },
    },
  })
}

// Roll back only while the cache still holds this intent's result.
export function patchQuery<T>(client: QueryClient, queryKey: DataTag<QueryKey, T, unknown>, patch: (current: T) => T) {
  void client.cancelQueries({ queryKey })
  const previous = client.getQueryData<T>(queryKey)
  if (previous === undefined) return
  const optimistic = client.setQueryData<T>(queryKey, patch(previous))
  return () => {
    if (client.getQueryData(queryKey) === optimistic) client.setQueryData<T>(queryKey, previous)
    else void client.invalidateQueries({ queryKey })
  }
}
