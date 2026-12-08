// All seven CLIs and every limit state, shared by usage specs, captures and the demo layer.
export function usageReport(from: number, to: number, now = Date.now()) {
  const projects = ["agentpack", "artifacts", "deck"]
  // harness, share of the work, USD per million output tokens (-1: reports no cost)
  const agents: [string, number, number][] = [["claude", 10, 25], ["codex", 6, -1], ["cursor", 3, -1], ["grok", 1.4, 6], ["opencode", 1, 4], ["omp", 0.7, -1], ["agy", 0.5, -1]]
  const hourly = []
  for (let hour = Math.ceil(from / 3600) * 3600; hour < Math.min(to, now / 1000); hour += 3600) {
    const at = new Date(hour * 1000)
    if (at.getHours() < 9) continue
    const day = [0.4, 0.8, 1, 0.7, 1.3, 0.9, 0.35][at.getDay()]!
    for (const [i, [harness, weight, price]] of agents.entries()) {
      const noise = Math.abs(Math.sin(hour / 3600 * (i + 2) * 12.9898))
      if (noise < 0.45) continue
      const output = Math.round(weight * day * noise * 2600)
      hourly.push({
        hour, node_id: "gateway", harness, folder_id: projects[(at.getDate() + i * (at.getHours() > 17 ? 2 : 0)) % 3]!, model: "",
        turns: 3, sessions: 1, input_tokens: output * 3, output_tokens: output, cache_read_tokens: 0, cache_write_tokens: 0,
        cost_micros: price < 0 ? -1 : output * price, agent_ms: 0,
      })
    }
  }
  return { hourly, sessions: projects.map((name) => ({ node_id: "gateway", folder_id: name, directory: "/work/" + name })), samples: [] }
}

// Two windows, running out, used up, fresh, about to reset, signed out and none reported.
export function limitSnapshots(now = Date.now()) {
  const win = (id: string, label: string, left: number, resetHours: number, hours: number) =>
    ({ id, label, remaining_percent: left, used_percent: 100 - left, reset_at: new Date(now + resetHours * 3_600_000).toISOString(), duration_seconds: hours * 3600 })
  const seen = new Date(now).toISOString()
  const one = (harness: string, ...windows: ReturnType<typeof win>[]) => ({ harness, state: "available", observed_at: seen, windows })
  const none = (harness: string, state: string, error: string) => ({ harness, state, observed_at: seen, error, windows: [] })
  return [
    one("claude", win("five_hour", "5-hour", 38, 2.3, 5), win("seven_day", "Weekly", 71, 76, 168), win("seven_day_opus", "Weekly Opus", 55, 76, 168)),
    one("codex", win("primary", "5-hour", 12, 3.1, 5), win("secondary", "Weekly", 46, 51, 168)),
    one("cursor", win("plan", "Monthly", 0, 290, 720)),
    none("grok", "error", "authentication required"),
    one("agy", win("gemini-5h", "Gemini 5-hour", 100, 4.9, 5), win("claude-5h", "Claude 5-hour", 91, 0.2, 5)),
    none("opencode", "unsupported", "no limits reported"),
    none("omp", "unsupported", "no limits reported"),
  ]
}
