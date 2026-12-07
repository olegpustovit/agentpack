// Prototype build: one JS file and one CSS file, for tools/inline.mjs.
import path from "node:path"
import { defineConfig, mergeConfig } from "vite"
import base from "./vite.config"

const stubs = path.resolve(import.meta.dirname, "src/demo-stubs.ts")

export default mergeConfig(base, defineConfig({
  base: "./",
  resolve: { alias: { "node:fs": stubs, "@playwright/test": stubs } },
  build: {
    outDir: "dist-demo",
    sourcemap: false,
    copyPublicDir: false,
    modulePreload: false,
    cssCodeSplit: false,
    assetsInlineLimit: 100_000_000,
    rolldownOptions: { output: { codeSplitting: false } },
  },
}))
