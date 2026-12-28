import { sql } from "drizzle-orm"
import { Effect } from "effect"
import type { Relocations } from "@opencode/util/relocations"
import type { Database } from "./database.js"

// Keep the immutable transcript and events intact. Only the local scratch project projections change;
// real checkouts and linked worktrees still use their original directories and snapshot keys.
export const relocate = Effect.fn("Database.relocate")(function* (
  db: Database.Interface["db"],
  moved: ReturnType<typeof Relocations.parse>,
) {
  const key = "opencode.storage.relocation"
  const generation = JSON.stringify(moved.id)
  if (yield* db.get(sql`SELECT 1 FROM kv WHERE key = ${key} AND value = ${generation}`)) return
  yield* db.transaction((tx) =>
    Effect.gen(function* () {
      const now = Date.now()
      // Claim the generation in this transaction, before reading any paths, including on concurrent starts.
      const claimed = yield* tx.get(sql`
        INSERT INTO kv (key, value, time_created, time_updated) VALUES (${key}, ${generation}, ${now}, ${now})
        ON CONFLICT(key) DO UPDATE SET value = excluded.value, time_updated = excluded.time_updated
        WHERE kv.value != excluded.value RETURNING key
      `)
      if (!claimed) return
      for (const [table, column, where] of [
        ["project", "worktree", sql`id LIKE 'scratch-%' AND vcs IS NULL`],
        ["session_v2", "directory", sql`project_id LIKE 'scratch-%' AND workspace_id IS NULL`],
        ["automation", "directory", sql`project_id LIKE 'scratch-%'`],
        ["artifact", "directory", sql`project_id LIKE 'scratch-%'`],
      ] as const) {
        const name = sql.identifier(table)
        const field = sql.identifier(column)
        const rows = yield* tx.all<{ n: number; path: string }>(
          sql`SELECT rowid AS n, ${field} AS path FROM ${name} WHERE ${where}`,
        )
        for (const row of rows) {
          const file = moved.resolve(row.path)
          if (file === row.path) continue
          const value = table === "project" || table === "session_v2" ? file.replaceAll("\\", "/") : file
          yield* tx.run(sql`UPDATE ${name} SET ${field} = ${value} WHERE rowid = ${row.n}`)
        }
      }
      const entries = yield* tx.all<{ id: string; path: string }>(sql`
        SELECT id, json_extract(metadata, '$."$opencode_experimental_cwd".absolute') AS path FROM session_v2
        WHERE workspace_id IS NULL AND json_valid(metadata)
          AND json_extract(metadata, '$."$opencode_experimental_cwd".environment.id') = 'local'
          AND json_type(metadata, '$."$opencode_experimental_cwd".absolute') = 'text'
      `)
      for (const entry of entries) {
        const file = moved.resolve(entry.path)
        if (file === entry.path) continue
        yield* tx.run(sql`
          UPDATE session_v2 SET metadata = json_set(metadata, '$."$opencode_experimental_cwd".absolute', ${file})
          WHERE id = ${entry.id}
        `)
      }
    }),
  )
})
