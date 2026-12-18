import { ai, AI, Message } from "@opencode/ai/effect"
import { describe, expect } from "bun:test"
import { Cause, Effect, Exit, Layer, Stream } from "effect"
import { HttpClient, HttpClientRequest, HttpClientResponse } from "effect/http"
import { Agent } from "@opencode/schema/agent"
import { Socket } from "effect/socket"
import { Location } from "../../src/location"
import { Session } from "../../src/session"
import { SessionModelRequest } from "../../src/session/model-request"
import { SessionModelTransport } from "../../src/session/model-transport"
import { ModelResolver } from "../../src/model-resolver"
import { Model } from "../../src/model"
import { Provider } from "../../src/provider"
import { Integration } from "../../src/integration"
import { Plugin } from "../../src/plugin"
import { PluginHost } from "../../src/plugin/host"
import { PluginHooks } from "../../src/plugin/hooks"
import { TravelSkyPlugin } from "../../src/plugin/provider/travelsky"
import { TravelSkyAuth } from "../../src/travelsky/auth"
import { TempoApi } from "../../src/travelsky/api"
import { PluginTestLayer } from "../plugin/fixture"
import { testEffect } from "../lib/effect"

const http = HttpClient.make((request) => {
  const rotated = request.headers.cookie === "crowd.token_key=renewed-token"
  const login = request.body._tag === "Uint8Array" && new TextDecoder().decode(request.body.body).includes('"renewed"')
  return Effect.succeed(
    HttpClientResponse.fromWeb(
      request,
      Response.json(
        request.url.endsWith("auth/login")
          ? { success: true, data: { token: login ? "renewed-token" : "login-token" } }
          : {
              success: true,
              data: [
                {
                  id: "database-id",
                  provider: "company",
                  model: "dsv4-flash",
                  title: "DeepSeek",
                  apiBase: rotated ? "https://renewed.example/v1" : "https://models.example/v1",
                  apiKey: rotated ? "new-key" : "model-key",
                  contextLength: 64000,
                  completionOptions: { maxTokens: 4096 },
                },
              ],
            },
      ),
    ),
  )
})
const it = testEffect(
  TravelSkyAuth.layer(TempoApi.settings({ OPENCODE_TEMPO_BASE_URL: "https://tempo.example" })).pipe(
    Layer.provide(Layer.succeed(HttpClient.HttpClient, http)),
    Layer.provideMerge(PluginTestLayer),
    Layer.merge(SessionModelTransport.layer.pipe(Layer.provide(Socket.layerWebSocketConstructorGlobal))),
  ),
)

describe("TravelSky provider on the v2 plugin host", () => {
  it.effect("enforces the company catalog and denies a resolved route after logout", () =>
    Effect.gen(function* () {
      const auth = yield* TravelSkyAuth.Service
      const plugin = yield* Plugin.Service
      const providers = yield* Provider.Service
      const models = yield* Model.Service
      const integrations = yield* Integration.Service
      const hooks = yield* PluginHooks.Service
      yield* auth.login({ username: "user", password: "password" })
      yield* providers.transform((catalog) => {
        catalog.update(Provider.ID.make("other"), (provider) => {
          provider.activation = "enabled"
        })
        catalog.models.update(Provider.ID.make("other"), Model.ID.make("custom"), (model) => {
          model.enabled = true
        })
      })
      const host = yield* PluginHost.make(plugin, "travelsky-test")
      yield* TravelSkyPlugin.effect(host)
      expect((yield* providers.all()).map((provider) => provider.id)).toEqual([Provider.ID.make("travelSky")])
      expect(yield* integrations.list()).toEqual([])
      const listed = yield* models.available()
      expect(listed).toHaveLength(1)
      expect(listed[0]).toMatchObject({
        id: "dsv4-flash",
        modelID: "dsv4-flash",
        providerID: "travelSky",
        family: "deepseek",
        limit: { context: 64000, output: 4096 },
        settings: { baseURL: "https://models.example/v1" },
      })
      expect(JSON.stringify(listed)).not.toContain("login-token")
      expect(JSON.stringify(listed)).not.toContain("model-key")
      const sessions = yield* Session.Service
      const location = yield* Location.Service
      const session = yield* sessions.create({ location: Location.Ref.make({ directory: location.directory }) })
      const request = {
        sessionID: session.id,
        agent: Agent.ID.make("build"),
        model: Model.Ref.make({ providerID: Provider.ID.make("travelSky"), id: Model.ID.make("dsv4-flash") }),
        kind: "primary" as const,
        headers: {},
      }
      expect((yield* hooks.trigger("session", "model.request", request)).baseURL).toBe("https://models.example/v1")
      const resolver = yield* ModelResolver.Service.pipe(Effect.provide(Layer.fresh(ModelResolver.layer)))
      const resolved = yield* resolver.resolveModel(listed[0])
      const service = yield* SessionModelRequest.Service.pipe(Effect.provide(SessionModelRequest.layer))
      const sent: Request[] = []
      const wire = HttpClient.make((request) =>
        Effect.gen(function* () {
          sent.push(yield* HttpClientRequest.toWeb(request).pipe(Effect.orDie))
          return HttpClientResponse.fromWeb(
            request,
            new Response(
              'data: {"choices":[{"index":0,"delta":{"content":"Hello"},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n',
              { headers: { "content-type": "text/event-stream" } },
            ),
          )
        }),
      )
      const send = Effect.gen(function* () {
        const prepared = yield* service.primary({
          session,
          agent: request.agent,
          model: resolved,
          system: [],
          messages: [Message.user("Hello")],
        })
        return yield* ai.stream(prepared.request, prepared.options).pipe(Stream.runCollect)
      }).pipe(Effect.provide(AI.layer.pipe(Layer.fresh)), Effect.provideService(HttpClient.HttpClient, wire))
      expect((yield* send).find((event) => event.type === "finish")?.reason).toBe("stop")
      expect(sent[0].url).toBe("https://models.example/v1/chat/completions")
      expect(sent[0].headers.get("authorization")).toBe("Bearer model-key")
      yield* auth.login({ username: "renewed", password: "password" })
      expect((yield* send).find((event) => event.type === "finish")?.reason).toBe("stop")
      expect(sent[1].url).toBe("https://renewed.example/v1/chat/completions")
      expect(sent[1].headers.get("authorization")).toBe("Bearer new-key")
      const redirected = new Request("https://other.example/v1/chat/completions")
      expect(
        Exit.isFailure(
          yield* hooks.trigger("session", "http.request", { ...request, request: redirected }).pipe(Effect.exit),
        ),
      ).toBe(true)
      expect(redirected.headers.has("authorization")).toBe(false)
      yield* auth.logout()
      const result = yield* hooks.trigger("session", "model.request", request).pipe(Effect.exit)
      expect(Exit.isFailure(result)).toBe(true)
      if (Exit.isFailure(result)) expect(Cause.pretty(result.cause)).toContain("TravelSky login required")
      expect(yield* models.available()).toEqual([])
      expect(Exit.isFailure(yield* resolver.resolveModel(listed[0]).pipe(Effect.exit))).toBe(true)
    }),
  )
})
