export * as Relocations from "./relocations.js"

import { Schema } from "effect"
import { lstatSync, readFileSync } from "node:fs"
import { win32 } from "node:path"

const folder = Schema.String.check(Schema.isPattern(/^[a-z]:[\\/](?:[^\\/:]+[\\/])*opencode$/i))
const decode = Schema.decodeUnknownSync(
  Schema.fromJsonString(
    Schema.Struct({
      version: Schema.Literal(1),
      id: Schema.String.check(Schema.isPattern(/^[0-9a-f]{32}$/)),
      roots: Schema.Array(Schema.Struct({ data: folder, state: folder, tmp: Schema.optional(folder) })),
    }),
  ),
)
const uuid = Schema.is(Schema.String.check(Schema.isUUID(4)))

/** A stopped Windows migration writes the map into the new profile. Never take destinations from it. */
export function read(state: string, data?: string) {
  if (process.platform !== "win32") return
  const root = win32.dirname(win32.dirname(state))
  if (win32.relative(win32.join(root, "state", "opencode"), state)) return
  if (data && win32.relative(win32.join(root, "share", "opencode"), data)) return
  const file = win32.join(state, "relocations.json")
  const stat = lstatSync(file, { throwIfNoEntry: false })
  if (!stat) return
  if (!stat.isFile()) throw new Error("Invalid storage relocation map")
  return parse(root, readFileSync(win32.join(root, ".opencode-id"), "utf8").trim(), readFileSync(file, "utf8"))
}

export function parse(root: string, id: string, json: string) {
  const record = decode(json)
  if (record.id !== id) throw new Error("Storage relocation identity mismatch")
  const paths = record.roots.flatMap((old) => [
    { from: old.data, to: "share", owned: ["scratch", "plan", "blobs", "artifacts", "shell", "tool-output", "files"] },
    { from: old.state, to: "state", owned: ["prompt-media"] },
    ...(old.tmp ? [{ from: old.tmp, to: "tmp", owned: ["uploads", "images", "videos"] }] : []),
  ])
  if (paths.some((path) => path.from.split(/[\\/]/).includes("..")))
    throw new Error("Invalid storage relocation source")
  const resolve = (file: string) => {
    if (!/^[a-z]:[\\/]/i.test(file) || file.slice(2).includes(":") || file.split(/[\\/]/).includes("..")) return file
    for (const path of paths) {
      const relative = win32.relative(path.from, file)
      const parts = relative.split("\\")
      if (!path.owned.includes(parts[0]?.toLowerCase() ?? "")) continue
      if (parts[0]?.toLowerCase() === "scratch" && !uuid(parts[1])) continue
      return win32.join(root, path.to, "opencode", relative)
    }
    return file
  }
  return { id, resolve }
}
