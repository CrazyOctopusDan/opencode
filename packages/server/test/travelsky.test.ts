import { expect } from "bun:test"
import { OpenCode } from "@opencode/client"
import { Context, Effect, Layer, Schedule } from "effect"
import { HttpEffect, HttpRouter, HttpServer } from "effect/http"
import { tmpdirScoped } from "../../core/test/fixture/tmpdir"
import { it } from "../../core/test/lib/effect"
import { createRoutes } from "../src/routes"
import { settings } from "../src/travelsky"

it.live("company login uses the generated client while retaining native server authentication", () =>
  Effect.gen(function* () {
    const tmp = yield* tmpdirScoped("travelsky-server-")
    const requests: Request[] = []
    const context = yield* Layer.build(
      createRoutes({
        password: "local-password",
        database: { path: ":memory:" },
        fs: { filewatcher: false },
        config: { directory: tmp.path, project: false },
        travelsky: settings({ OPENCODE_TEMPO_BASE_URL: "https://tempo.example" }),
        fetch: Object.assign(
          async (input: string | URL | Request, init?: RequestInit) => {
            const request = new Request(input, init)
            requests.push(request.clone())
            if (request.url === "https://tempo.example/ai/data/api/auth/login")
              return Response.json({ success: true, data: { token: "company-token" } })
            if (request.url === "https://tempo.example/ai/data/api/llm/list")
              return Response.json({
                success: true,
                data: [
                  { id: 9, model: "same", provider: "alpha", apiBase: "https://alpha.example/v1", apiKey: "alpha-key" },
                  { id: 9, model: "same", provider: "beta", apiBase: "https://beta.example/v1", apiKey: "beta-key" },
                  {
                    id: 10,
                    model: "same",
                    provider: "alpha",
                    apiBase: "https://other.example/v1",
                    apiKey: "other-key",
                  },
                  { model: "Qwen3", provider: "company", apiBase: "https://models.example/v1", apiKey: "model-key" },
                ],
              })
            if (request.url === "https://alpha.example/v1/chat/completions")
              return Response.json({ error: { message: "Denied" } }, { status: 401 })
            if (
              ["https://models.example/v1/chat/completions", "https://beta.example/v1/chat/completions"].includes(
                request.url,
              )
            )
              return new Response(
                'data: {"choices":[{"index":0,"delta":{"content":"Hello"},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n',
                { headers: { "content-type": "text/event-stream" } },
              )
            throw new Error(`Unexpected outgoing request: ${request.url}`)
          },
          { preconnect: fetch.preconnect },
        ),
      }).pipe(Layer.provide(HttpServer.layerServices)),
    )
    const handler = Context.get(context, HttpRouter.HttpRouter)
      .asHttpEffect()
      .pipe(HttpEffect.toWebHandlerWith(context))
    const client = OpenCode.make({
      baseUrl: "http://opencode.local",
      headers: { authorization: `Basic ${btoa("opencode:local-password")}` },
      fetch: Object.assign((input: string | URL | Request, init?: RequestInit) => handler(new Request(input, init)), {
        preconnect: fetch.preconnect,
      }),
    })
    yield* Effect.promise(async () => {
      expect((await handler(new Request("http://opencode.local/api/experimental/travelsky/status"))).status).toBe(401)
      expect(await client.experimental.travelsky.status()).toMatchObject({ enabled: true, authenticated: false })
      const logged = await client.experimental.travelsky.login({ username: "user", password: "plain-password" })
      expect(logged).toMatchObject({ enabled: true, authenticated: true, username: "user" })
      expect(JSON.stringify(logged)).not.toContain("company-token")
      expect(JSON.stringify(logged)).not.toContain("plain-password")
      const outbound = await requests[0].text()
      expect(outbound).toContain('"enPasswd"')
      expect(outbound).not.toContain("plain-password")
      expect(await client.experimental.travelsky.status()).toMatchObject({ authenticated: true })
      expect(requests.at(-1)?.headers.get("cookie")).toBe("crowd.token_key=company-token")
    })
    const location = { directory: tmp.path }
    const catalog = yield* Effect.promise(() => client.model.list({ location })).pipe(
      Effect.repeat({
        until: (result) => result.data.length > 0,
        schedule: Schedule.spaced("25 millis").pipe(Schedule.upTo({ duration: "3 seconds" })),
      }),
    )
    expect(catalog.data.map((model) => model.modelID)).toEqual(["same", "same", "same", "Qwen3"])
    expect(new Set(catalog.data.map((model) => model.id)).size).toBe(4)
    expect(JSON.stringify(catalog)).not.toContain("beta-key")
    expect(JSON.stringify(catalog)).not.toContain("model-key")
    expect(requests.every((request) => new URL(request.url).origin === "https://tempo.example")).toBe(true)
    yield* Effect.promise(async () => {
      await expect(
        client.experimental.generate.text({ model: { providerID: "travelSky", id: "same" }, prompt: "No" }),
      ).rejects.toBeDefined()
      expect(requests.every((request) => new URL(request.url).origin === "https://tempo.example")).toBe(true)
      const before = requests.length
      await expect(
        client.experimental.generate.text({
          model: { providerID: "travelSky", id: catalog.data[0].id },
          prompt: "Denied",
        }),
      ).rejects.toBeDefined()
      expect(requests.slice(before).map((request) => request.url)).toEqual([
        "https://alpha.example/v1/chat/completions",
      ])
      expect(requests[before].headers.get("authorization")).toBe("Bearer alpha-key")
      expect(await requests[before].json()).toMatchObject({ model: "same" })
      await client.experimental.generate.text({
        model: { providerID: "travelSky", id: catalog.data[1].id },
        prompt: "Hello",
      })
      const second = requests.find((request) => request.url === "https://beta.example/v1/chat/completions")
      expect(second?.headers.get("authorization")).toBe("Bearer beta-key")
      expect(await second?.json()).toMatchObject({ model: "same" })
      const output = await client.experimental.generate.text({
        model: { providerID: "travelSky", id: "Qwen3" },
        prompt: "Hello",
      })
      expect(output.text).toBe("Hello")
      const completion = requests.find((request) => request.url === "https://models.example/v1/chat/completions")
      expect(completion?.headers.get("authorization")).toBe("Bearer model-key")
      expect(completion?.headers.has("cookie")).toBe(false)
      expect(await client.credential.list()).toEqual([])
      await expect(
        client.credential.create({ integrationID: "travelsky-login", value: { type: "key", key: "imported-token" } }),
      ).rejects.toMatchObject({ _tag: "InvalidRequestError", field: "integrationID" })
      expect(await client.experimental.travelsky.status()).toMatchObject({ authenticated: true, username: "user" })
      const other = await client.credential.create({
        integrationID: "other",
        value: { type: "key", key: "other-key" },
      })
      expect(await client.credential.list()).toEqual([other])
      expect(await client.experimental.travelsky.logout()).toMatchObject({ authenticated: false })
      expect(await client.experimental.travelsky.status()).toMatchObject({ authenticated: false })
      expect(await client.credential.list()).toEqual([other])
    })
  }),
)
