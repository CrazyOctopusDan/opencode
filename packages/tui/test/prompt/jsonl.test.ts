import { expect, test } from "bun:test"
import { pathToFileURL } from "node:url"
import { parsePromptHistory } from "../../src/prompt/history"
import { MAX_FRECENCY_ENTRIES, parseFrecency } from "../../src/prompt/frecency"
import { MAX_STASH_ENTRIES, parsePromptStash } from "../../src/prompt/stash"

test("stash JSONL skips corruption and retains newest entries", () => {
  const entries = Array.from({ length: MAX_STASH_ENTRIES + 2 }, (_, index) =>
    JSON.stringify({ prompt: { text: String(index), files: [], agents: [], pasted: [] }, timestamp: index }),
  )
  entries.splice(2, 0, "broken")
  const result = parsePromptStash(entries.join("\n"))
  expect(result).toHaveLength(MAX_STASH_ENTRIES)
  expect(result[0]?.prompt.text).toBe("2")
})

test("frecency JSONL skips corruption, keeps latest path state, and limits entries", () => {
  const entries = Array.from({ length: MAX_FRECENCY_ENTRIES + 1 }, (_, index) =>
    JSON.stringify({ path: String(index), frequency: 1, lastOpen: index }),
  )
  entries.push("broken", JSON.stringify({ path: "1000", frequency: 2, lastOpen: 2000 }))
  const result = parseFrecency(entries.join("\n"))
  expect(result).toHaveLength(MAX_FRECENCY_ENTRIES)
  expect(result[0]).toEqual({ path: "1000", frequency: 2, lastOpen: 2000 })
  expect(result.some((entry) => entry.path === "0")).toBe(false)
})

test("history and stash relocate local media but preserve the server and original prompt text", () => {
  const path = "C:/old/state/opencode/prompt-media/a.jpg"
  const target = "D:/新 目录/state/opencode/prompt-media/a.jpg"
  const uri = "file:///" + path
  const prompt = {
    text: path,
    files: [
      { path, uri },
      { uri, server: "https://example.test" },
    ],
    pasted: [],
  }
  const move = (file: string) => (file === path ? target : file)
  const history = parsePromptHistory(JSON.stringify(prompt), move)
  const stash = parsePromptStash(JSON.stringify({ prompt, timestamp: 1 }), move)
  expect(history[0]).toEqual({ ...prompt, files: [{ path: target, uri: pathToFileURL(target).href }, prompt.files[1]] })
  expect(stash[0]?.prompt).toEqual(history[0])
})
