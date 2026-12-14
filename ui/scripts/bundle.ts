import { createHash, randomUUID } from "node:crypto"
import { mkdir, mkdtemp, readdir, readFile, rename, rm, writeFile } from "node:fs/promises"
import { dirname, join, relative, resolve, sep } from "node:path"
import { gzipSync } from "node:zlib"

const [, , source, output, option] = process.argv
if (!source || !output || (option && option !== "--activate")) {
  throw new Error("usage: bun ui/scripts/bundle.ts <vite-dist> <output-root> [--activate]")
}

const dist = resolve(source)
const bundles = resolve(output, "ui")
await readFile(join(dist, "index.html"))
const entries = await readdir(dist, { recursive: true, withFileTypes: true })
const names = entries.filter(entry => entry.isFile())
  .map(entry => relative(dist, join(entry.parentPath, entry.name)).split(sep).join("/"))
  .filter(name => !/\.map(?:\.gz)?$/.test(name) && !/^assets\/.*\.(js|css|svg)\.gz$/.test(name))
  .sort()

await mkdir(bundles, { recursive: true })
const staging = await mkdtemp(join(dirname(bundles), ".ui-"))
const hash = createHash("sha256")
try {
  for (const name of names) {
    const body = await readFile(join(dist, name))
    const destination = join(staging, name)
    await mkdir(dirname(destination), { recursive: true })
    await writeAsset(name, body)
    if (/^assets\/.*\.(js|css|svg)$/.test(name)) {
      await writeAsset(name + ".gz", gzipSync(body, { level: 9 }))
    }
  }
  const digest = hash.digest("hex")
  try {
    await rename(staging, join(bundles, digest))
  } catch (error) {
    if (!(error instanceof Error) || !("code" in error) || !["ENOTEMPTY", "EEXIST"].includes(String(error.code))) throw error
  }
  if (option === "--activate") {
    const pointer = resolve(output, ".ui.current-" + randomUUID())
    try {
      await writeFile(pointer, digest + "\n", { flag: "wx" })
      await rename(pointer, resolve(output, "ui.current"))
    } finally {
      await rm(pointer, { force: true })
    }
  }
  console.log("ui/" + digest)
} finally {
  await rm(staging, { recursive: true, force: true })
}

async function writeAsset(name: string, body: Uint8Array) {
  hash.update(name).update("\0").update(String(body.byteLength)).update("\0").update(body)
  await writeFile(join(staging, name), body)
}
