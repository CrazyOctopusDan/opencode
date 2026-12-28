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
  BUN_TMPDIR: "tmp",
}
const caches = { BUN_INSTALL_CACHE_DIR: "bun", NPM_CONFIG_CACHE: "npm-cache" }
const databases = [
  [".opencode-db-required", "share/opencode/opencode.db"],
  [".opencode-desktop-required", "desktop/data/rune-opencode/opencode.sqlite"],
] as const

// Newly initialized roots cannot require a DB until the service has actually booted.
// A later missing file must never silently turn existing history into an empty profile.
export function protectDatabases(root: string) {
  for (const [required, file] of databases) {
    const marker = path.join(root, required)
    if (exists(marker)) continue
    const db = fs.lstatSync(path.join(root, file), { throwIfNoEntry: false })
    if (!db?.isFile() || db.size < 100) continue
    const fd = fs.openSync(marker, "ax")
    fs.closeSync(fd)
  }
}

const overrides = ["OPENCODE_DB", "OPENCODE_CONFIG_DIR", "OPENCODE_CONFIG", "OPENCODE_TEST_HOME"]
const reserved = new Set(["OPENCODE_PORTABLE_HOME", "OPENCODE_PORTABLE_ROOT", "LOCALAPPDATA", "OPENCODE_MOVE_REQUEST"])
const managed = new Set([...Object.keys(folders), ...Object.keys(caches), ...overrides])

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
export function checkOverrides(env: NodeJS.ProcessEnv, root: string) {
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

export function exists(file: string) {
  const stat = fs.lstatSync(file, { throwIfNoEntry: false })
  if (stat?.isSymbolicLink()) throw new Error(`Linked storage path: ${file}`)
  return !!stat
}

export function directory(file: string, create: boolean) {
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

function lock(root: string, handles: number[], existing = false) {
  const file = path.join(root, "use.lock")
  // Numeric descriptors stay open until process termination. The Windows migration helper opens
  // this same file with share_mode(0), excluding all live CLI/sidecar handles in either order.
  try {
    exists(file)
    handles.push(fs.openSync(file, existing ? "r+" : "a+"))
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
    throw new Error(`Invalid storage ${path.basename(file)}`)
  }
  return { root: value.root, id: value.id }
}

export function separate(home: string, root: string) {
  for (const relative of [path.relative(home, root), path.relative(root, home)]) {
    if (!path.isAbsolute(relative) && !relative.startsWith(".." + path.sep)) {
      throw new Error("Storage cannot overlap its control directory")
    }
  }
}

function pending(home: string) {
  if (exists(path.join(home, "migration.pending"))) {
    throw new Error("Storage migration is pending. Open Desktop to recover before starting the CLI.")
  }
}

// A standalone ZIP may follow one fixed Desktop bootstrap. Never cache the active drive:
// Desktop can relocate it between runs. Authenticate the association before resolving its pointer.
export function desktop(home: string, env: NodeJS.ProcessEnv, handles: number[], expected?: string) {
  directory(home, false)
  // Desktop creates this lock before profile.id. A mistyped link must not create files in an unrelated folder.
  lock(home, handles, true)
  pending(home)
  if (exists(path.join(home, "desktop.json")) || exists(path.join(home, ".opencode-id"))) {
    throw new Error("Select the original Desktop control directory, not another link or its data root.")
  }
  const file = path.join(home, "profile.id")
  const id = exists(file) && fs.readFileSync(file, "utf8").trim()
  if (!id || !/^[0-9a-f]{32}$/.test(id) || (expected && id !== expected)) {
    throw new Error("Desktop profile identity missing or changed. Start the original Desktop first.")
  }
  activate(home, env, handles, false, true)
  return id
}

export function prepare(executable: string, env: NodeJS.ProcessEnv, handles: number[] = []) {
  const local = env.LOCALAPPDATA && path.join(env.LOCALAPPDATA, "OpenCode-Sapphire")
  const dir = path.dirname(executable)
  const zip = path.join(dir, "data")
  const control =
    env.OPENCODE_PORTABLE_HOME ?? (exists(zip) || exists(path.join(dir, "opencode-portable")) ? zip : local)
  if (!control) throw new Error("Cannot determine storage control directory")
  const installed = !!local && path.relative(local, control) === ""
  directory(control, installed)
  lock(control, handles)
  pending(control)
  const file = path.join(control, "desktop.json")
  if (!exists(file)) return activate(control, env, handles, installed)
  const link = target(file)
  separate(control, link.root)
  desktop(link.root, env, handles, link.id)
  // Detached children must also lock this ZIP before following its association.
  env.OPENCODE_PORTABLE_HOME = control
}

function activate(home: string, env: NodeJS.ProcessEnv, handles: number[], installed: boolean, linked = false) {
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
    separate(home, root)
    lock(root, handles)
    const marker = path.join(root, ".opencode-id")
    if (!exists(marker) || fs.readFileSync(marker, "utf8").trim() !== location.id) {
      throw new Error("Storage identity mismatch. Reconnect the original drive.")
    }
  }
  for (const [required, file] of databases) {
    if (!exists(path.join(root, required))) continue
    const db = path.join(root, file)
    const stat = fs.lstatSync(db, { throwIfNoEntry: false })
    if (!stat?.isFile() || stat.size < 100)
      throw new Error("Missing storage database. Restore the original data first.")
    directory(path.dirname(db), false)
  }
  checkOverrides(env, root)
  for (const name of new Set(Object.values(folders))) {
    const dir = path.join(root, name)
    directory(dir, !location && !linked)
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
  for (const [key, name] of Object.entries(caches)) env[key] = path.join(root, "cache", "opencode", name)
}
