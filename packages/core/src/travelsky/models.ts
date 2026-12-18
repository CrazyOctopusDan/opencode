export * as TempoModels from "./models.js"

import { createHash } from "node:crypto"

type PolicyModel = {
  selection: string
  id: string
  name: string
  baseURL?: string
  apiKey?: string
  contextLength?: number
  maxTokens?: number
}

type PolicyProvider = {
  id: string
  name?: string
  baseURL: string
  apiKey?: string
  models: PolicyModel[]
}

function asArray(value: unknown) {
  if (Array.isArray(value)) return value
  if (value && typeof value === "object") {
    const obj = value as Record<string, unknown>
    if (Array.isArray(obj.data)) return obj.data
    if (obj.data && typeof obj.data === "object") {
      const nested = obj.data as Record<string, unknown>
      if (Array.isArray(nested.providers)) return nested.providers
      if (Array.isArray(nested.models)) return nested.models
      if (Array.isArray(nested.list)) return nested.list
      if (Array.isArray(nested.records)) return nested.records
      if (Array.isArray(nested.rows)) return nested.rows
    }
    if (Array.isArray(obj.providers)) return obj.providers
    if (Array.isArray(obj.models)) return obj.models
    if (Array.isArray(obj.list)) return obj.list
    if (Array.isArray(obj.records)) return obj.records
    if (Array.isArray(obj.rows)) return obj.rows
  }
  return []
}

function normalizeModel(item: Record<string, unknown>, provider: string, fallback: string) {
  const companyRow = typeof item.provider === "string" || typeof item.apiBase === "string"
  const model = [item.model, item.model_id, item.modelId, item.modelCode, item.code].find(
    (value) => typeof value === "string" && value.length > 0,
  )
  const id =
    typeof model === "string"
      ? model
      : companyRow
        ? undefined
        : [item.id, item.name].find((value) => typeof value === "string" && value.length > 0)
  if (typeof id !== "string") return
  const title = [
    item.title,
    item.titile,
    companyRow ? undefined : item.name,
    companyRow ? undefined : item.modelName,
  ].find((value) => typeof value === "string" && value.length > 0)
  const apiKey = typeof item.apiKey === "string" && item.apiKey.length > 0 ? item.apiKey : undefined
  const baseURL =
    typeof item.apiBase === "string" && item.apiBase.length > 0
      ? item.apiBase
      : typeof item.baseURL === "string" && item.baseURL.length > 0
        ? item.baseURL
        : typeof item.baseUrl === "string" && item.baseUrl.length > 0
          ? item.baseUrl
          : undefined
  const contextLength =
    typeof item.contextLength === "number" && Number.isFinite(item.contextLength) && item.contextLength > 0
      ? Math.floor(item.contextLength)
      : undefined
  const completion = item.completionOptions
  const completionMax =
    completion && typeof completion === "object" ? (completion as Record<string, unknown>).maxTokens : undefined
  const maxTokens =
    typeof completionMax === "number" && Number.isFinite(completionMax) && completionMax > 0
      ? Math.floor(completionMax)
      : undefined
  // The catalog key identifies an entitlement, not the upstream model. Never include rotating credentials.
  const row =
    typeof item.id === "string" && item.id ? item.id : Number.isSafeInteger(item.id) ? String(item.id) : undefined
  const source = typeof item.provider === "string" ? item.provider : undefined
  const identity = JSON.stringify([provider, source, id, row, row ? undefined : (baseURL ?? fallback)])
  const suffix = createHash("sha256").update(identity).digest("hex").slice(0, 24)
  return {
    selection: id + "~ts-" + suffix,
    id,
    name: typeof title === "string" ? title : id,
    ...(baseURL ? { baseURL } : {}),
    ...(apiKey ? { apiKey } : {}),
    ...(contextLength ? { contextLength } : {}),
    ...(maxTokens ? { maxTokens } : {}),
  }
}

function hasModel(input: PolicyModel | undefined): input is PolicyModel {
  return !!input
}

function normalizeProvider(item: Record<string, unknown>, fallbackBaseURL: string): PolicyProvider | undefined {
  const providerID = [
    Number.isSafeInteger(item.id) ? String(item.id) : item.id,
    item.provider,
    item.provider_id,
    item.providerId,
    item.vendor,
    item.channel,
  ].find((value) => typeof value === "string" && value.length > 0)
  const providerName = [item.name, item.providerName, item.vendorName].find(
    (value) => typeof value === "string" && value.length > 0,
  )
  const rawURL = [item.apiBase, item.baseURL, item.baseUrl, item.base_url, item.api, item.url].find(
    (value) => typeof value === "string" && value.length > 0,
  )
  const baseURL = typeof rawURL === "string" ? rawURL : fallbackBaseURL
  const apiKey = typeof item.apiKey === "string" && item.apiKey.length > 0 ? item.apiKey : undefined

  const modelsSource = (item.models ?? item.modelList ?? item.model_list ?? item.children) as unknown
  const channel = typeof providerID === "string" ? providerID : "tempo"
  const models = asArray(modelsSource)
    .map((entry) =>
      entry && typeof entry === "object"
        ? normalizeModel(entry as Record<string, unknown>, channel, baseURL)
        : undefined,
    )
    .filter(hasModel)
  if (models.length === 0) return

  return {
    id: channel,
    name: typeof providerName === "string" ? providerName : "Tempo",
    baseURL,
    ...(apiKey ? { apiKey } : {}),
    models,
  }
}

export function normalizePolicy(payload: unknown, baseURL: string): PolicyProvider[] {
  const obj = payload && typeof payload === "object" ? (payload as Record<string, unknown>) : undefined
  // asArray already unwraps data. Expanding both envelopes duplicates every returned entitlement.
  const rows = [payload, obj?.result, obj?.payload].map(asArray).find((items) => items.length) ?? []
  const company = rows.some(
    (item) =>
      item && (typeof item.provider === "string" || typeof item.apiBase === "string" || typeof item.model === "string"),
  )
  const providers: PolicyProvider[] = []
  let flat: PolicyProvider | undefined
  for (const item of rows) {
    if (!item || typeof item !== "object") continue
    if (item.models ?? item.modelList ?? item.model_list ?? item.children) {
      const nested = normalizeProvider(item, baseURL)
      if (nested) providers.push(nested)
      flat = undefined
      continue
    }
    if (
      company &&
      typeof item.provider !== "string" &&
      typeof item.apiBase !== "string" &&
      typeof item.model !== "string"
    )
      continue
    const model = normalizeModel(item, "travelSky", baseURL)
    if (!model) continue
    if (!flat) {
      flat = { id: "travelSky", name: "travelSky", baseURL, models: [] }
      providers.push(flat)
    }
    flat.models.push(model)
  }
  // Without a distinct row ID or endpoint, choosing either key would silently select someone else's route.
  const counts = new Map<string, number>()
  for (const { models } of providers)
    for (const model of models) counts.set(model.selection, (counts.get(model.selection) ?? 0) + 1)
  return providers
    .map((provider) => ({ ...provider, models: provider.models.filter((model) => counts.get(model.selection) === 1) }))
    .filter((provider) => provider.models.length)
}

export function wireID(selection: string) {
  return selection.replace(/~ts-[0-9a-f]{24}$/, "")
}
