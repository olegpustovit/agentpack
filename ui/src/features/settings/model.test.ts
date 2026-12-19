// @vitest-environment node

import { describe, expect, it } from "vitest"
import { allowListLabel, publicProbeResult, replicationStatus, sharingLabel } from "./model"

const online = { id: "n2", name: "oracle-vm", online: true }
const offline = { id: "n3", name: "lab-pi", online: false }

describe("settings labels", () => {
  it("describes sharing state", () => {
    expect(sharingLabel(true)).toBe("Enabled for allowed Tailscale identities")
    expect(sharingLabel(false)).toBe("Disabled. Local CLI sessions still work.")
  })

  it("lists the allow list or says there is none", () => {
    expect(allowListLabel(["tag:agents", "n2"])).toBe("tag:agents, n2")
    expect(allowListLabel([])).toBe("No additional machines or tags")
    expect(allowListLabel(null)).toBe("No additional machines or tags")
  })
})

describe("publicProbeResult", () => {
  it("keeps the failed check even when the gateway also reports its unchanged status", () => {
    const check = { check: "reachable", ok: false, detail: "No HTTPS response" }
    const status = { enabled: false }
    const result = publicProbeResult([check, { public: status }].map((line) => JSON.stringify(line)).join("\n"), "check")
    expect(result).toMatchObject({ checks: [check], status, failure: "Couldn’t verify HTTPS for this address." })
  })

  it("requires a verified origin for check-only requests", () => {
    const origin = "https://agentpack.example.com"
    expect(publicProbeResult(JSON.stringify({ verified_origin: origin }), "check")).toMatchObject({ verifiedOrigin: origin, failure: undefined })
    expect(publicProbeResult('{"public":{"enabled":false}}', "check").failure).toBeTruthy()
  })
})

describe("replicationStatus", () => {
  it("reports mesh approval and reachability for enrolled peers", () => {
    expect(replicationStatus(online, { node: "n2", mesh: true })).toBe("Enrolled · online")
    expect(replicationStatus(offline, { node: "n3", mesh: false })).toBe("Needs mesh approval · offline")
  })

  it("says what an unenrolled peer needs", () => {
    expect(replicationStatus(online, undefined)).toBe("Not enrolled")
    expect(replicationStatus(offline, undefined)).toBe("Offline · enrollment unavailable")
  })
})
