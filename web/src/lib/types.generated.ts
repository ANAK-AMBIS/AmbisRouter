// Generated from crates/shared/src/lib.rs by `cargo test -p ambis-shared --features ts export_types`.
// Mirrors the serialized JSON shapes of the Rust DTOs; do not edit by hand.

export type Format = "OpenAI" | "OpenAiResponses" | "Claude" | "Gemini" | "GeminiCli" | "Antigravity" | "Vertex" | "Kiro" | "Commandcode" | "Ollama";

export interface Settings {
  [key: string]: unknown,
  requireApiKey?: boolean,
  comboStrategy?: string,
  comboStickyRoundRobinLimit?: number,
  /**
 * Default `true`: instalasi baru tidak membuka `/v1` tanpa API key.
 */
require_api_key: boolean,
  combo_strategy: string,
  combo_sticky_round_robin_limit: number,
}

export interface Connection {
  authType?: string,
  isActive?: boolean,
  id: string,
  provider: string,
  auth_type: string,
  name: string | null,
  email: string | null,
  priority: number,
  is_active: boolean,
  data: unknown,
}

export interface ProviderNode {
  type?: string | null,
  baseUrl?: string | null,
  apiType?: string | null,
  id: string,
  node_type: string | null,
  name: string | null,
  base_url: string | null,
  api_type: string | null,
}

export interface ApiKey {
  machineId?: string | null,
  is_active?: boolean,
  accessRestricted?: boolean,
  accessAllow?: Array<string>,
  id: string,
  key: string,
  name: string | null,
  machine_id: string | null,
  isActive: boolean,
  access_restricted: boolean,
  access_allow: Array<string>,
}

export interface Combo {
  id: string,
  name: string,
  kind: string | null,
  models: Array<string>,
}

export interface Snapshot {
  customModels?: Array<unknown>,
  disabledModels?: { [key: string]: Array<string> },
  mitmAlias?: { [key: string]: string },
  proxyPools?: Array<unknown>,
  usageHistory?: Array<unknown>,
  requestDetails?: Array<unknown>,
  settings: Settings,
  connections: Array<Connection>,
  nodes: Array<ProviderNode>,
  api_keys: Array<ApiKey>,
  combos: Array<Combo>,
  aliases: { [key in string]?: string },
  pricing: unknown,
  custom_models: Array<unknown>,
  disabled_models: { [key in string]?: Array<string> },
  mitm_alias: { [key in string]?: string },
  proxy_pools: Array<unknown>,
  usage_history: Array<unknown>,
  request_details: Array<unknown>,
}

export interface Credentials {
  api_key: string | null,
  access_token: string | null,
  refresh_token: string | null,
  copilot_token: string | null,
  project_id: string | null,
  /**
 * `providerSpecificData` mentah (Bedrock/Vertex/Azure/Codex ...).
 */
provider_specific: unknown,
}

export interface ProviderRequest {
  provider: string,
  model: string,
  body: unknown,
  base_url: string,
  credentials: Credentials | null,
  target_format: Format,
}

export interface Route {
  provider: string,
  model: string,
  combo_name: string | null,
}

export interface UsageEvent {
  ts_ms: number,
  model: string,
  provider: string,
  connection_id: string | null,
  status: number,
  latency_ms: number,
  prompt_tokens: number,
  completion_tokens: number,
  /**
 * Bagian dari `prompt_tokens` yang dilayani dari cache provider (prompt caching).
 * 0 bila provider tidak melapor. `default` agar JSONL lama tetap terbaca.
 */
cached_tokens: number,
  /**
 * Taksiran token input yang dihemat Token Saver untuk request ini (0 bila mati).
 */
saved_tokens: number,
}
