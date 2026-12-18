import { expect, test } from "bun:test"
import fs from "node:fs"
import path from "node:path"
import { prepare, serviceEnv } from "../src/portable"
import { tmpdir } from "./fixture/tmpdir"

const id = "0123456789abcdef0123456789abcdef"

async function storage() {
  const tmp = await tmpdir()
  const dir = fs.realpathSync.native(tmp.path)
  const home = path.join(dir, "data")
  const root = path.join(dir, "迁移 data")
  const locks: number[] = []
  const env: NodeJS.ProcessEnv = { LOCALAPPDATA: dir, XDG_CONFIG_HOME: "old", OPENCODE_DB: "unwritten.db" }
  const run = () => prepare(path.join(dir, "opencode.exe"), env, locks)
  const point = (target = root) =>
    fs.writeFileSync(path.join(home, "location.json"), JSON.stringify({ version: 1, root: target, id }))
  return {
    dir,
    home,
    root,
    env,
    locks,
    run,
    point,
    moved() {
      fs.mkdirSync(home)
      fs.mkdirSync(root)
      fs.writeFileSync(path.join(root, ".opencode-id"), id)
      for (const folder of ["share", "state", "cache", "config", "tmp", "desktop"])
        fs.mkdirSync(path.join(root, folder))
      point()
    },
    async [Symbol.asyncDispose]() {
      for (const fd of locks) fs.closeSync(fd)
      await tmp[Symbol.asyncDispose]()
    },
  }
}

test("the standalone ZIP roots all managed folders beside the executable", async () => {
  await using store = await storage()
  fs.mkdirSync(store.home)
  store.run()
  expect(store.locks).toHaveLength(1)
  expect(fs.fstatSync(store.locks[0]).isFile()).toBe(true)
  expect(store.env).toMatchObject({
    OPENCODE_PORTABLE_HOME: store.home,
    OPENCODE_PORTABLE_ROOT: store.home,
    RUNE_DIRS_ROOT: path.join(store.home, "desktop"),
    XDG_DATA_HOME: path.join(store.home, "share"),
    XDG_CONFIG_HOME: path.join(store.home, "config"),
    XDG_CACHE_HOME: path.join(store.home, "cache"),
    XDG_STATE_HOME: path.join(store.home, "state"),
    TEMP: path.join(store.home, "tmp"),
    TMP: path.join(store.home, "tmp"),
    TMPDIR: path.join(store.home, "tmp"),
  })
  expect(store.env.OPENCODE_DB).toBeUndefined()
})

test("a marked ZIP never falls back to the installed profile after losing data", async () => {
  await using store = await storage()
  fs.writeFileSync(path.join(store.dir, "opencode-portable"), "")
  expect(store.run).toThrow()
  expect(fs.existsSync(path.join(store.dir, "OpenCode-Sapphire"))).toBe(false)
  expect(fs.existsSync(store.home)).toBe(false)
  fs.mkdirSync(store.root)
  store.env.OPENCODE_PORTABLE_HOME = store.root
  store.run()
  expect(store.env.OPENCODE_PORTABLE_ROOT).toBe(store.root)
})

test("an installed CLI holds the control lock without changing unmigrated paths", async () => {
  await using store = await storage()
  const installed = path.join(store.dir, "OpenCode-Sapphire")
  const original = { ...store.env }
  store.run()
  expect(store.env).toEqual(original)
  expect(fs.readdirSync(installed)).toEqual(["use.lock"])
  store.env.OPENCODE_PORTABLE_HOME = installed
  store.run()
  expect(store.env.OPENCODE_PORTABLE_ROOT).toBeUndefined()
  expect(store.env.OPENCODE_DB).toBe("unwritten.db")
})

test("sidecars and standalone CLIs share the location pointer and both lock files", async () => {
  await using store = await storage()
  store.moved()
  store.run()
  const env = { OPENCODE_PORTABLE_HOME: store.home, OPENCODE_PORTABLE_ROOT: "old-drive" }
  prepare(path.join(store.root, "opencode-cli.exe"), env, store.locks)
  expect(env.OPENCODE_PORTABLE_ROOT).toBe(store.root)
  expect(store.env.OPENCODE_PORTABLE_ROOT).toBe(store.root)
  expect(store.locks).toHaveLength(4)
  for (const folder of [store.home, store.root]) expect(fs.existsSync(path.join(folder, "use.lock"))).toBe(true)
})

test("missing, incomplete and changed drives cannot create a replacement database", async () => {
  await using store = await storage()
  store.moved()
  const missing = path.join(store.dir, "missing")
  store.point(missing)
  expect(store.run).toThrow()
  expect(fs.existsSync(missing)).toBe(false)
  store.point()
  fs.writeFileSync(path.join(store.root, ".opencode-id"), "f".repeat(32))
  expect(store.run).toThrow("identity mismatch")
  fs.writeFileSync(path.join(store.root, ".opencode-id"), id)
  const share = path.join(store.root, "share")
  fs.rmdirSync(share)
  expect(store.run).toThrow()
  expect(fs.existsSync(share)).toBe(false)
  expect(store.env.XDG_CONFIG_HOME).toBe("old")
})

test("malformed pointers, overlapping roots and missing required pointers fail closed", async () => {
  await using store = await storage()
  fs.mkdirSync(store.home)
  const file = path.join(store.home, "location.json")
  fs.writeFileSync(file, "{}")
  expect(store.run).toThrow("location.json")
  store.point("relative")
  expect(store.run).toThrow("absolute local path")
  store.point(store.home + path.sep + "..")
  expect(store.run).toThrow("absolute local path")
  store.point(store.home)
  expect(store.run).toThrow("overlap")
  store.point(store.dir)
  expect(store.run).toThrow("overlap")
  fs.unlinkSync(file)
  fs.writeFileSync(path.join(store.home, "location.required"), "")
  expect(store.run).toThrow("Missing storage")
  fs.unlinkSync(path.join(store.home, "location.required"))
  fs.writeFileSync(path.join(store.home, ".opencode-id"), id)
  expect(store.run).toThrow("Missing storage")
})

test("a junction or symlink in a managed path is rejected", async () => {
  await using store = await storage()
  fs.mkdirSync(store.home)
  fs.mkdirSync(store.root)
  fs.symlinkSync(store.root, path.join(store.home, "state"), process.platform === "win32" ? "junction" : "dir")
  expect(store.run).toThrow()
  expect(fs.readdirSync(store.root)).toEqual([])
})

test("saved service environment cannot redirect children using alternate casing", async () => {
  await using store = await storage()
  const env = {
    Xdg_state_home: "old",
    TEMP: "old",
    xdg_data_home: "old",
    opencode_db: "old",
    OPENCODE_CONFIG_DIR: "old",
    OPENCODE_PORTABLE_HOME: "old",
    opencode_portable_root: "old",
    opencode_move_request: "invalid",
    LOCALAPPDATA: "old",
    KEEP: "yes",
  }
  expect(serviceEnv(env, store.root)).toEqual({ KEEP: "yes" })
  expect(serviceEnv(env, undefined)).toEqual({
    TEMP: "old",
    xdg_data_home: "old",
    opencode_db: "old",
    OPENCODE_CONFIG_DIR: "old",
    KEEP: "yes",
  })
})

test("existing database and configuration overrides cannot silently lose their history", async () => {
  await using store = await storage()
  store.moved()
  const file = path.join(store.dir, "previous.db")
  fs.writeFileSync(file, "previous")
  for (const [key, value] of Object.entries({
    OPENCODE_DB: file,
    OPENCODE_CONFIG_DIR: store.dir,
    OPENCODE_CONFIG: file,
  })) {
    store.env[key] = value
    expect(store.run).toThrow(key)
    expect(() => serviceEnv({ [key.toLowerCase()]: value }, store.root)).toThrow(key)
    delete store.env[key]
  }
  expect(fs.readFileSync(file, "utf8")).toBe("previous")
  const data = path.join(store.root, "share", "opencode")
  fs.mkdirSync(data)
  fs.writeFileSync(path.join(data, "opencode.db"), "current")
  store.env.OPENCODE_DB = "opencode.db"
  store.run()
  expect(store.env.OPENCODE_DB).toBeUndefined()
})

// Only Windows enforces mandatory share modes between the Rust helper and Bun file handles.
test.skipIf(process.platform !== "win32")("the CLI and exclusive migration handles exclude each other", async () => {
  await using store = await storage()
  await using moving = await storage()
  store.moved()
  store.run()
  moving.moved()
  const script = `
    $ErrorActionPreference = 'Stop'
    foreach ($dir in $env:CONTROL,$env:TARGET) {
      try {
        $file = [IO.File]::Open((Join-Path $dir 'use.lock'), 'Open', 'ReadWrite', 'None')
        $file.Dispose()
        exit 1
      } catch {
        if (($_.Exception.GetBaseException().HResult -band 65535) -ne 32) { throw }
      }
    }
    $file = [IO.File]::Open((Join-Path $env:MOVING 'use.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
    [Console]::Out.WriteLine('ready')
    [Console]::Out.Flush()
    [Console]::In.ReadLine() | Out-Null
    $file.Dispose()
  `
  const child = Bun.spawn(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script], {
    env: { ...process.env, CONTROL: store.home, TARGET: store.root, MOVING: moving.home },
    stdout: "pipe",
    stderr: "pipe",
    stdin: "pipe",
  })
  try {
    const ready = await child.stdout.getReader().read()
    expect(ready.done).toBe(false)
    expect(moving.run).toThrow("Cannot lock storage")
  } finally {
    child.stdin.end()
    expect(await new Response(child.stderr).text()).toBe("")
    expect(await child.exited).toBe(0)
  }
  moving.run()
})
