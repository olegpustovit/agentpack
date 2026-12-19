// @vitest-environment node

import { describe, expect, it } from "vitest"
import { issueStatus, pendingIssue, resolutionError, type DiagnosticIssue } from "./diagnostics-model"

describe("diagnostic issue state", () => {
  it("shows regression only while an issue is open", () => {
    expect(issueStatus({ status: "open", regressed: true })).toBe("Regressed")
    expect(issueStatus({ status: "open", regressed: false })).toBe("Open")
    expect(issueStatus({ status: "resolved", regressed: true })).toBe("Resolved")
    expect(issueStatus({ status: "ignored", regressed: false })).toBe("Ignored")
  })

  it("shows the requested status without overwriting the confirmed issue", () => {
    const confirmed: DiagnosticIssue = { fingerprint: "id", title: "A failure", kind: "test", status: "open", regressed: true, count: 1, first_seen: "", last_seen: "", counts: [] }
    const optimistic = pendingIssue(confirmed, { action: "resolve", version: "v0.14.2", note: "Fixed" })
    expect(optimistic).toMatchObject({ status: "resolved", regressed: false, resolved_version: "v0.14.2", note: "Fixed" })
    expect(confirmed).toMatchObject({ status: "open", regressed: true })
    expect(pendingIssue(optimistic, { action: "reopen" })).toMatchObject({ status: "open", resolved_version: undefined, note: undefined })
  })

  it("requires a fix version and permits the development builds accepted by the recorder", () => {
    expect(resolutionError(" \n ")).toBe("Enter the version containing the fix.")
    expect(resolutionError("v0.14.2")).toBe("")
    expect(resolutionError("development")).toBe("")
  })
})
