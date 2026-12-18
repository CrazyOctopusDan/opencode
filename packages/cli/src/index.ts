#!/usr/bin/env bun

import { prepare } from "./portable"

declare const OPENCODE_CHANNEL: string

if (process.platform === "win32" && typeof OPENCODE_CHANNEL === "string" && OPENCODE_CHANNEL !== "local") {
  try {
    prepare(process.execPath, process.env)
  } catch (cause) {
    console.error("Cannot initialize OpenCode storage.", cause instanceof Error ? cause.message : String(cause))
    process.exit(1)
  }
}

// Bun splitting can evaluate shared Global modules before a static side-effect import.
await import("./main")
