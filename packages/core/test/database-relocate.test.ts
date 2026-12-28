import { expect, test } from "bun:test"
import { mkdir, writeFile } from "node:fs/promises"
import path from "node:path"
import { sql } from "drizzle-orm"
import { DateTime, Effect, Exit } from "effect"
import { Database } from "@opencode/core/database/database"
import { relocate } from "@opencode/core/database/relocate"
import { SessionAsset } from "@opencode/core/session/asset"
import { SessionMessage } from "@opencode/schema/session-message"
import { Global } from "@opencode/util/global"
import { Relocations } from "@opencode/util/relocations"
import { tmpdir } from "./fixture/tmpdir"

const id = "a".repeat(32)
const uuid = "19b12a41-9853-4a94-b990-59cbe31137be"
const data = "C:/旧 路径/share/opencode"
const old = data + "/scratch/" + uuid
const next = "D:/新 路径/share/opencode/scratch/" + uuid
const map = JSON.stringify({
  version: 1,
  id,
  roots: [
    { data, state: "C:/旧 路径/state/opencode", tmp: "C:/旧 路径/tmp/opencode" },
    { data: "E:/before/share/opencode", state: "E:/before/state/opencode" },
  ],
})
const moved = Relocations.parse("D:/新 路径", id, map)

test("only owned local Windows paths in this profile's migration chain are redirected", () => {
  expect(() => Relocations.parse("D:/新 路径", "b".repeat(32), map)).toThrow()
  expect(moved.resolve(old.replace("C:", "c:"))).toBe(next.replaceAll("/", "\\"))
  expect(moved.resolve("E:/before/share/opencode/tool-output/a")).toBe("D:\\新 路径\\share\\opencode\\tool-output\\a")
  expect(moved.resolve("C:/旧 路径/state/opencode/prompt-media/a")).toBe(
    "D:\\新 路径\\state\\opencode\\prompt-media\\a",
  )
  for (const file of [
    data + "/worktree/user/git",
    data + "/scratch/project",
    data + "-other/files/x",
    data + "/../opencode/files/x",
    "C:/user/repo",
    "//server/share/files/x",
    "E:/before/tmp/opencode/images/a",
  ])
    expect(moved.resolve(file)).toBe(file)
})

test("historical file URLs resolve for attachment reads without changing the message", () => {
  const uri = "file:///C:/旧%20路径/tmp/opencode/images/a.png"
  const files = [{ mime: "image/png", data: "", source: { type: "uri" as const, uri } }]
  const drafts = SessionAsset.extract(
    {
      id: SessionMessage.ID.make("msg_historical"),
      type: "user",
      text: old,
      files,
      time: { created: DateTime.makeUnsafe(0) },
    },
    "C:\\repo",
    undefined,
    moved.resolve,
  )
  expect(drafts.map((draft) => draft.candidates)).toEqual([["D:\\新 路径\\tmp\\opencode\\images\\a.png"]])
  expect(files[0]?.source.uri).toBe(uri)
})

test("scratch projection relocation rolls back together, retries once, and keeps remote sessions untouched", async () => {
  await Effect.runPromise(
    Effect.gen(function* () {
      const db = (yield* Database.Service).db
      const project = "scratch-" + uuid
      const metadata = JSON.stringify({
        $opencode_experimental_cwd: { environment: { id: "local" }, absolute: old },
        custom: old,
      })
      yield* db.run(
        sql`INSERT INTO project (id, worktree, sandboxes, time_created, time_updated) VALUES (${project}, ${old}, '[]', 1, 1)`,
      )
      yield* db.run(sql`INSERT INTO session_v2 (id, project_id, workspace_id, directory, slug, title, version, time_created, time_updated, metadata)
      VALUES ('local', ${project}, NULL, ${old}, 's', ${old}, 'v', 1, 1, ${metadata}),
        ('remote', ${project}, 'remote', ${old}, 's', ${old}, 'v', 1, 1, ${metadata})`)
      yield* db.run(
        "CREATE TRIGGER fail_move BEFORE UPDATE OF directory ON session_v2 BEGIN SELECT RAISE(ABORT, 'stop'); END",
      )
      expect(Exit.isFailure(yield* Effect.exit(relocate(db, moved)))).toBe(true)
      expect(yield* db.all(sql`SELECT worktree FROM project WHERE id = ${project}`)).toEqual([{ worktree: old }])
      yield* db.run("DROP TRIGGER fail_move")
      yield* relocate(db, moved)
      expect(yield* db.all(sql`SELECT worktree FROM project WHERE id = ${project}`)).toEqual([{ worktree: next }])
      const rows = yield* db.all<{ id: string; directory: string; title: string; metadata: string }>(
        sql`SELECT id, directory, title, metadata FROM session_v2 ORDER BY id`,
      )
      expect(rows[0]).toEqual({
        id: "local",
        directory: next,
        title: old,
        metadata: JSON.stringify({
          $opencode_experimental_cwd: { environment: { id: "local" }, absolute: next.replaceAll("/", "\\") },
          custom: old,
        }),
      })
      expect(rows[1]).toEqual({ id: "remote", directory: old, title: old, metadata })
      yield* db.run(sql`UPDATE session_v2 SET directory = ${old} WHERE id = 'local'`)
      yield* relocate(db, moved)
      expect(yield* db.all(sql`SELECT directory FROM session_v2 WHERE id='local'`)).toEqual([{ directory: old }])
    }).pipe(Effect.provide(Database.layer()), Effect.provideService(Global.Service, Global.make())),
  )
})

test.skipIf(process.platform !== "win32")(
  "the file database only loads its own verified relocation manifest",
  async () => {
    await using tmp = await tmpdir()
    const root = path.join(tmp.path, "带 空格", "OpenCodeData")
    const data = path.join(root, "share", "opencode")
    const state = path.join(root, "state", "opencode")
    await mkdir(data, { recursive: true })
    await mkdir(state, { recursive: true })
    await writeFile(path.join(root, ".opencode-id"), id)
    await writeFile(path.join(state, "relocations.json"), map)
    const lookup = (name: string) =>
      Effect.runPromise(
        Database.Service.use((database) => Effect.succeed(database.relocate?.(old))).pipe(
          Effect.provide(Database.layer({ path: name })),
          Effect.provideService(Global.Service, Global.make({ data, state })),
        ),
      )
    expect(await lookup("opencode.db")).toBe(path.join(data, "scratch", uuid))
    expect(await lookup("other.db")).toBeUndefined()
    expect(await lookup(":memory:")).toBeUndefined()
    await writeFile(path.join(root, ".opencode-id"), "c".repeat(32))
    expect(() => Relocations.read(state, data)).toThrow()
  },
)
