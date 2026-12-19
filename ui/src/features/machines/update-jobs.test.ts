// @vitest-environment node

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { QueryClient } from "@tanstack/react-query"
import * as gateway from "@/lib/api"
import {
  getUpdateJob,
  isUpdateJobActive,
  resetUpdateJobsForTest,
  startUpdateJob,
  syncUpdateJob,
  UPDATE_DEADLINE_MS,
  updateJobLabel,
} from "./update-jobs"

describe("update-jobs", () => {
  beforeEach(() => {
    vi.useFakeTimers()
    resetUpdateJobsForTest()
  })
  afterEach(() => {
    resetUpdateJobsForTest()
    vi.useRealTimers()
    vi.restoreAllMocks()
  })

  it("starts before the POST is accepted and verifies only the exact requested version", async () => {
    const queryClient = new QueryClient()
    let accept = (_response: { version: string }) => {}
    const response = new Promise<{ version: string }>((resolve) => { accept = resolve })
    const request = vi.spyOn(gateway, "api").mockReturnValue(response)
    const input = { machineId: "n2", machineName: "birch", targetVersion: "0.15.0" }
    const job = startUpdateJob(queryClient, input)
    expect(getUpdateJob("n2")?.phase).toBe("requested")
    expect(isUpdateJobActive(getUpdateJob("n2"))).toBe(true)
    expect(updateJobLabel(getUpdateJob("n2")!)).toBe("Downloading")
    await startUpdateJob(queryClient, input)
    expect(request).toHaveBeenCalledTimes(1)
    accept({ version: "0.15.0" })
    await job

    syncUpdateJob("n2", { status: { state: "running", error: "" }, version: "0.14.0" })
    expect(updateJobLabel(getUpdateJob("n2")!)).toBe("Downloading")

    syncUpdateJob("n2", { status: { state: "running", error: "", phase: "downloading" } })
    expect(updateJobLabel(getUpdateJob("n2")!)).toBe("Downloading")

    syncUpdateJob("n2", { status: { state: "idle", error: "", phase: "restarting" }, version: "0.14.1" })
    expect(updateJobLabel(getUpdateJob("n2")!)).toBe("Restarting")

    syncUpdateJob("n2", { pollError: true, version: "0.14.0" })
    expect(updateJobLabel(getUpdateJob("n2")!)).toBe("Reconnecting")

    syncUpdateJob("n2", { status: { state: "idle", error: "" }, version: "v0.15.0+abc" })
    expect(getUpdateJob("n2")?.phase).toBe("verified")
    expect(updateJobLabel(getUpdateJob("n2")!)).toBe("Verified v0.15.0+abc")
    expect(isUpdateJobActive(getUpdateJob("n2"))).toBe(false)

  })

  it("marks timed_out after the deadline and supports failed status", async () => {
    vi.spyOn(gateway, "api").mockResolvedValue({ version: "0.15.0" })
    const queryClient = new QueryClient()
    vi.spyOn(queryClient, "fetchQuery").mockRejectedValue(new Error("offline"))
    await startUpdateJob(queryClient, { machineId: "n2", machineName: "birch", targetVersion: "0.15.0" })
    vi.advanceTimersByTime(UPDATE_DEADLINE_MS)
    expect(getUpdateJob("n2")?.phase).toBe("timed_out")
    expect(updateJobLabel(getUpdateJob("n2")!)).toBe("Timed out")

    await startUpdateJob(queryClient, { machineId: "n3", machineName: "cedar", targetVersion: "0.15.0" })
    syncUpdateJob("n3", { status: { state: "failed", error: "checksum mismatch" } })
    expect(getUpdateJob("n3")).toMatchObject({ phase: "failed", error: "checksum mismatch" })
  })
})
