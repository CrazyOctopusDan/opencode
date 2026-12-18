import { ai, AI, Message } from "@opencode/ai/effect"
import { describe, expect } from "bun:test"
import { Cause, Effect, Exit, Layer, Stream } from "effect"
import { HttpClient, HttpClientRequest, HttpClientResponse } from "effect/http"
import { Agent } from "@opencode/schema/agent"
import { Socket } from "effect/socket"
import { Location } from "../../src/location"
import { Session } from "../../src/session"
import { SessionRunnerModel } from "../../src/session/runner/model"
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
                ...(rotated
                  ? []
                  : [
                      {
                        id: "database-id",
                        provider: "second",
                        model: "dsv4-flash",
                        title: "DeepSeek",
                        apiBase: "https://second.example/v1",
                        apiKey: "second-key",
                        contextLength: 16000,
                      },
                      {
                        id: "third-id",
                        provider: "company",
                        model: "dsv4-flash",
                        title: "DeepSeek",
                        apiBase: "https://third.example/v1",
                        apiKey: "third-key",
                      },
                    ]),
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
      expect(listed).toHaveLength(3)
      expect(new Set(listed.map((item) => item.id)).size).toBe(3)
      expect(new Set(listed.map((item) => item.name)).size).toBe(3)
      expect(listed[1].limit.context).toBe(16000)
      expect(yield* models.get(listed[0].providerID, Model.ID.make("dsv4-flash"))).toBeUndefined()
      expect(listed[0]).toMatchObject({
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
      const runner = yield* SessionRunnerModel.Service
      const legacy = {
        ...session,
        model: Model.Ref.make({ providerID: listed[0].providerID, id: Model.ID.make("dsv4-flash") }),
      }
      expect(Exit.isFailure(yield* runner.select(legacy, () => models.available()).pipe(Effect.exit))).toBe(true)
      const request = {
        sessionID: session.id,
        agent: Agent.ID.make("build"),
        model: Model.Ref.make({ providerID: Provider.ID.make("travelSky"), id: listed[0].id }),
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
      const send = (model = resolved) =>
        Effect.gen(function* () {
          const prepared = yield* service.primary({
            session,
            agent: request.agent,
            model,
            system: [],
            messages: [Message.user("Hello")],
          })
          return yield* ai.stream(prepared.request, prepared.options).pipe(Stream.runCollect)
        }).pipe(Effect.provide(AI.layer.pipe(Layer.fresh)), Effect.provideService(HttpClient.HttpClient, wire))
      expect((yield* send()).find((event) => event.type === "finish")?.reason).toBe("stop")
      expect(sent[0].url).toBe("https://models.example/v1/chat/completions")
      expect(sent[0].headers.get("authorization")).toBe("Bearer model-key")
      const second = yield* resolver.resolveModel(listed[1])
      yield* send(second)
      yield* send(yield* resolver.resolveModel(listed[2]))
      for (const [index, name] of ["models", "second", "third"].entries()) {
        expect(sent[index].url).toBe("https://" + name + ".example/v1/chat/completions")
        expect(sent[index].headers.get("authorization")).toBe("Bearer " + (index === 0 ? "model" : name) + "-key")
        expect(yield* Effect.promise(() => sent[index].json())).toMatchObject({ model: "dsv4-flash" })
      }
      yield* auth.login({ username: "renewed", password: "password" })
      expect((yield* send()).find((event) => event.type === "finish")?.reason).toBe("stop")
      expect(sent[3].url).toBe("https://renewed.example/v1/chat/completions")
      expect(sent[3].headers.get("authorization")).toBe("Bearer new-key")
      expect(Exit.isFailure(yield* send(second).pipe(Effect.exit))).toBe(true)
      expect(sent).toHaveLength(4)
      expect((yield* models.get(listed[0].providerID, Model.ID.make("dsv4-flash")))?.id).toBe(listed[0].id)
      expect((yield* runner.select(legacy, () => models.available())).info.id).toBe(listed[0].id)
      const revoked = { ...session, model: Model.Ref.make({ providerID: listed[1].providerID, id: listed[1].id }) }
      expect(Exit.isFailure(yield* runner.select(revoked, () => models.available()).pipe(Effect.exit))).toBe(true)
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
