import type { dlopen, toBuffer } from "bun:ffi"
import fs from "node:fs"
import { exclusive } from "./portable-lock"
import path from "node:path"
import { randomUUID } from "node:crypto"
import { checkOverrides, desktop, directory, exists, separate } from "./portable"

const usage = [
  "opencode storage init <new absolute path ending in OpenCodeData>",
  "opencode storage link <original Desktop control directory>",
  "opencode storage unlink",
  "Linking switches profiles without moving or merging your standalone data. Unlink restores that profile.",
].join("\n")

export function configure(executable: string, env: NodeJS.ProcessEnv, args: string[]) {
  if (!args.length || args[0] === "--help" || args[0] === "-h") return usage
  const command = args[0]
  const dest = args[1]
  if (command !== "init" && command !== "link" && command !== "unlink") throw new Error(usage)
  if (command === "unlink" ? args.length !== 1 : args.length !== 2 || !dest) throw new Error(usage)
  const dir = path.dirname(executable)
  if (
    path.basename(executable).toLowerCase() !== "opencode.exe" ||
    !exists(path.join(dir, "opencode-portable")) ||
    exists(path.join(dir, "opencode-desktop.exe"))
  ) {
    throw new Error("Configure the standalone Windows ZIP using its opencode.exe.")
  }
  if (env.OPENCODE_PORTABLE_HOME) throw new Error("Unset OPENCODE_PORTABLE_HOME before configuring this ZIP.")
  const home = path.join(dir, "data")
  directory(home, false)
  const lock = path.join(home, "use.lock")
  const release = process.platform === "win32" ? exclusive(lock) : () => {}
  if (!release) throw new Error("Cannot lock storage. Exit other clients and stop this ZIP's service first.")
  using _control = { [Symbol.dispose]: release }
  if (exists(path.join(home, "migration.pending")) || exists(path.join(home, "profile.id"))) {
    throw new Error("Cannot change a migrating or Desktop-owned profile.")
  }
  const link = path.join(home, "desktop.json")
  const pointer = path.join(home, "location.json")
  const backup = path.join(home, "standalone.location.json")
  const required = path.join(home, "location.required")
  const local = exists(required) && fs.readFileSync(required, "utf8") === "desktop-link"
  if (command === "unlink") {
    if (!exists(link) && !exists(backup) && !local) throw new Error("No Desktop is linked.")
    if (exists(backup)) {
      if (exists(pointer)) throw new Error("Conflicting standalone storage pointers. Restore the original ZIP.")
      fs.renameSync(backup, pointer)
    }
    if (!local && !exists(pointer)) throw new Error("Restore the missing standalone storage pointer before unlinking.")
    if (exists(link)) fs.unlinkSync(link)
    if (local) fs.unlinkSync(required)
    return "Unlinked. The next launch will use this ZIP's original data."
  }
  if (exists(link) || exists(backup) || local)
    throw new Error("Run opencode storage unlink before changing the linked Desktop.")
  separate(home, dest)
  if (command === "init") {
    if (fs.readdirSync(home).some((name) => name !== "README.txt" && name !== "use.lock")) {
      throw new Error("Only an unused standalone ZIP can initialize new storage. Existing data was kept.")
    }
    if (path.basename(dest) !== "OpenCodeData" || exists(dest)) throw new Error(usage)
    directory(path.dirname(dest), false)
    checkOverrides(env, dest)
    create(dest)
    const id = randomUUID().replaceAll("-", "")
    for (const name of ["desktop", "share", "config", "state", "cache", "tmp"]) fs.mkdirSync(path.join(dest, name))
    write(path.join(dest, ".opencode-id"), id)
    // The new root contains no history. A failed publish leaves the original empty ZIP usable.
    publish(pointer, dest, id)
    write(required, "1")
    return `Initialized ${dest}`
  }

  const handles: number[] = []
  try {
    const id = desktop(dest, { ...env }, handles)
    // Older CLIs only know location.json. Leave their missing-pointer guard in force
    // while linked. An interrupted link can be unwound by unlink without either data drive.
    if (!exists(pointer) && exists(required)) throw new Error("Restore the missing standalone storage pointer first.")
    if (!exists(required)) write(required, exists(pointer) ? "1" : "desktop-link")
    if (exists(pointer)) fs.renameSync(pointer, backup)
    publish(link, dest, id)
    return `Linked to ${dest}. The standalone data was kept.`
  } finally {
    for (const handle of handles) fs.closeSync(handle)
  }
}

function write(file: string, text: string) {
  const fd = fs.openSync(file, "wx", 0o600)
  try {
    fs.writeFileSync(fd, text)
    fs.fsyncSync(fd)
  } finally {
    fs.closeSync(fd)
  }
}

function publish(file: string, root: string, id: string) {
  const pending = `${file}.${randomUUID()}.tmp`
  write(pending, JSON.stringify({ version: 1, root, id }))
  fs.renameSync(pending, file)
}

function wide(value: string) {
  return Buffer.from(value + "\0", "utf16le")
}

function create(dir: string) {
  if (process.platform !== "win32") return fs.mkdirSync(dir, { mode: 0o700 })
  // Resolve the built-in only for explicit Windows setup, keeping the Node CLI graph free of Bun imports.
  const ffi = process.getBuiltinModule("bun:ffi") as { dlopen: typeof dlopen; toBuffer: typeof toBuffer } | undefined
  if (!ffi) throw new Error("Use the bundled Windows CLI to configure storage.")
  const kernel = ffi.dlopen("kernel32.dll", {
    CreateDirectoryW: { args: ["ptr", "ptr"], returns: "i32" },
    GetDiskFreeSpaceExW: { args: ["ptr", "ptr", "ptr", "ptr"], returns: "i32" },
    GetDriveTypeW: { args: ["ptr"], returns: "u32" },
    GetVolumeInformationW: { args: ["ptr", "ptr", "u32", "ptr", "ptr", "ptr", "ptr", "u32"], returns: "i32" },
    LocalFree: { args: ["u64"], returns: "u64" },
    lstrlenW: { args: ["u64"], returns: "i32" },
  })
  try {
    const volume = wide(path.parse(dir).root.replaceAll("/", "\\"))
    const flags = new Uint32Array(1)
    if (
      kernel.symbols.GetDriveTypeW(volume) !== 3 ||
      !kernel.symbols.GetVolumeInformationW(volume, null, 0, null, null, flags, null, 0) ||
      !(flags[0] & 8)
    )
      throw new Error("Choose a local disk with persistent Windows permissions.")
    const available = new BigUint64Array(1)
    if (!kernel.symbols.GetDiskFreeSpaceExW(wide(path.toNamespacedPath(path.dirname(dir))), available, null, null))
      throw new Error("Cannot determine available disk space.")
    if (available[0] < 64n * 1024n * 1024n) throw new Error("Leave at least 64 MiB free for the CLI.")
    const security = ffi.dlopen("advapi32.dll", {
      GetTokenInformation: { args: ["i64", "u32", "ptr", "u32", "ptr"], returns: "i32" },
      ConvertSidToStringSidW: { args: ["u64", "ptr"], returns: "i32" },
      ConvertStringSecurityDescriptorToSecurityDescriptorW: { args: ["ptr", "u32", "ptr", "ptr"], returns: "i32" },
    })
    // TOKEN_USER starts with a PSID. Both shipped Windows targets have the 64-bit SECURITY_ATTRIBUTES layout.
    const user = new BigUint64Array(16)
    const sid = new BigUint64Array(1)
    const descriptor = new BigUint64Array(1)
    try {
      if (
        !security.symbols.GetTokenInformation(-4n, 1, user, user.byteLength, new Uint32Array(1)) ||
        !security.symbols.ConvertSidToStringSidW(user[0], sid)
      )
        throw new Error("Cannot identify the Windows user.")
      const account = ffi.toBuffer(sid[0], 0, kernel.symbols.lstrlenW(sid[0]) * 2).toString("utf16le")
      const acl = wide(`D:P(A;OICI;FA;;;${account})(A;OICI;FA;;;SY)`)
      if (!security.symbols.ConvertStringSecurityDescriptorToSecurityDescriptorW(acl, 1, descriptor, null)) {
        throw new Error("Cannot secure the storage directory.")
      }
      const attributes = new BigUint64Array([24n, descriptor[0], 0n])
      if (!kernel.symbols.CreateDirectoryW(wide(path.toNamespacedPath(dir)), attributes)) {
        throw new Error("Cannot create a new private storage directory. Check the destination and permissions.")
      }
    } finally {
      if (descriptor[0]) kernel.symbols.LocalFree(descriptor[0])
      if (sid[0]) kernel.symbols.LocalFree(sid[0])
      security.close()
    }
  } finally {
    kernel.close()
  }
}
