import { SystemPart } from "@opencode/ai/effect"
import type { SessionHooks } from "@opencode/plugin/effect/session"
import { TravelSkyPrompt } from "../../travelsky/prompt.js"
import { define } from "@opencode/plugin/effect/plugin"
import { Effect, Schedule, Stream } from "effect"
import { Credential } from "../../credential.js"
import { Model } from "../../model.js"
import { TravelSkyAuth } from "../../travelsky/auth.js"
import type { PluginInternal } from "../internal.js"

export const TravelSkyPlugin = define({
  id: "opencode.provider.travelsky",
  effect: Effect.fn(function* (ctx) {
    const auth = yield* TravelSkyAuth.Service
    const loaded = { current: yield* auth.snapshot() }
    if (!loaded.current.status.enabled) return

    yield* ctx.integration.transform((integrations) => {
      for (const item of integrations.list()) integrations.remove(item.id)
    })
    yield* ctx.provider.transform((providers) => {
      for (const item of providers.list()) providers.remove(item.provider.id)
      if (!loaded.current.status.authenticated) return
      const models = loaded.current.models.flatMap((provider) =>
        provider.models.map((model) => ({ ...model, baseURL: model.baseURL ?? provider.baseURL })),
      )
      if (!models.length) return
      const titles = new Set<string>()
      const repeated = new Set<string>()
      for (const model of models) {
        if (titles.has(model.name)) repeated.add(model.name)
        titles.add(model.name)
      }
      providers.update("travelSky", (provider) => {
        provider.name = "TravelSky"
        provider.activation = "enabled"
        provider.package = "@opencode/ai/providers/openai-compatible"
        provider.settings = { provider: "travelSky" }
      })
      for (const model of models) {
        providers.models.update("travelSky", model.selection, (draft) => {
          draft.modelID = Model.ID.make(model.id)
          draft.name = repeated.has(model.name) ? model.name + " · " + model.selection.slice(-8) : model.name
          draft.family = Model.Family.make(TravelSkyPrompt.family(model) ?? model.id.toLowerCase())
          draft.capabilities = { tools: true, input: ["text", "image", "pdf"], output: ["text"] }
          draft.limit = { context: model.contextLength ?? 32_000, output: model.maxTokens ?? 8_192 }
          // Model settings are returned by model.list. Apply secrets only at the HTTP boundary.
          draft.settings = { baseURL: model.baseURL }
        })
      }
    })

    const prompt = (event: SessionHooks["context"]) =>
      Effect.gen(function* () {
        if (event.model.providerID !== "travelSky") return
        const model = loaded.current.models
          .flatMap((provider) => provider.models)
          .find((model) => model.selection === event.model.id)
        const template = model && TravelSkyPrompt.instructions(model)
        if (template && !(yield* ctx.agent.get({ agentID: event.agent })).data.system)
          event.system.push(SystemPart.make(template))
        event.system.push(
          SystemPart.make("IMPORTANT: Your response must ALWAYS strictly follow the same major language as the user."),
        )
      }).pipe(Effect.catch(() => Effect.void))
    yield* ctx.session.hook("context", prompt)
    yield* ctx.session.hook("compaction", prompt)
    yield* ctx.session.hook("generate", prompt)

    const refresh = Effect.fn("TravelSkyPlugin.refresh")(function* () {
      const next = yield* auth.snapshot()
      if (JSON.stringify(next) === JSON.stringify(loaded.current)) return
      loaded.current = next
      yield* ctx.provider.reload()
    })
    const authorized = Effect.fn("TravelSkyPlugin.authorized")(function* (ref: Model.Ref) {
      yield* refresh()
      if (!loaded.current.status.authenticated)
        return yield* Effect.die(new Error("TravelSky login required. Sign in again to continue."))
      const route = TravelSkyAuth.route(loaded.current, ref)
      if (!route) return yield* Effect.die(new Error("This model is not available in your TravelSky account."))
      return route
    })
    // A running Session can keep a route resolved before the latest sign-in.
    yield* ctx.session.hook("model.request", (event) =>
      Effect.gen(function* () {
        const route = yield* authorized(event.model)
        event.baseURL = route.baseURL
      }),
    )
    yield* ctx.session.hook("http.request", (event) =>
      Effect.gen(function* () {
        const route = yield* authorized(event.model)
        const url = new URL(event.request.url)
        const base = new URL(route.baseURL)
        if (url.origin !== base.origin || !url.pathname.startsWith(base.pathname.replace(/\/+$/, "") + "/"))
          return yield* Effect.die(new Error("Unexpected TravelSky model endpoint."))
        event.request.headers.delete("authorization")
        if (route.apiKey) event.request.headers.set("authorization", `Bearer ${route.apiKey}`)
      }),
    )
    yield* ctx.event
      .subscribe({ types: [Credential.Event.Updated.type] })
      .pipe(Stream.runForEach(refresh), Effect.forkScoped({ startImmediately: true }))
    yield* refresh().pipe(Effect.repeat(Schedule.spaced("60 seconds")), Effect.forkScoped)
  }),
} satisfies PluginInternal.InternalPlugin)
