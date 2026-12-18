import fs from "node:fs"
import path from "node:path"
import { randomUUID } from "node:crypto"

// Keep this module independent of Global and the runtime. They cache paths during module evaluation.
const folders = {
  RUNE_DIRS_ROOT: "desktop",
  XDG_STATE_HOME: "state",
  XDG_CONFIG_HOME: "config",
  XDG_DATA_HOME: "share",
  XDG_CACHE_HOME: "cache",
  TEMP: "tmp",
  TMP: "tmp",
  TMPDIR: "tmp",
}
const overrides = ["OPENCODE_DB", "OPENCODE_CONFIG_DIR", "OPENCODE_CONFIG", "OPENCODE_TEST_HOME"]
const reserved = new Set(["OPENCODE_PORTABLE_HOME", "OPENCODE_PORTABLE_ROOT", "LOCALAPPDATA", "OPENCODE_MOVE_REQUEST"])
const managed = new Set([...Object.keys(folders), ...overrides])

// Both the spawning CLI and the background server merge service.json's env.
export function serviceEnv(env: Record<string, string>, root: string | undefined) {
  if (root) checkOverrides(env, root)
  return Object.fromEntries(
    Object.entries(env).filter(([name]) => {
      const key = name.toUpperCase()
      return key !== "XDG_STATE_HOME" && !reserved.has(key) && !(root && managed.has(key))
    }),
  )
}

// Do not make a previously selected database or configuration silently disappear after upgrading.
function checkOverrides(env: NodeJS.ProcessEnv, root: string) {
  const data = path.join(root, "share", "opencode")
  const config = path.join(root, "config", "opencode")
  for (const [name, value] of Object.entries(env)) {
    const key = name.toUpperCase()
    if (!value || !overrides.includes(key) || key === "OPENCODE_TEST_HOME") continue
    const db = key === "OPENCODE_DB"
    if (db && value === ":memory:") continue
    const file = db ? path.resolve(data, value) : path.resolve(value)
    if (key !== "OPENCODE_CONFIG" && path.relative(db ? path.join(data, "opencode.db") : config, file) === "") continue
    const stat = fs.statSync(file, { throwIfNoEntry: false })
    if (!stat) continue
    if (db && !stat.size) continue
    if (key === "OPENCODE_CONFIG_DIR" && !fs.readdirSync(file).length) continue
    throw new Error(
      `${key} points to existing data. Back it up and merge it before removing the override from the environment or service.json.`,
    )
  }
}

function exists(file: string) {
  const stat = fs.lstatSync(file, { throwIfNoEntry: false })
  if (stat?.isSymbolicLink()) throw new Error(`Linked storage path: ${file}`)
  return !!stat
}

function directory(file: string, create: boolean) {
  if (
    !path.isAbsolute(file) ||
    file.split(/[\\/]/).includes("..") ||
    (process.platform === "win32" && !/^[a-z]:[\\/]/i.test(file))
  ) {
    throw new Error("Storage requires an absolute local path")
  }
  if (!exists(file) && create) fs.mkdirSync(file)
  if (!fs.statSync(file).isDirectory() || path.relative(file, fs.realpathSync.native(file)) !== "") {
    throw new Error(`Invalid or redirected storage directory: ${file}`)
  }
}

function lock(root: string, handles: number[]) {
  const file = path.join(root, "use.lock")
  // Numeric descriptors stay open until process termination. The Windows migration helper opens
  // this same file with share_mode(0), excluding all live CLI/sidecar handles in either order.
  try {
    exists(file)
    handles.push(fs.openSync(file, "a+"))
  } catch (cause) {
    throw new Error("Cannot lock storage. Wait for data migration to finish or check write access.", { cause })
  }
}

function target(file: string) {
  const value: unknown = JSON.parse(fs.readFileSync(file, "utf8"))
  if (
    !value ||
    typeof value !== "object" ||
    !("version" in value) ||
    value.version !== 1 ||
    !("root" in value) ||
    typeof value.root !== "string" ||
    !("id" in value) ||
    typeof value.id !== "string" ||
    !/^[0-9a-f]{32}$/.test(value.id)
  ) {
    throw new Error("Invalid storage location.json")
  }
  return { root: value.root, id: value.id }
}

export function prepare(executable: string, env: NodeJS.ProcessEnv, handles: number[] = []) {
  const local = env.LOCALAPPDATA && path.join(env.LOCALAPPDATA, "OpenCode-Sapphire")
  const dir = path.dirname(executable)
  const zip = path.join(dir, "data")
  const home = env.OPENCODE_PORTABLE_HOME ?? (exists(zip) || exists(path.join(dir, "opencode-portable")) ? zip : local)
  if (!home) throw new Error("Cannot determine storage control directory")
  const installed = !!local && path.relative(local, home) === ""
  directory(home, installed)
  lock(home, handles)
  const pointer = path.join(home, "location.json")
  const location = exists(pointer) ? target(pointer) : undefined
  if (!location && (exists(path.join(home, "location.required")) || exists(path.join(home, ".opencode-id")))) {
    throw new Error("Missing storage location.json. Restore the original storage control directory.")
  }
  if (!location && installed) {
    delete env.OPENCODE_PORTABLE_ROOT
    return
  }
  const root = location?.root ?? home
  if (location) {
    directory(root, false)
    for (const relative of [path.relative(home, root), path.relative(root, home)]) {
      if (!path.isAbsolute(relative) && !relative.startsWith(".." + path.sep)) {
        throw new Error("Storage cannot overlap its control directory")
      }
    }
    lock(root, handles)
    const marker = path.join(root, ".opencode-id")
    if (!exists(marker) || fs.readFileSync(marker, "utf8").trim() !== location.id) {
      throw new Error("Storage identity mismatch. Reconnect the original drive.")
    }
  }
  checkOverrides(env, root)
  for (const name of new Set(Object.values(folders))) {
    const dir = path.join(root, name)
    directory(dir, !location)
    const probe = path.join(dir, `.write-${randomUUID()}`)
    fs.writeFileSync(probe, "1", { flag: "wx" })
    fs.unlinkSync(probe)
  }

  for (const key of Object.keys(env)) {
    const name = key.toUpperCase()
    if (managed.has(name) || name === "OPENCODE_PORTABLE_HOME" || name === "OPENCODE_PORTABLE_ROOT") delete env[key]
  }
  env.OPENCODE_PORTABLE_HOME = home
  env.OPENCODE_PORTABLE_ROOT = root
  for (const [key, name] of Object.entries(folders)) env[key] = path.join(root, name)
}
