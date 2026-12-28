import { expect, test } from "bun:test"
import fs from "node:fs"
import path from "node:path"
import { prepare, protectDatabases, serviceEnv } from "../src/portable"
import { configure } from "../src/portable-command"
import { exclusive } from "../src/portable-lock"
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
  const command = (...args: string[]) => configure(path.join(dir, "opencode.exe"), env, args)
  const point = (target = root) =>
    fs.writeFileSync(path.join(home, "location.json"), JSON.stringify({ version: 1, root: target, id }))
  return {
    dir,
    home,
    root,
    env,
    locks,
    run,
    command,
    zip() {
      fs.mkdirSync(home)
      fs.writeFileSync(path.join(dir, "opencode-portable"), "")
      fs.writeFileSync(path.join(home, "README.txt"), "")
    },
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
    BUN_TMPDIR: path.join(store.home, "tmp"),
    BUN_INSTALL_CACHE_DIR: path.join(store.home, "cache", "opencode", "bun"),
    NPM_CONFIG_CACHE: path.join(store.home, "cache", "opencode", "npm-cache"),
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
    Bun_Tmpdir: "old",
    Npm_Config_Cache: "old",
    bun_install_cache_dir: "old",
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
    Bun_Tmpdir: "old",
    Npm_Config_Cache: "old",
    bun_install_cache_dir: "old",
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

test("storage init runs before first CLI use and never replaces previously used data", async () => {
  await using store = await storage()
  store.zip()
  fs.mkdirSync(store.root)
  const target = path.join(store.root, "OpenCodeData")
  expect(() => store.command("init", path.join(store.home, "OpenCodeData"))).toThrow("overlap")
  expect(() => store.command("init", store.root)).toThrow()
  expect(() => store.command("init", target)).not.toThrow()
  expect(fs.existsSync(path.join(store.home, "share"))).toBe(false)
  expect(fs.existsSync(path.join(store.home, "location.required"))).toBe(true)
  expect(() => store.command("init", path.join(store.dir, "OpenCodeData"))).toThrow("unused")
  store.run()
  expect(store.env.OPENCODE_PORTABLE_ROOT).toBe(target)
  expect(store.env.BUN_TMPDIR).toBe(path.join(target, "tmp"))
  expect(store.env.NPM_CONFIG_CACHE).toBe(path.join(target, "cache", "opencode", "npm-cache"))
})

test.skipIf(process.platform !== "win32")("new Windows storage permits only the current user and SYSTEM", async () => {
  await using store = await storage()
  store.zip()
  const target = path.join(store.dir, "OpenCodeData")
  store.command("init", target)
  const script = `
    $ErrorActionPreference = 'Stop'
    $current = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $acl = Get-Acl -LiteralPath $env:TARGET
    if (!$acl.AreAccessRulesProtected) { throw 'Root inherits parent ACL' }
    foreach ($dir in $env:TARGET, (Join-Path $env:TARGET 'share')) {
      $acl = Get-Acl -LiteralPath $dir
      $rules = $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])
      if ($rules.Count -ne 2 -or $rules.IdentityReference.Value -notcontains $current -or
          $rules.IdentityReference.Value -notcontains 'S-1-5-18') { throw 'Unexpected principals' }
      foreach ($rule in $rules) {
        if ($rule.AccessControlType -ne 'Allow' -or $rule.FileSystemRights -ne 'FullControl') { throw 'Unexpected permissions' }
      }
    }
  `
  const child = Bun.spawn(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script], {
    env: { ...process.env, TARGET: target },
    stderr: "pipe",
  })
  expect(await new Response(child.stderr).text()).toBe("")
  expect(await child.exited).toBe(0)
})

test("an explicit link follows the Desktop pointer and preserves unrelated local history on unlink", async () => {
  await using cli = await storage()
  await using app = await storage()
  cli.zip()
  const history = path.join(cli.home, "prior.db")
  fs.writeFileSync(history, "original")
  app.moved()
  const identity = path.join(app.home, "profile.id")
  expect(() => cli.command("link", app.dir)).toThrow("Cannot lock")
  expect(fs.existsSync(path.join(app.dir, "use.lock"))).toBe(false)
  fs.writeFileSync(path.join(app.home, "use.lock"), "")
  fs.writeFileSync(path.join(app.root, "use.lock"), "")
  expect(() => cli.command("link", app.root)).toThrow("control directory")
  expect(() => cli.command("link", app.home)).toThrow("identity")
  expect(() => cli.command("init", path.join(cli.dir, "OpenCodeData"))).toThrow("unused")
  fs.writeFileSync(identity, id)
  cli.command("link", app.home)
  const open = () => {
    const env = { ...cli.env }
    prepare(path.join(cli.dir, "opencode.exe"), env, cli.locks)
    return env
  }
  expect(open().OPENCODE_PORTABLE_ROOT).toBe(app.root)
  expect(open().OPENCODE_PORTABLE_HOME).toBe(cli.home)
  expect(fs.existsSync(path.join(cli.home, "location.required"))).toBe(true)
  const moved = path.join(app.dir, "二次迁移 测试")
  fs.mkdirSync(moved)
  for (const name of ["share", "config", "tmp", "desktop", "state", "cache"]) fs.mkdirSync(path.join(moved, name))
  fs.writeFileSync(path.join(moved, ".opencode-id"), id)
  app.point(moved)
  expect(open().OPENCODE_PORTABLE_ROOT).toBe(moved)
  fs.writeFileSync(identity, "f".repeat(32))
  expect(open).toThrow("identity")
  fs.writeFileSync(identity, id)
  fs.writeFileSync(path.join(app.home, "desktop.json"), "{}")
  expect(open).toThrow("another link")
  for (const fd of cli.locks.splice(0)) fs.closeSync(fd)
  cli.command("unlink")
  expect(open().OPENCODE_PORTABLE_ROOT).toBe(cli.home)
  expect(fs.readFileSync(history, "utf8")).toBe("original")
})

test("an interrupted association restores an existing standalone pointer without the Desktop drive", async () => {
  await using cli = await storage()
  await using app = await storage()
  cli.moved()
  fs.writeFileSync(path.join(cli.dir, "opencode-portable"), "")
  const pointer = path.join(cli.home, "location.json")
  const original = fs.readFileSync(pointer, "utf8")
  app.moved()
  fs.writeFileSync(path.join(app.home, "use.lock"), "")
  fs.writeFileSync(path.join(app.home, "profile.id"), id)
  cli.command("link", app.home)
  expect(fs.existsSync(pointer)).toBe(false)
  expect(fs.existsSync(path.join(cli.home, "location.required"))).toBe(true)
  fs.unlinkSync(path.join(cli.home, "desktop.json"))
  expect(cli.run).toThrow("Missing storage")
  for (const fd of cli.locks.splice(0)) fs.closeSync(fd)
  cli.command("unlink")
  expect(fs.readFileSync(pointer, "utf8")).toBe(original)
  cli.run()
  expect(cli.env.OPENCODE_PORTABLE_ROOT).toBe(cli.root)
})

test("a Desktop ZIP rejects standalone CLI profile changes before creating a lock", async () => {
  await using cli = await storage()
  cli.zip()
  fs.writeFileSync(path.join(cli.dir, "opencode-desktop.exe"), "")
  expect(() => cli.command("init", cli.root)).toThrow("standalone")
  expect(() => cli.command("link", cli.root)).toThrow("standalone")
  expect(() => cli.command("unlink")).toThrow("standalone")
  expect(fs.readdirSync(cli.home)).toEqual(["README.txt"])
})

test("a pending migration or missing required server database never initializes a new profile", async () => {
  await using store = await storage()
  store.moved()
  const marker = path.join(store.home, "migration.pending")
  fs.writeFileSync(marker, "1")
  expect(store.run).toThrow("migration is pending")
  fs.unlinkSync(marker)
  const db = path.join(store.root, "share", "opencode", "opencode.db")
  fs.writeFileSync(path.join(store.root, ".opencode-db-required"), "1")
  expect(store.run).toThrow("Missing storage database")
  expect(fs.existsSync(db)).toBe(false)
  fs.mkdirSync(path.dirname(db))
  fs.writeFileSync(db, "")
  expect(store.run).toThrow("Missing storage database")
  fs.writeFileSync(db, "truncated")
  expect(store.run).toThrow("Missing storage database")
  fs.writeFileSync(db, Buffer.alloc(4096))
  fs.writeFileSync(path.join(store.root, ".opencode-desktop-required"), "")
  const desktop = path.join(store.root, "desktop", "data", "rune-opencode", "opencode.sqlite")
  expect(store.run).toThrow("Missing storage database")
  expect(fs.existsSync(desktop)).toBe(false)
  fs.mkdirSync(path.dirname(desktop), { recursive: true })
  fs.writeFileSync(desktop, Buffer.alloc(4096))
  store.run()
  expect(store.env.OPENCODE_PORTABLE_ROOT).toBe(store.root)
})

// Both clients use share modes from CreateFileW on Windows.
test.skipIf(process.platform !== "win32")("exclusive operations cannot split a live standalone profile", async () => {
  await using cli = await storage()
  cli.zip()
  const file = path.join(cli.home, "use.lock")
  const release = exclusive(file)
  expect(release).toBeDefined()
  try {
    expect(exclusive(file)).toBeUndefined()
    expect(cli.run).toThrow("Cannot lock storage")
  } finally {
    release?.()
  }
  cli.run()
  expect(exclusive(file)).toBeUndefined()
})

test("the first successful service boot protects both databases without requiring them on an unused root", async () => {
  await using store = await storage()
  store.moved()
  protectDatabases(store.root)
  store.run()
  for (const db of ["share/opencode/opencode.db", "desktop/data/rune-opencode/opencode.sqlite"]) {
    const file = path.join(store.root, db)
    fs.mkdirSync(path.dirname(file), { recursive: true })
    fs.writeFileSync(file, Buffer.alloc(4096))
    protectDatabases(store.root)
    protectDatabases(store.root)
    store.run()
    fs.unlinkSync(file)
    expect(store.run).toThrow("Missing storage database")
    fs.writeFileSync(file, Buffer.alloc(4096))
  }
})
