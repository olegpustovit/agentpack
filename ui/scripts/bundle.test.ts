import { expect, test } from "bun:test"
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"

test("switches to a complete bundle and keeps the previous build", async () => {
  const root = await mkdtemp(join(tmpdir(), "ap-ui-"))
  try {
    const dist = join(root, "dist")
    const output = join(root, "output")
    const pointer = join(output, "ui.current")
    await mkdir(dist)
    const build = () => Bun.spawnSync([
      process.execPath, join(import.meta.dir, "bundle.ts"), dist, output, "--activate",
    ])

    await writeFile(join(dist, "index.html"), "first")
    expect(build().exitCode).toBe(0)
    const first = (await readFile(pointer, "utf8")).trim()

    await rm(join(dist, "index.html"))
    expect(build().exitCode).not.toBe(0)
    expect(await readFile(pointer, "utf8")).toBe(first + "\n")

    await writeFile(join(dist, "index.html"), "second")
    expect(build().exitCode).toBe(0)
    const second = (await readFile(pointer, "utf8")).trim()
    expect(second).toMatch(/^[a-f0-9]{64}$/)
    expect(second).not.toBe(first)
    expect(await readFile(join(output, "ui", first, "index.html"), "utf8")).toBe("first")
    expect(await readFile(join(output, "ui", second, "index.html"), "utf8")).toBe("second")
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})
