//! Sisa kuota akun langganan, ditanyakan langsung ke providernya (`services/usage/*.js`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ambis_engine::translator::kiro_constants::resolve_default_profile_arn;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, SecondsFormat};
use reqwest::RequestBuilder;
use serde_json::{json, Map, Value};

use crate::oauth::refresh::{self, Need};
use crate::{outbound, ApiError, ApiResult, Components, Connection, Snapshot};

const TIMEOUT: Duration = Duration::from_secs(15);
/// Anthropic membatasi alamat ini dengan ketat; jawabannya juga jarang berubah.
const KEEP: Duration = Duration::from_secs(5 * 60);
const KIRO: &str = "https://codewhisperer.us-east-1.amazonaws.com/getUsageLimits";

/// `GET /api/usage/{connectionId}`; `?refresh=1` melewati ingatan lima menit.
pub async fn show(
    State(state): State<Arc<Components>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult {
    static SEEN: OnceLock<Mutex<HashMap<String, (Instant, Value)>>> = OnceLock::new();
    let seen = || SEEN.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());

    let snap = state.loader.snapshot();
    let conn = snap.connections.iter().find(|c| c.id == id).cloned();
    let conn = conn.ok_or_else(|| ApiError::not_found("koneksi tidak ditemukan"))?;
    if !query.contains_key("refresh") {
        if let Some((_, answer)) = seen().get(&id).filter(|(at, _)| at.elapsed() < KEEP) {
            return Ok(Json(answer.clone()));
        }
    }
    let conn = refresh::fresh(&state, &snap, conn, Need::IfExpiring).await;
    let answer = match (Ask { snap: &snap, conn: &conn, endpoint: state.tokens.endpoint.as_deref() }).run().await {
        Ok(answer) => {
            seen().insert(id, (Instant::now(), answer.clone()));
            answer
        }
        Err(message) => json!({ "message": message, "quotas": {} }),
    };
    Ok(Json(answer))
}

/// Provider yang bisa ditanya; daftarnya sama dengan cabang di `Ask::run`.
pub fn supported(provider: &str) -> bool {
    matches!(
        provider,
        "claude" | "codex" | "github" | "kiro" | "gemini-cli" | "codebuddy-cn" | "glm" | "glm-cn"
            | "deepseek" | "kimi" | "minimax" | "minimax-cn" | "opencode-go" | "commandcode"
    )
}

struct Ask<'a> {
    snap: &'a Snapshot,
    conn: &'a Connection,
    endpoint: Option<&'a str>,
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// Angka, atau angka dalam teks.
fn number(value: &Value) -> f64 {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).unwrap_or(0.0)
}

/// Waktu reset: ISO, detik, atau milidetik.
fn when(value: &Value) -> Value {
    let raw = value.as_str().map(str::trim).unwrap_or("");
    let at = match number(value) {
        n if n > 0.0 => DateTime::from_timestamp_millis(if n < 1e12 { (n * 1000.0) as i64 } else { n as i64 }),
        _ => DateTime::parse_from_rfc3339(raw).ok().map(|at| at.to_utc()),
    };
    match at {
        Some(at) => json!(at.to_rfc3339_opts(SecondsFormat::Secs, true)),
        // Tanggal tanpa jam, atau bentuk lain: tampilkan apa adanya.
        None if !raw.is_empty() => json!(raw),
        None => Value::Null,
    }
}

fn row(used: f64, total: f64, reset: &Value) -> Value {
    json!({
        "used": used, "total": total, "remaining": (total - used).max(0.0),
        "resetAt": when(reset), "unlimited": false,
    })
}

fn percent(used: &Value, reset: &Value) -> Value {
    row(number(used).clamp(0.0, 100.0), 100.0, reset)
}

impl Ask<'_> {
    async fn run(&self) -> Result<Value, String> {
        let (plan, quotas) = match self.conn.provider.as_str() {
            "claude" => self.claude().await?,
            "codex" => self.codex().await?,
            "github" => self.github().await?,
            "kiro" => self.kiro().await?,
            "gemini-cli" => self.gemini().await?,
            "codebuddy-cn" => self.codebuddy().await?,
            "glm" | "glm-cn" => self.glm().await?,
            "deepseek" => self.deepseek().await?,
            "kimi" => self.kimi().await?,
            "minimax" | "minimax-cn" => self.minimax().await?,
            "opencode-go" => self.opencode().await?,
            "commandcode" => self.commandcode().await?,
            _ => return Err("Provider ini belum bisa ditanya sisa kuotanya.".into()),
        };
        if quotas.is_empty() {
            return Err("Akun terhubung, tapi provider tidak melaporkan kuota.".into());
        }
        Ok(json!({ "plan": plan, "quotas": quotas }))
    }

    fn token(&self) -> &str {
        let data = &self.conn.data;
        text(data, "accessToken").or_else(|| text(data, "apiKey")).unwrap_or("")
    }

    fn get(&self, url: &str) -> RequestBuilder {
        outbound::client().get(self.endpoint.unwrap_or(url))
    }

    fn post(&self, url: &str) -> RequestBuilder {
        outbound::client().post(self.endpoint.unwrap_or(url))
    }

    async fn json(&self, request: RequestBuilder) -> Result<Value, String> {
        let request = request.header("Accept", "application/json").timeout(TIMEOUT);
        let response = outbound::send(self.snap, self.conn, request)
            .await
            .map_err(|_| "Provider tidak bisa dihubungi.".to_string())?;
        match response.status().as_u16() {
            200..=299 => response.json().await.map_err(|_| "Jawaban kuota bukan JSON.".into()),
            401 | 403 => Err("Provider menolak login ini untuk melihat kuota. Chat mungkin tetap jalan.".into()),
            429 => Err("Provider membatasi pengecekan kuota. Coba lagi beberapa menit lagi.".into()),
            status => Err(format!("Pengecekan kuota gagal (HTTP {status}).")),
        }
    }

    async fn claude(&self) -> Result<(Value, Map<String, Value>), String> {
        let request = self
            .get("https://api.anthropic.com/api/oauth/usage")
            .bearer_auth(self.token())
            .header("anthropic-beta", "oauth-2025-04-20")
            .header("anthropic-version", "2023-06-01");
        let answer = self.json(request).await?;
        let mut quotas = Map::new();
        for (key, window) in answer.as_object().into_iter().flatten() {
            let name = match key.as_str() {
                "five_hour" => "5 jam".to_string(),
                "seven_day" => "7 hari".to_string(),
                _ => match key.strip_prefix("seven_day_") {
                    Some(model) => format!("7 hari {model}"),
                    None => continue,
                },
            };
            if window["utilization"].is_number() {
                quotas.insert(name, percent(&window["utilization"], &window["resets_at"]));
            }
        }
        for limit in answer["limits"].as_array().into_iter().flatten() {
            let model = limit.pointer("/scope/model/display_name").and_then(Value::as_str).unwrap_or("");
            if limit["kind"] == "weekly_scoped" && !model.is_empty() && limit["percent"].is_number() {
                let name = format!("7 hari {}", model.to_lowercase());
                quotas.insert(name, percent(&limit["percent"], &limit["resets_at"]));
            }
        }
        Ok((json!("Claude Code"), quotas))
    }

    async fn codex(&self) -> Result<(Value, Map<String, Value>), String> {
        let request = self.get("https://chatgpt.com/backend-api/wham/usage").bearer_auth(self.token());
        let answer = self.json(request).await?;
        let mut quotas = Map::new();
        let mut add = |prefix: &str, limits: &Value| {
            for (field, short, name) in [("primary_window", "primary", "sesi"), ("secondary_window", "secondary", "mingguan")] {
                let window = if limits[field].is_object() { &limits[field] } else { &limits[short] };
                if window.is_object() {
                    let reset = if window["reset_at"].is_null() { &window["resets_at"] } else { &window["reset_at"] };
                    quotas.insert(format!("{prefix}{name}"), percent(&window["used_percent"], reset));
                }
            }
        };
        add("", if answer["rate_limit"].is_object() { &answer["rate_limit"] } else { &answer["rate_limits"] });
        add("review ", &answer["code_review_rate_limit"]);
        for extra in answer["additional_rate_limits"].as_array().into_iter().flatten() {
            let name = text(extra, "limit_name").or_else(|| text(extra, "metered_feature")).unwrap_or("lain");
            add(&format!("{name} "), if extra["rate_limit"].is_object() { &extra["rate_limit"] } else { extra });
        }
        Ok((answer["plan_type"].clone(), quotas))
    }

    async fn github(&self) -> Result<(Value, Map<String, Value>), String> {
        let request = self
            .get("https://api.github.com/copilot_internal/user")
            .header("Authorization", format!("token {}", self.token()))
            .header("User-Agent", "GitHubCopilotChat/0.38.0")
            .header("Editor-Version", "vscode/1.110.0")
            .header("X-GitHub-Api-Version", "2025-04-01");
        let answer = self.json(request).await?;
        let mut quotas = Map::new();
        for (name, quota) in answer["quota_snapshots"].as_object().into_iter().flatten() {
            let total = number(&quota["entitlement"]);
            let mut out = row(total - number(&quota["remaining"]), total, &answer["quota_reset_date"]);
            out["unlimited"] = json!(quota["unlimited"] == true);
            quotas.insert(name.replace('_', " "), out);
        }
        if quotas.is_empty() {
            // Paket gratis: `limited_user_quotas` berisi yang tersisa bulan ini.
            for (name, total) in answer["monthly_quotas"].as_object().into_iter().flatten() {
                let left = number(&answer["limited_user_quotas"][name]);
                let total = number(total);
                quotas.insert(name.clone(), row(total - left, total, &answer["limited_user_reset_date"]));
            }
        }
        let plan = text(&answer, "copilot_plan").or_else(|| text(&answer, "access_type_sku"));
        Ok((json!(plan), quotas))
    }

    async fn kiro(&self) -> Result<(Value, Map<String, Value>), String> {
        let own = &self.conn.data["providerSpecificData"];
        let method = text(own, "authMethod").unwrap_or("");
        // ARN bawaan bukan milik akun-akun ini dan akan ditolak.
        let bound = matches!(method, "api_key" | "idc" | "external_idp");
        let arn = text(own, "profileArn").or_else(|| (!bound).then(|| resolve_default_profile_arn(method)));
        let mut query = vec![("origin", "AI_EDITOR"), ("resourceType", "AGENTIC_REQUEST")];
        query.extend(arn.map(|arn| ("profileArn", arn)));
        let mut request = self.get(KIRO).query(&query).bearer_auth(self.token());
        match method {
            "api_key" => request = request.header("TokenType", "API_KEY"),
            "external_idp" => request = request.header("TokenType", "EXTERNAL_IDP"),
            _ => {}
        }
        let answer = self.json(request).await?;
        let mut quotas = Map::new();
        for item in answer["usageBreakdownList"].as_array().into_iter().flatten() {
            let name = text(item, "resourceType").unwrap_or("kredit").to_lowercase().replace('_', " ");
            let amounts = |of: &Value, reset: &Value| {
                row(number(&of["currentUsageWithPrecision"]), number(&of["usageLimitWithPrecision"]), reset)
            };
            let trial = &item["freeTrialInfo"];
            if trial.is_object() {
                quotas.insert(format!("{name} (percobaan)"), amounts(trial, &trial["freeTrialExpiry"]));
            }
            quotas.insert(name, amounts(item, &answer["nextDateReset"]));
        }
        Ok((answer["subscriptionInfo"]["subscriptionTitle"].clone(), quotas))
    }

    async fn gemini(&self) -> Result<(Value, Map<String, Value>), String> {
        let data = &self.conn.data;
        let project = text(&data["providerSpecificData"], "projectId")
            .or_else(|| text(data, "projectId"))
            .ok_or("Akun ini belum punya proyek Gemini Code Assist. Login ulang.")?;
        let request = self
            .post("https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota")
            .bearer_auth(self.token())
            .json(&json!({ "project": project }));
        let answer = self.json(request).await?;
        let mut quotas = Map::new();
        for bucket in answer["buckets"].as_array().into_iter().flatten() {
            if let (Some(model), Some(left)) = (text(bucket, "modelId"), bucket["remainingFraction"].as_f64()) {
                quotas.insert(model.into(), row((100.0 - left * 100.0).round(), 100.0, &bucket["resetTime"]));
            }
        }
        Ok((json!("Gemini CLI"), quotas))
    }

    async fn codebuddy(&self) -> Result<(Value, Map<String, Value>), String> {
        let request = self
            .post("https://copilot.tencent.com/v2/billing/meter/get-user-resource")
            .bearer_auth(self.token())
            .json(&json!({}));
        let answer = self.json(request).await?;
        let accounts = answer.pointer("/data/Response/Data/Accounts").and_then(Value::as_array);
        let mut quotas = Map::new();
        for (i, pack) in accounts.into_iter().flatten().enumerate() {
            let amount = |name: &str| {
                let precise = &pack[format!("{name}Precise")];
                number(if precise.is_null() { &pack[name] } else { precise })
            };
            // Paket isi ulang: siklusnya selesai jauh sebelum paketnya sendiri berakhir.
            let end = when(&pack["CycleEndTime"]);
            let cycle = end.as_str().and_then(|at| DateTime::parse_from_rfc3339(at).ok());
            let refills = cycle.is_some_and(|at| {
                number(&pack["DeductionEndTime"]) - at.timestamp_millis() as f64 > 2.0 * 86_400_000.0
            });
            let (used, size) = match refills {
                true => ("CycleCapacityUsed", "CycleCapacitySize"),
                false => ("CapacityUsed", "CapacitySize"),
            };
            let name = text(pack, "PackageName").unwrap_or("Paket");
            let name = if quotas.contains_key(name) { format!("{name} {}", i + 1) } else { name.to_string() };
            quotas.insert(name, row(amount(used), amount(size), &pack["CycleEndTime"]));
        }
        Ok((json!("CodeBuddy"), quotas))
    }

    async fn glm(&self) -> Result<(Value, Map<String, Value>), String> {
        let url = match self.conn.provider.as_str() {
            "glm-cn" => "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
            _ => "https://api.z.ai/api/monitor/usage/quota/limit",
        };
        let answer = self.json(self.get(url).bearer_auth(self.token())).await?;
        let mut quotas = Map::new();
        for limit in answer["data"]["limits"].as_array().into_iter().flatten() {
            let kind = text(limit, "type").unwrap_or("");
            if !matches!(kind, "TOKENS_LIMIT" | "CREDIT_LIMIT") {
                continue;
            }
            let name = match limit["unit"].as_i64() {
                Some(3) => format!("{} jam", number(&limit["number"])),
                Some(6) => "7 hari".to_string(),
                _ if kind == "TOKENS_LIMIT" => "token".to_string(),
                _ => format!("batas {}", number(&limit["number"])),
            };
            quotas.insert(name, percent(&limit["percentage"], &limit["nextResetTime"]));
        }
        Ok((answer["data"]["level"].clone(), quotas))
    }

    /// Saldo uang, bukan kuota: tidak ada batas atas maupun waktu isi ulang.
    async fn deepseek(&self) -> Result<(Value, Map<String, Value>), String> {
        let request = self.get("https://api.deepseek.com/user/balance").bearer_auth(self.token());
        let answer = self.json(request).await?;
        let mut quotas = Map::new();
        for info in answer["balance_infos"].as_array().into_iter().flatten() {
            let currency = text(info, "currency").unwrap_or("").to_uppercase();
            let balance = number(&info["total_balance"]).max(0.0);
            let mut out = row(0.0, balance, &Value::Null);
            out["currency"] = json!(currency);
            quotas.insert(format!("saldo {currency}"), out);
        }
        let plan = if answer["is_available"] == false { "Saldo habis" } else { "DeepSeek" };
        Ok((json!(plan), quotas))
    }

    async fn kimi(&self) -> Result<(Value, Map<String, Value>), String> {
        let request = self.get("https://api.kimi.com/coding/v1/usages");
        let request = match text(&self.conn.data, "apiKey") {
            Some(key) => request.header("x-api-key", key),
            None => request.bearer_auth(self.token()),
        };
        let answer = self.json(request).await?;
        let mut quotas = Map::new();
        let mut add = |name: &str, of: &Value| {
            let total = number(&of["limit"]);
            if total > 0.0 {
                let used = if of["remaining"].is_null() { number(&of["used"]) } else { total - number(&of["remaining"]) };
                let reset = ["resetTime", "reset_at", "resetAt"].iter().map(|key| &of[*key]).find(|v| !v.is_null());
                quotas.insert(name.into(), row(used, total, reset.unwrap_or(&Value::Null)));
            }
        };
        add("mingguan", &answer["usage"]);
        for limit in answer["limits"].as_array().into_iter().flatten() {
            add("batas request", &limit["detail"]);
        }
        let level = answer.pointer("/user/membership/level").and_then(Value::as_str).unwrap_or("Kimi");
        Ok((json!(level.trim_start_matches("LEVEL_").to_lowercase()), quotas))
    }

    async fn minimax(&self) -> Result<(Value, Map<String, Value>), String> {
        let urls = match self.conn.provider.as_str() {
            "minimax-cn" => [
                "https://www.minimaxi.com/v1/api/openplatform/coding_plan/remains",
                "https://api.minimaxi.com/v1/api/openplatform/coding_plan/remains",
            ],
            _ => [
                "https://www.minimax.io/v1/token_plan/remains",
                "https://api.minimax.io/v1/api/openplatform/coding_plan/remains",
            ],
        };
        let mut url = urls[0];
        let mut answer = self.json(self.get(url).bearer_auth(self.token())).await;
        if answer.is_err() {
            url = urls[1];
            answer = self.json(self.get(url).bearer_auth(self.token())).await;
        }
        let answer = answer?;
        if number(&answer["base_resp"]["status_code"]) != 0.0 {
            return Err("MiniMax menolak key ini. Kuota hanya ada untuk paket Token Plan atau Coding Plan.".into());
        }
        // Alamat lama menghitung sisa, alamat baru menghitung yang terpakai.
        let counts_left = url.contains("/coding_plan/");
        let mut quotas = Map::new();
        for model in answer["model_remains"].as_array().into_iter().flatten() {
            let name = match text(model, "model_name").unwrap_or("MiniMax") {
                "MiniMax-M*" | "general" => "seri M",
                name => name,
            };
            for (window, span, left, end) in
                [("current_interval", "5 jam", "remains_time", "end_time"), ("current_weekly", "7 hari", "weekly_remains_time", "weekly_end_time")]
            {
                let total = number(&model[format!("{window}_total_count")]);
                let count = number(&model[format!("{window}_usage_count")]);
                let percent_left = &model[format!("{window}_remaining_percent")];
                let reset = match number(&model[left]) {
                    left if left > 0.0 => json!(chrono::Utc::now().timestamp_millis() + left as i64),
                    _ => model[end].clone(),
                };
                let out = match (total > 0.0, percent_left.is_null()) {
                    (true, _) => row(if counts_left { total - count } else { count }, total, &reset),
                    (false, false) => percent(&json!(100.0 - number(percent_left)), &reset),
                    (false, true) => continue,
                };
                quotas.insert(format!("{name} {span}"), out);
            }
        }
        Ok((json!("MiniMax"), quotas))
    }

    async fn opencode(&self) -> Result<(Value, Map<String, Value>), String> {
        let request = self.get("https://opencode.ai/zen/go/v1/usage").bearer_auth(self.token());
        let answer = self.json(request).await?;
        let mut quotas = Map::new();
        for (key, name) in [("rolling", "berjalan"), ("weekly", "mingguan"), ("monthly", "bulanan")] {
            let window = &answer["usage"][key];
            if !window["percent"].is_null() {
                quotas.insert(name.into(), percent(&window["percent"], &window["resetsAt"]));
            }
        }
        Ok((json!("OpenCode Go"), quotas))
    }

    async fn commandcode(&self) -> Result<(Value, Map<String, Value>), String> {
        let ask = |path: &str, org: &Value| {
            let request = self.get(&format!("https://api.commandcode.ai/alpha/{path}")).bearer_auth(self.token());
            self.json(match org.as_str() {
                Some(org) => request.query(&[("orgId", org)]),
                None => request,
            })
        };
        let who = ask("whoami", &Value::Null).await?;
        let org = &who["org"]["id"];
        let (credits, plan) = tokio::try_join!(ask("billing/credits", org), ask("billing/subscriptions", org))?;
        let mut quotas = Map::new();
        let left: f64 = ["monthlyCredits", "purchasedCredits", "freeCredits"].iter().map(|key| number(&credits["credits"][*key])).sum();
        let mut out = row(0.0, left, &plan["data"]["currentPeriodEnd"]);
        out["currency"] = json!("kredit");
        quotas.insert("saldo".into(), out);
        for (key, name) in [("fiveHour", "5 jam"), ("weekly", "7 hari")] {
            let window = &credits["windowLimits"][key];
            if number(&window["cap"]) > 0.0 {
                quotas.insert(name.into(), row(number(&window["used"]), number(&window["cap"]), &window["resetAt"]));
            }
        }
        Ok((plan["data"]["planId"].clone(), quotas))
    }
}
