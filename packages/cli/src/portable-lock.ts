import type { dlopen } from "bun:ffi"
import fs from "node:fs"
import path from "node:path"

// Keep this native boundary synchronous. The handle is the lease and dies with the
// process, including on crash. Never unlink it or infer ownership from file existence.
export function exclusive(file: string): (() => void) | undefined {
  if (fs.lstatSync(file, { throwIfNoEntry: false })?.isSymbolicLink()) throw new Error("Linked storage lock.")
  const ffi = process.getBuiltinModule("bun:ffi") as { dlopen: typeof dlopen } | undefined
  if (!ffi || process.platform !== "win32") throw new Error("Use the bundled Windows CLI to lock storage.")
  const kernel = ffi.dlopen("kernel32.dll", {
    CreateFileW: { args: ["ptr", "u32", "u32", "ptr", "u32", "u32", "ptr"], returns: "i64" },
    GetLastError: { args: [], returns: "u32" },
    CloseHandle: { args: ["i64"], returns: "i32" },
  })
  // GENERIC_READ | GENERIC_WRITE, share_mode(0), OPEN_ALWAYS, FILE_FLAG_OPEN_REPARSE_POINT.
  const name = Buffer.from(path.toNamespacedPath(file) + "\0", "utf16le")
  const handle = kernel.symbols.CreateFileW(name, 0xc0000000, 0, null, 4, 0x00200000, null)
  if (handle === -1n) {
    const error = kernel.symbols.GetLastError()
    kernel.close()
    if (error === 32) return
    throw new Error(`Cannot lock storage (Win32 ${error}). Check write access to the data directory.`)
  }
  return () => {
    kernel.symbols.CloseHandle(handle)
    kernel.close()
  }
}
