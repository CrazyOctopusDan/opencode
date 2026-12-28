export * as NpmConfig from "./npm-config.js"

import { fileURLToPath } from "url"
import path from "node:path"
import { Effect } from "effect"

export const load = (dir: string) =>
  Effect.tryPromise({
    try: async () => {
      // @ts-expect-error npm does not publish types for this internal config API.
      const { default: Config } = await import("@npmcli/config")
      // @ts-expect-error npm does not publish types for this internal config API.
      const { default: npmDefinitions } = await import("@npmcli/config/lib/definitions/index.js")
      const { definitions, flatten, nerfDarts, shorthands } = npmDefinitions
      const config = new Config({
        // Resolved per call: on workerd import.meta.url is undefined and building
        // this URL at module scope fails startup validation; npm config never runs there.
        npmPath: fileURLToPath(new URL("..", import.meta.url)),
        cwd: dir,
        env: { ...process.env },
        argv: [process.execPath, process.execPath, "--prefix", dir],
        execPath: process.execPath,
        platform: process.platform,
        definitions,
        flatten,
        nerfDarts,
        shorthands,
        warn: false,
      })
      await config.load()
      return config.flat as Record<string, unknown>
    },
    catch: (cause) => cause,
  }).pipe(
    Effect.orElseSucceed(() => ({}) as Record<string, unknown>),
    // A broken npmrc or an unavailable npm config loader must not send the installer back to AppData.
    Effect.map((config): Record<string, unknown> => {
      if (typeof process === "undefined" || process.platform !== "win32" || !process.env.OPENCODE_PORTABLE_ROOT)
        return config
      const cache = path.join(process.env.OPENCODE_PORTABLE_ROOT, "cache", "opencode", "npm-cache")
      return {
        ...config,
        cache: path.join(cache, "_cacache"),
        npxCache: path.join(cache, "_npx"),
        tufCache: path.join(cache, "_tuf"),
      }
    }),
  )

export const registry = (dir: string) =>
  load(dir).pipe(
    Effect.map((config) => {
      const registry = typeof config.registry === "string" ? config.registry : "https://registry.npmjs.org"
      return registry.endsWith("/") ? registry.slice(0, -1) : registry
    }),
  )
