#!/usr/bin/env bun

import { prepare } from "./portable"

declare const OPENCODE_CHANNEL: string

if (process.platform === "win32" && typeof OPENCODE_CHANNEL === "string" && OPENCODE_CHANNEL !== "local") {
  try {
    // Configuration must finish before loading Global or creating a default database/log.
    if (process.argv[2] === "storage") {
      const { configure } = await import("./portable-command")
      console.log(configure(process.execPath, process.env, process.argv.slice(3)))
      process.exit(0)
    }
    prepare(process.execPath, process.env)
  } catch (cause) {
    console.error("Cannot initialize OpenCode storage.", cause instanceof Error ? cause.message : String(cause))
    process.exit(1)
  }
}

// Bun splitting can evaluate shared Global modules before a static side-effect import.
await import("./main")
