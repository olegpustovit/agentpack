// @vitest-environment node
import { spawnSync } from "node:child_process"
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import { expect, test } from "vitest"

test("switches to a complete bundle and keeps the previous build", async () => {
  const root = await mkdtemp(join(tmpdir(), "ap-ui-"))
  try {
    const dist = join(root, "dist")
    const output = join(root, "output")
    const pointer = join(output, "ui.current")
    await mkdir(dist)
    const script = fileURLToPath(new URL("bundle.ts", import.meta.url))
    const build = () => spawnSync("bun", [script, dist, output, "--activate"])

    await writeFile(join(dist, "index.html"), "first")
    expect(build().status).toBe(0)
    const first = (await readFile(pointer, "utf8")).trim()

    await rm(join(dist, "index.html"))
    expect(build().status).toBe(1)
    expect(await readFile(pointer, "utf8")).toBe(first + "\n")

    await writeFile(join(dist, "index.html"), "second")
    expect(build().status).toBe(0)
    const second = (await readFile(pointer, "utf8")).trim()
    expect(second).toMatch(/^[a-f0-9]{64}$/)
    expect(second).not.toBe(first)
    expect(await readFile(join(output, "ui", first, "index.html"), "utf8")).toBe("first")
    expect(await readFile(join(output, "ui", second, "index.html"), "utf8")).toBe("second")
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})
