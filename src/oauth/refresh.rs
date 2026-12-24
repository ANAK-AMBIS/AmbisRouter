//! Perpanjangan login OAuth: sebelum token habis, setelah provider menolaknya, dan di latar.
//!
//! Banyak refresh token hanya berlaku sekali. Karena itu satu kredensial tidak pernah dikirim dua
//! kali: hasilnya diingat, jadi salinan config yang basi menyusul ke token baru, bukan memakai
//! ulang token lama. Penukarannya juga tetap diselesaikan walau klien memutus koneksi.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ambis_engine::registry::Registry;
use chrono::{DateTime, SecondsFormat, Utc};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::RequestBuilder;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::common::{decode_jwt_claims, psd_mut};
use crate::{outbound, Components, Connection, Snapshot};

const TIMEOUT: Duration = Duration::from_secs(30);
/// Setelah penukaran gagal atau baru saja berhasil, jangan langsung mencoba lagi.
const PAUSE: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_secs(5 * 60);
const REMEMBER: Duration = Duration::from_secs(24 * 60 * 60);
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const DEFAULT_LEAD_MS: i64 = 5 * 60 * 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Perpanjang hanya kalau tokennya hampir habis.
    IfExpiring,
    /// Provider baru saja menolak token ini.
    Rejected,
}

#[derive(Default)]
pub struct Tokens {
    /// Pengganti semua alamat penukaran token; untuk test.
    pub endpoint: Option<String>,
    known: Mutex<Known>,
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

#[derive(Default)]
struct Known {
    /// Kredensial lama → perubahan yang menggantikannya.
    replaced: HashMap<String, (Instant, Value)>,
    failed: HashMap<String, (Instant, bool)>,
    renewed: HashMap<String, Instant>,
}

pub(crate) struct Failure {
    /// Refresh token sudah mati; hanya login ulang yang menolong.
    permanent: bool,
    message: String,
}

fn failure(message: impl Into<String>) -> Failure {
    Failure { permanent: false, message: message.into() }
}

impl Tokens {
    pub fn with_endpoint(url: impl Into<String>) -> Self {
        Self { endpoint: Some(url.into()), ..Self::default() }
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Koneksi ini tidak bisa diperpanjang lagi dan harus login ulang.
    pub fn needs_login(&self, conn: &Connection) -> bool {
        self.known().failed.get(&credential(conn)).is_some_and(|(_, permanent)| *permanent)
    }

    /// Terapkan penggantian token yang belum terlihat di salinan ini.
    fn catch_up(&self, conn: &mut Connection) -> bool {
        let known = self.known();
        let mut changed = false;
        // Dibatasi supaya kredensial yang kembali ke bentuk lama tidak berputar selamanya.
        for _ in 0..known.replaced.len() {
            let Some((_, patch)) = known.replaced.get(&credential(conn)) else { break };
            merge(&mut conn.data, patch);
            changed = true;
        }
        changed
    }

    fn may_try(&self, conn: &Connection, need: Need) -> bool {
        let known = self.known();
        let blocked = known
            .failed
            .get(&credential(conn))
            .is_some_and(|(at, permanent)| *permanent || at.elapsed() < PAUSE);
        let just_renewed = need == Need::Rejected
            && known.renewed.get(&conn.id).is_some_and(|at| at.elapsed() < PAUSE);
        !blocked && !just_renewed
    }

    fn lock_for(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        locks.entry(id.to_string()).or_default().clone()
    }

    fn remember(&self, conn: &Connection, patch: &Value) {
        let mut known = self.known();
        known.replaced.retain(|_, (at, _)| at.elapsed() < REMEMBER);
        known.failed.retain(|_, (at, permanent)| *permanent || at.elapsed() < PAUSE);
        let mut next = conn.clone();
        merge(&mut next.data, patch);
        if credential(&next) != credential(conn) {
            known.replaced.insert(credential(conn), (Instant::now(), patch.clone()));
        }
        known.renewed.insert(conn.id.clone(), Instant::now());
    }
}

/// Koneksi dengan token yang masih berlaku; kalau gagal diperpanjang, dikembalikan apa adanya.
pub async fn fresh(
    state: &Arc<Components>,
    snap: &Arc<Snapshot>,
    mut conn: Connection,
    need: Need,
) -> Connection {
    if !renewable(&conn) {
        return conn;
    }
    if state.tokens.catch_up(&mut conn) {
        // Salinan config yang basi; tulis ulang supaya token baru tidak hilang saat restart.
        persist(state, &conn.id);
        if need == Need::Rejected {
            return conn;
        }
    }
    if (need == Need::IfExpiring && !due(&conn, 0)) || !state.tokens.may_try(&conn, need) {
        return conn;
    }
    let (state, snap, original) = (state.clone(), snap.clone(), conn.clone());
    tokio::spawn(async move { renew(&state, &snap, conn, need).await }).await.unwrap_or(original)
}

async fn renew(state: &Arc<Components>, snap: &Snapshot, mut conn: Connection, need: Need) -> Connection {
    let lock = state.tokens.lock_for(&conn.id);
    let _guard = lock.lock().await;
    // Request lain mungkin sudah menukarnya selagi kita menunggu.
    if state.tokens.catch_up(&mut conn) || !state.tokens.may_try(&conn, need) {
        return conn;
    }
    let exchange = Exchange { snap, conn: &conn, endpoint: state.tokens.endpoint.as_deref() };
    let result = tokio::time::timeout(TIMEOUT, exchange.run())
        .await
        .unwrap_or_else(|_| Err(failure("tidak ada jawaban dari server login")));
    match result {
        Ok(patch) => {
            tracing::info!(provider = %conn.provider, "login diperpanjang");
            state.tokens.remember(&conn, &patch);
            persist(state, &conn.id);
            merge(&mut conn.data, &patch);
        }
        Err(Failure { permanent, message }) => {
            tracing::warn!(provider = %conn.provider, permanent, "login gagal diperpanjang: {message}");
            state.tokens.known().failed.insert(credential(&conn), (Instant::now(), permanent));
        }
    }
    conn
}

/// Simpan token baru ke config terbaru, tanpa menyentuh perubahan lain atau login yang baru dibuat.
fn persist(state: &Components, id: &str) {
    let saved = state.config.load().and_then(|mut snap| {
        let changed = snap
            .connections
            .iter_mut()
            // Token Vertex selalu bisa dibuat lagi dari kuncinya, jadi cukup di memori.
            .find(|c| c.id == id && google_key(c).is_none())
            .is_some_and(|conn| state.tokens.catch_up(conn));
        if changed {
            state.config.save(&snap)?;
        }
        Ok(())
    });
    if let Err(error) = saved {
        tracing::error!(%error, "token baru gagal disimpan; dipakai dari memori");
    }
    state.loader.invalidate();
}

/// Jaga semua login tetap berlaku selama server berjalan.
pub async fn keep_fresh(state: Arc<Components>) {
    tokio::time::sleep(Duration::from_secs(10)).await;
    loop {
        let snap = state.loader.snapshot();
        let soon = TICK.as_millis() as i64 + 60_000;
        for conn in snap.connections.iter().filter(|c| c.is_active && renewable(c)) {
            let mut conn = conn.clone();
            state.tokens.catch_up(&mut conn);
            if !due(&conn, soon) || !state.tokens.may_try(&conn, Need::IfExpiring) {
                continue;
            }
            // Berurutan dan berjeda; Google memblokir penukaran beruntun dari satu alamat.
            let pause = if google_client(&conn).is_some() { 12_000 } else { 1_500 };
            renew(&state, &snap, conn, Need::IfExpiring).await;
            tokio::time::sleep(Duration::from_millis(pause)).await;
        }
        tokio::time::sleep(TICK).await;
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn specific(conn: &Connection) -> &Value {
    &conn.data["providerSpecificData"]
}

/// Sidik kredensial, supaya token tidak tersimpan mentah sebagai kunci.
fn credential(conn: &Connection) -> String {
    let parts = [
        conn.id.as_str(),
        google_key(conn).map_or("", |_| text(&conn.data, "apiKey").unwrap_or("")),
        text(&conn.data, "accessToken").unwrap_or(""),
        text(&conn.data, "refreshToken").unwrap_or(""),
        text(specific(conn), "copilotToken").unwrap_or(""),
    ];
    format!("{:x}", Sha256::digest(parts.join("\n")))
}

/// Kunci Vertex berupa JSON dari Google Cloud: service account, atau login `gcloud`.
fn google_key(conn: &Connection) -> Option<Value> {
    if !matches!(conn.provider.as_str(), "vertex" | "vertex-partner") {
        return None;
    }
    let raw = text(&conn.data, "apiKey").filter(|key| key.starts_with('{'))?;
    serde_json::from_str(raw).ok()
}

fn renewable(conn: &Connection) -> bool {
    match conn.provider.as_str() {
        "github" => text(&conn.data, "accessToken").is_some(),
        // Penukarannya butuh langkah tambahan yang belum ada di sini.
        "qoder" | "qoder-cn" | "muse" | "nous" | "trae" => false,
        "vertex" | "vertex-partner" => google_key(conn).is_some(),
        _ => text(&conn.data, "refreshToken").is_some(),
    }
}

fn millis(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_f64().map(|n| if n < 1e12 { (n * 1000.0) as i64 } else { n as i64 }),
        Value::String(s) => match s.trim().parse::<f64>() {
            Ok(n) => millis(&json!(n)),
            Err(_) => DateTime::parse_from_rfc3339(s.trim()).ok().map(|t| t.timestamp_millis()),
        },
        _ => None,
    }
}

/// Kapan token habis: dari data koneksi, atau dari isi JWT-nya.
fn expiry(conn: &Connection) -> Option<i64> {
    if conn.provider == "github" {
        return Some(millis(&specific(conn)["copilotTokenExpiresAt"]).unwrap_or(0));
    }
    let token = text(&conn.data, "accessToken");
    if token.is_none() {
        return Some(0);
    }
    millis(&conn.data["expiresAt"])
        .or_else(|| millis(&conn.data["tokenExpiresAt"]))
        .or_else(|| token.and_then(decode_jwt_claims).and_then(|claims| millis(&claims["exp"])))
}

/// Tokennya habis dalam tenggang provider ditambah `extra` milidetik.
fn due(conn: &Connection, extra: i64) -> bool {
    let now = Utc::now().timestamp_millis();
    let oauth = Registry::global().get(&conn.provider).map_or(&Value::Null, |p| &p.oauth);
    let lead = oauth["refreshLeadMs"].as_i64().unwrap_or(DEFAULT_LEAD_MS);
    let old = oauth["maxRefreshAgeMs"].as_i64().is_some_and(|max| {
        let last = &conn.data["lastRefreshAt"];
        millis(last).or_else(|| millis(&specific(conn)["lastRefreshAt"])).is_some_and(|at| now - at >= max)
    });
    old || expiry(conn).is_some_and(|at| at - now < lead + extra)
}

fn merge(data: &mut Value, patch: &Value) {
    let Some(patch) = patch.as_object() else { return };
    for (key, value) in patch {
        match value.as_object().filter(|_| key == "providerSpecificData") {
            Some(fields) => {
                let target = psd_mut(data);
                target.extend(fields.clone());
            }
            None => data[key] = value.clone(),
        }
    }
}

/// Client OAuth Google untuk login Gemini CLI dan Antigravity. Tidak ada di repo: diisi lewat
/// environment saat membangun rilis atau saat menjalankan.
pub(crate) fn google_client(conn: &Connection) -> Option<Result<(String, String), &'static str>> {
    let (keys, built_in, missing) = match conn.provider.as_str() {
        "gemini-cli" => (
            ["GEMINI_OAUTH_CLIENT_ID", "GEMINI_OAUTH_CLIENT_SECRET"],
            [option_env!("GEMINI_OAUTH_CLIENT_ID"), option_env!("GEMINI_OAUTH_CLIENT_SECRET")],
            "GEMINI_OAUTH_CLIENT_ID dan GEMINI_OAUTH_CLIENT_SECRET belum diisi",
        ),
        "antigravity" => (
            ["ANTIGRAVITY_OAUTH_CLIENT_ID", "ANTIGRAVITY_OAUTH_CLIENT_SECRET"],
            [option_env!("ANTIGRAVITY_OAUTH_CLIENT_ID"), option_env!("ANTIGRAVITY_OAUTH_CLIENT_SECRET")],
            "ANTIGRAVITY_OAUTH_CLIENT_ID dan ANTIGRAVITY_OAUTH_CLIENT_SECRET belum diisi",
        ),
        _ => return None,
    };
    let value = |i: usize, field: &str| {
        text(specific(conn), field)
            .map(str::to_string)
            .or_else(|| std::env::var(keys[i]).ok().filter(|v| !v.is_empty()))
            .or_else(|| built_in[i].filter(|v| !v.is_empty()).map(str::to_string))
    };
    Some(value(0, "clientId").zip(value(1, "clientSecret")).ok_or(missing))
}

struct Exchange<'a> {
    snap: &'a Snapshot,
    conn: &'a Connection,
    endpoint: Option<&'a str>,
}

impl Exchange<'_> {
    /// Tukar token; hasilnya perubahan untuk `data` koneksi.
    async fn run(&self) -> Result<Value, Failure> {
        let refresh = text(&self.conn.data, "refreshToken").unwrap_or("");
        let oauth = Registry::global().get(&self.conn.provider).map_or(&Value::Null, |p| &p.oauth);
        let registered = |key: &str| text(oauth, key).unwrap_or("");
        let url = text(oauth, "refreshUrl").or_else(|| text(oauth, "tokenUrl"));
        let grant = |id: &str| {
            vec![("grant_type", "refresh_token".to_string()), ("refresh_token", refresh.into()), ("client_id", id.into())]
        };
        if let Some(key) = google_key(self.conn) {
            return self.vertex(&key).await;
        }
        match self.conn.provider.as_str() {
            "codex" | "claude" => {
                let body: Map<_, _> =
                    grant(registered("clientId")).into_iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
                let request = self.post(registered("tokenUrl")).json(&body);
                patch(&self.json(request).await?)
            }
            "github" => self.github(refresh).await,
            "kiro" => self.kiro(refresh).await,
            "codebuddy-cn" | "codebuddy-intl" | "workbuddy" => self.codebuddy(refresh).await,
            "cline" | "clinepass" => {
                let body = json!({ "refreshToken": refresh, "grantType": "refresh_token", "clientType": "extension" });
                let answer = self.json(self.post(registered("refreshUrl")).json(&body)).await?;
                patch(answer.get("data").unwrap_or(&answer))
            }
            "grok-cli" | "xai" => {
                let request = self.post("https://auth.x.ai/oauth2/token");
                let form = grant("b1a00492-073a-47ea-816f-4c329264a828");
                patch(&self.json(request.form(&form)).await?)
            }
            "gemini-cli" | "antigravity" => {
                let (id, secret) = google_client(self.conn)
                    .unwrap_or(Err("client OAuth Google tidak dikenal"))
                    .map_err(failure)?;
                let mut form = grant(&id);
                form.push(("client_secret", secret));
                patch(&self.json(self.post(GOOGLE_TOKEN_URL).form(&form)).await?)
            }
            provider => {
                let own = specific(self.conn);
                let id = text(own, "clientId").unwrap_or(registered("clientId"));
                let mut form = grant(id);
                if let Some(secret) = text(own, "clientSecret") {
                    form.push(("client_secret", secret.into()));
                }
                if provider.starts_with("minimax-code") {
                    form.push(("scope", registered("scope").into()));
                }
                let gitlab = (provider == "gitlab")
                    .then(|| format!("{}/oauth/token", text(own, "baseUrl").unwrap_or("https://gitlab.com")));
                let url = gitlab.as_deref().or(url);
                match url {
                    Some(url) if !id.is_empty() => patch(&self.json(self.post(url).form(&form)).await?),
                    _ => Err(failure("provider ini tidak punya alamat perpanjangan token")),
                }
            }
        }
    }

    fn post(&self, url: &str) -> RequestBuilder {
        outbound::client().post(self.endpoint.unwrap_or(url)).header("Accept", "application/json")
    }

    async fn json(&self, request: RequestBuilder) -> Result<Value, Failure> {
        let response = outbound::send(self.snap, self.conn, request).await.map_err(failure)?;
        let status = response.status();
        let body = response.text().await.map_err(|_| failure("jawaban server login terputus"))?;
        if status.is_success() {
            return serde_json::from_str(&body).map_err(|_| failure("jawaban server login bukan JSON"));
        }
        let lower = body.to_ascii_lowercase();
        let dead = [
            "refresh_token_expired",
            "refresh_token_reused",
            "refresh_token_invalidated",
            "invalid_grant",
            "invalidgrantexception",
        ];
        Err(Failure {
            permanent: status.is_client_error() && dead.iter().any(|mark| lower.contains(mark)),
            // Isi jawabannya tidak dicatat: bisa memuat token.
            message: format!("HTTP {}", status.as_u16()),
        })
    }

    /// Token Copilot berumur pendek dan ditukar dari token GitHub, yang bisa habis juga.
    async fn github(&self, refresh: &str) -> Result<Value, Failure> {
        let current = text(&self.conn.data, "accessToken").unwrap_or("");
        let first = match self.copilot(current).await {
            Err(e) if e.permanent && !refresh.is_empty() => e,
            other => return other,
        };
        let oauth = Registry::global().get("github").map_or(&Value::Null, |p| &p.oauth);
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", text(oauth, "clientId").unwrap_or("")),
        ];
        let answer = self.json(self.post("https://github.com/login/oauth/access_token").form(&form)).await?;
        // GitHub menjawab 200 walau menolak.
        let Ok(mut renewed) = patch(&answer) else {
            return Err(first);
        };
        let token = renewed["accessToken"].as_str().unwrap_or("").to_string();
        // Refresh token lama sudah terpakai, jadi pasangan baru disimpan walau langkah ini gagal.
        if let Ok(copilot) = self.copilot(&token).await {
            merge(&mut renewed, &copilot);
        }
        Ok(renewed)
    }

    async fn copilot(&self, token: &str) -> Result<Value, Failure> {
        let request = copilot_token_request(self.endpoint, token);
        let response = outbound::send(self.snap, self.conn, request).await.map_err(failure)?;
        let status = response.status().as_u16();
        let answer: Value = response.json().await.unwrap_or(Value::Null);
        match text(&answer, "token").filter(|_| status == 200) {
            Some(copilot) => Ok(json!({
                "providerSpecificData": {
                    "copilotToken": copilot,
                    "copilotTokenExpiresAt": answer["expires_at"],
                }
            })),
            None => Err(Failure { permanent: status == 401, message: format!("token Copilot: HTTP {status}") }),
        }
    }

    async fn kiro(&self, refresh: &str) -> Result<Value, Failure> {
        let own = specific(self.conn);
        let (method, id) = (text(own, "authMethod").unwrap_or(""), text(own, "clientId"));
        if method == "external_idp" {
            let endpoint = text(own, "tokenEndpoint").filter(|url| microsoft_login(url));
            let (Some(url), Some(id), Some(scope)) = (endpoint, id, text(own, "scope")) else {
                return Err(failure("data login perusahaan tidak lengkap"));
            };
            let form = [
                ("grant_type", "refresh_token"),
                ("client_id", id),
                ("refresh_token", refresh),
                ("scope", scope),
            ];
            return patch(&self.json(self.post(url).form(&form)).await?);
        }
        let answer = match (id, text(own, "clientSecret")) {
            (Some(id), Some(secret)) => {
                let region = text(own, "region")
                    .filter(|region| method == "idc" && super::device::valid_region(region))
                    .unwrap_or("us-east-1");
                let body = json!({
                    "clientId": id,
                    "clientSecret": secret,
                    "refreshToken": refresh,
                    "grantType": "refresh_token",
                });
                self.json(self.post(&format!("https://oidc.{region}.amazonaws.com/token")).json(&body)).await?
            }
            _ => {
                let request = self
                    .post("https://prod.us-east-1.auth.desktop.kiro.dev/refreshToken")
                    .header("User-Agent", "kiro-cli/1.0.0");
                self.json(request.json(&json!({ "refreshToken": refresh }))).await?
            }
        };
        let mut patch = patch(&answer)?;
        if text(own, "profileArn").is_none() {
            let arn = match text(&answer, "profileArn") {
                Some(arn) => Some(arn.to_string()),
                None => self.kiro_profile(patch["accessToken"].as_str().unwrap_or("")).await,
            };
            if let Some(arn) = arn {
                psd_mut(&mut patch).insert("profileArn".into(), json!(arn));
            }
        }
        Ok(patch)
    }

    async fn kiro_profile(&self, token: &str) -> Option<String> {
        let request = self
            .post("https://codewhisperer.us-east-1.amazonaws.com/ListAvailableProfiles")
            .bearer_auth(token)
            .json(&json!({ "maxResults": 10 }));
        let answer = self.json(request).await.ok()?;
        answer["profiles"].as_array()?.iter().find_map(|p| text(p, "arn")).map(str::to_string)
    }

    async fn vertex(&self, key: &Value) -> Result<Value, Failure> {
        let field = |name: &str| text(key, name).ok_or_else(|| failure(format!("kunci Google tidak punya {name}")));
        let form = if key["type"] == "authorized_user" {
            vec![
                ("grant_type", "refresh_token".to_string()),
                ("refresh_token", field("refresh_token")?.into()),
                ("client_id", field("client_id")?.into()),
                ("client_secret", field("client_secret")?.into()),
            ]
        } else {
            let signer = EncodingKey::from_rsa_pem(field("private_key")?.as_bytes())
                .map_err(|_| failure("private_key service account tidak valid"))?;
            let now = Utc::now().timestamp();
            let claims = json!({
                "iss": field("client_email")?,
                "scope": "https://www.googleapis.com/auth/cloud-platform",
                // Selalu alamat Google sendiri; `token_uri` di dalam kunci tidak dipercaya.
                "aud": GOOGLE_TOKEN_URL,
                "iat": now,
                "exp": now + 3600,
            });
            let assertion = jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &signer)
                .map_err(|_| failure("kunci service account tidak bisa menandatangani"))?;
            vec![("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer".to_string()), ("assertion", assertion)]
        };
        let mut patch = patch(&self.json(self.post(GOOGLE_TOKEN_URL).form(&form)).await?)?;
        // Kuncinya sendiri yang diperpanjang terus, bukan refresh token.
        patch.as_object_mut().map(|fields| fields.remove("refreshToken"));
        Ok(patch)
    }

    async fn codebuddy(&self, refresh: &str) -> Result<Value, Failure> {
        let (domain, agent) = super::codebuddy::address(&self.conn.provider)
            .ok_or_else(|| failure("varian CodeBuddy tidak dikenal"))?;
        let request = self
            .post(&format!("https://{domain}/v2/plugin/auth/token/refresh"))
            .header("User-Agent", agent)
            .header("X-Requested-With", "XMLHttpRequest")
            .header("X-Domain", domain)
            .header("X-Refresh-Token", refresh)
            .header("X-Auth-Refresh-Source", "plugin")
            .header("X-Product", "SaaS")
            .json(&json!({}));
        let answer = self.json(request).await?;
        match answer["code"].as_i64() {
            Some(0) => patch(&answer["data"]),
            code => Err(failure(format!("server CodeBuddy menjawab kode {code:?}"))),
        }
    }
}

pub(crate) fn copilot_token_request(endpoint: Option<&str>, token: &str) -> RequestBuilder {
    let mut request = outbound::client()
        .get(endpoint.unwrap_or("https://api.github.com/copilot_internal/v2/token"))
        .header("Authorization", format!("token {token}"))
        .header("Accept", "application/json");
    if let Some(provider) = Registry::global().get("github") {
        let headers = &provider.transport["headers"];
        for key in ["user-agent", "editor-version", "editor-plugin-version", "x-github-api-version"] {
            if let Some(value) = text(headers, key) {
                request = request.header(key, value);
            }
        }
    }
    request
}

fn microsoft_login(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("login.microsoftonline.com" | "login.microsoft.com" | "login.windows.net")
            )
    })
}

/// Jawaban server login (snake_case atau camelCase) menjadi perubahan data koneksi.
pub(crate) fn patch(answer: &Value) -> Result<Value, Failure> {
    let field = |snake: &str, camel: &str| text(answer, snake).or_else(|| text(answer, camel)).map(str::to_string);
    let Some(access) = field("access_token", "accessToken") else {
        let rejected = text(answer, "error").unwrap_or("").to_string();
        return Err(Failure {
            permanent: matches!(rejected.as_str(), "invalid_grant" | "bad_refresh_token"),
            message: "server login tidak mengirim token".into(),
        });
    };
    let now = Utc::now();
    let mut out = json!({
        "accessToken": access,
        "lastRefreshAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
    });
    if let Some(token) = field("refresh_token", "refreshToken") {
        out["refreshToken"] = json!(token);
    }
    if let Some(token) = field("id_token", "idToken") {
        out["idToken"] = json!(token);
    }
    let lifetime = [&answer["expires_in"], &answer["expiresIn"]]
        .into_iter()
        .find_map(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
    let expires = match lifetime {
        Some(seconds) => {
            out["expiresIn"] = json!(seconds as i64);
            Some(now.timestamp_millis() + (seconds * 1000.0) as i64)
        }
        None => millis(&answer["expiresAt"])
            .or_else(|| decode_jwt_claims(&access).and_then(|claims| millis(&claims["exp"]))),
    };
    // Tanpa umur yang jelas, batas lama tidak boleh membuat token baru dianggap habis.
    out["expiresAt"] = expires
        .and_then(DateTime::from_timestamp_millis)
        .map_or(Value::Null, |at| json!(at.to_rfc3339_opts(SecondsFormat::Millis, true)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(provider: &str, data: Value) -> Connection {
        super::super::common::connection(provider, "oauth", data, None, None)
    }

    fn in_ms(delta: i64) -> Value {
        json!(Utc::now().timestamp_millis() + delta)
    }

    #[test]
    fn a_token_is_due_shortly_before_it_expires() {
        let with = |provider, at| conn(provider, json!({"accessToken": "a", "refreshToken": "r", "expiresAt": at}));
        assert!(due(&with("codex", in_ms(9 * 60_000)), 0), "tenggang Codex 10 menit");
        assert!(!due(&with("codex", in_ms(12 * 60_000)), 0));
        assert!(due(&with("claude", in_ms(3 * 3_600_000)), 0), "tenggang Claude 4 jam");
        assert!(due(&with("kiro", json!("2020-01-01T00:00:00Z")), 0));
        assert!(!due(&with("kiro", in_ms(3_600_000)), 0));
        // Tidak diketahui kapan habis: tunggu sampai provider menolaknya.
        assert!(!due(&with("kiro", Value::Null), 0));
        assert!(due(&conn("kiro", json!({"refreshToken": "r"})), 0), "belum punya token");
        assert!(due(&conn("github", json!({"accessToken": "a"})), 0), "belum punya token Copilot");
    }

    #[test]
    fn answers_in_both_spellings_become_the_same_change() {
        for answer in [
            json!({"access_token": "a", "refresh_token": "r", "expires_in": 60}),
            json!({"accessToken": "a", "refreshToken": "r", "expiresIn": 60}),
        ] {
            let Ok(out) = patch(&answer) else { panic!("harus berhasil") };
            assert_eq!((&out["accessToken"], &out["refreshToken"]), (&json!("a"), &json!("r")));
            assert!(millis(&out["expiresAt"]).unwrap() > Utc::now().timestamp_millis());
        }
        assert!(patch(&json!({"error": "invalid_grant"})).is_err_and(|e| e.permanent));
        assert!(patch(&json!({})).is_err_and(|e| !e.permanent));
    }

    #[test]
    fn company_logins_only_go_to_microsoft() {
        assert!(microsoft_login("https://login.microsoftonline.com/x/oauth2/v2.0/token"));
        assert!(!microsoft_login("http://login.microsoftonline.com/x"));
        assert!(!microsoft_login("https://login.microsoftonline.com.evil.test/x"));
    }

    #[test]
    fn a_stale_copy_catches_up_but_a_new_login_is_left_alone() {
        let tokens = Tokens::default();
        let old = conn("codex", json!({"accessToken": "a1", "refreshToken": "r1", "email": "x"}));
        tokens.remember(&old, &json!({"accessToken": "a2", "refreshToken": "r2"}));
        let mut second = old.clone();
        merge(&mut second.data, &json!({"accessToken": "a2", "refreshToken": "r2"}));
        tokens.remember(&second, &json!({"accessToken": "a3", "refreshToken": "r3"}));

        let mut stale = old.clone();
        assert!(tokens.catch_up(&mut stale));
        assert_eq!(stale.data, json!({"accessToken": "a3", "refreshToken": "r3", "email": "x"}));

        let mut relogin = old.clone();
        relogin.data["refreshToken"] = json!("baru");
        assert!(!tokens.catch_up(&mut relogin));
    }
}
