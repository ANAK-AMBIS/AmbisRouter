//! Owner: agent-web-app. Komponen Leptos — dashboard struktur 9router, tampilan modern.

use ambis_shared::providers::{get, models_for, visible, ModelPreset, ProviderPreset};
use ambis_shared::{ApiKey, Combo, Connection, Settings};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const PAGE_TITLES: [&str; 14] = [
    "Endpoint & Key",
    "Providers",
    "Combo & Vision Adapter",
    "Usage",
    "Quota Tracker",
    "Token Saver",
    "CLI Tools",
    "Media Providers",
    "Proxy Pools",
    "Skills",
    "Console Log",
    "Translator",
    "Settings",
    "Chat Test",
];
const MEDIA_NAMES: [&str; 7] = [
    "Embedding",
    "Image",
    "Video",
    "TTS",
    "STT",
    "System One",
    "Web Fetch & Search",
];
const MEDIA_INDICES: [usize; 7] = [0, 1, 2, 3, 4, 5, 6];

async fn fetch<T: serde::de::DeserializeOwned>(path: &str) -> Result<T, String> {
    let value = crate::api::get_json(path).await?;
    serde_json::from_value(value).map_err(|e| e.to_string())
}

fn segment(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn field(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn num(v: &Value, key: &str) -> f64 {
    field(v, key).parse().unwrap_or(0.0)
}

fn is_error(v: &Value) -> bool {
    num(v, "status") >= 400.0
}

fn matches_query(text: &str, query: &str) -> bool {
    query.is_empty() || text.to_lowercase().contains(&query.to_lowercase())
}

fn presets(category: &'static str) -> Vec<&'static ProviderPreset> {
    let mut list: Vec<_> = visible().filter(|p| p.category == category).collect();
    list.sort_by(|a, b| a.name.cmp(b.name));
    list
}

fn cat_class(category: &str) -> &'static str {
    match category {
        "oauth" => "p-avatar cat-oauth",
        "freeTier" => "p-avatar cat-freetier",
        "free" => "p-avatar cat-free",
        "webCookie" => "p-avatar cat-cookie",
        _ => "p-avatar cat-apikey",
    }
}

fn masked_key(data: &Value) -> String {
    match data.get("apiKey").and_then(Value::as_str) {
        Some(k) if k.len() > 8 => format!("{}••••{}", &k[..4], &k[k.len() - 4..]),
        Some(_) => "••••".to_owned(),
        None => "—".to_owned(),
    }
}

fn tab_class(current: usize, index: usize) -> &'static str {
    if current == index {
        "nav-item active"
    } else {
        "nav-item"
    }
}

fn sub_class(current: usize, index: usize) -> &'static str {
    if current == index {
        "subnav-item active"
    } else {
        "subnav-item"
    }
}

fn page_class(current: usize, index: usize) -> &'static str {
    if current == index {
        "page"
    } else {
        "page hidden"
    }
}

// ponytail: API belum punya PUT /combos/{id} ni reorder. Delete + POST dengan id
// sama dipakai supaya urutan tersimpan di Vec tanpa sentuh file server. Add when endpoint PUT ada.
async fn reorder_combos(list: Vec<Combo>) -> Result<(), String> {
    for c in &list {
        crate::api::send_json("DELETE", &format!("/combos/{}", segment(&c.id)), &json!({})).await?;
    }
    for c in &list {
        let body = serde_json::to_value(c).map_err(|e| e.to_string())?;
        crate::api::send_json("POST", "/combos", &body).await?;
    }
    Ok(())
}

#[component]
fn EmptyPage(title: &'static str, body: &'static str) -> impl IntoView {
    view! {
        <div class="empty-state">
            <div class="empty-art" aria-hidden="true">
                <span class="art-bar"></span><span class="art-bar"></span><span class="art-bar"></span>
                <span class="art-dot"></span>
            </div>
            <h3 class="empty-title">{title}</h3>
            <p class="empty-text">{body}</p>
            <span class="empty-tag">"Belum tersedia di build Rust"</span>
        </div>
    }
}

#[derive(Clone, PartialEq)]
struct ChatMsg {
    role: &'static str,
    content: String,
}

#[derive(Clone)]
struct ChatThread {
    id: usize,
    title: String,
    messages: Vec<ChatMsg>,
}

/// Open-WebUI-style chat test: model picker, thread list, message bubbles, composer.
/// Memakai endpoint OpenAI-compatible `/v1/chat/completions` (non-streaming).
#[component]
fn ChatPlayground() -> impl IntoView {
    let (models, set_models) = signal(Vec::<String>::new());
    let (model, set_model) = signal(String::new());
    let (threads, set_threads) = signal(vec![ChatThread {
        id: 0,
        title: "New chat".to_owned(),
        messages: vec![],
    }]);
    let (active_id, set_active_id) = signal(0usize);
    let (next_id, set_next_id) = signal(1usize);
    let (draft, set_draft) = signal(String::new());
    let (busy, set_busy) = signal(false);
    let (chat_error, set_chat_error) = signal(String::new());

    spawn_local(async move {
        match crate::api::get_json_plain("v1/models").await {
            Ok(value) => {
                let list: Vec<String> = value
                    .get("data")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.get("id").and_then(Value::as_str))
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                if list.is_empty() {
                    set_chat_error.set("Belum ada model. Tambah koneksi provider dulu.".to_owned());
                } else {
                    set_model.set(list[0].clone());
                }
                set_models.set(list);
            }
            Err(e) => set_chat_error.set(format!("Gagal memuat model: {e}")),
        }
    });

    let active_messages = move || {
        let id = active_id.get();
        threads
            .get()
            .into_iter()
            .find(|thread| thread.id == id)
            .map(|thread| thread.messages)
            .unwrap_or_default()
    };

    let new_chat = move |_| {
        let id = next_id.get();
        set_next_id.set(id + 1);
        set_threads.update(|list| {
            list.push(ChatThread {
                id,
                title: "New chat".to_owned(),
                messages: vec![],
            })
        });
        set_active_id.set(id);
        set_draft.set(String::new());
        set_chat_error.set(String::new());
    };

    let send = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let text = draft.get().trim().to_owned();
        let selected = model.get();
        if text.is_empty() || selected.is_empty() || busy.get() {
            return;
        }
        let thread_id = active_id.get();
        set_chat_error.set(String::new());

        let mut history = Vec::new();
        for msg in active_messages() {
            history.push(json!({ "role": msg.role, "content": msg.content }));
        }
        history.push(json!({ "role": "user", "content": text }));

        set_threads.update(|list| {
            if let Some(thread) = list.iter_mut().find(|thread| thread.id == thread_id) {
                if thread.messages.is_empty() {
                    thread.title = text.chars().take(28).collect();
                }
                thread.messages.push(ChatMsg {
                    role: "user",
                    content: text.clone(),
                });
            }
        });
        set_draft.set(String::new());
        set_busy.set(true);

        spawn_local(async move {
            let body = json!({
                "model": selected,
                "messages": history,
                "stream": false,
                "temperature": 0.7,
            });
            match crate::api::post_json_plain("v1/chat/completions", &body).await {
                Ok(value) => {
                    let content = value
                        .get("choices")
                        .and_then(Value::as_array)
                        .and_then(|choices| choices.first())
                        .and_then(|choice| choice.get("message"))
                        .and_then(|message| message.get("content"))
                        .and_then(Value::as_str)
                        .unwrap_or("(respons kosong)")
                        .to_owned();
                    set_threads.update(|list| {
                        if let Some(thread) = list.iter_mut().find(|thread| thread.id == thread_id) {
                            thread.messages.push(ChatMsg {
                                role: "assistant",
                                content,
                            });
                        }
                    });
                }
                Err(e) => {
                    set_chat_error.set(e);
                    set_threads.update(|list| {
                        if let Some(thread) = list.iter_mut().find(|thread| thread.id == thread_id) {
                            thread.messages.push(ChatMsg {
                                role: "assistant",
                                content: "(gagal memanggil model)".to_owned(),
                            });
                        }
                    });
                }
            }
            set_busy.set(false);
        });
    };

    view! {
        <div class="chat-layout">
            <aside class="chat-side">
                <button class="chat-new" type="button" on:click=new_chat>"+ New chat"</button>
                <div class="chat-history">
                    <For
                        each=move || threads.get()
                        key=|thread| thread.id
                        children=move |thread: ChatThread| {
                            view! {
                                <button
                                    class=move || {
                                        if active_id.get() == thread.id { "chat-item active" } else { "chat-item" }
                                    }
                                    type="button"
                                    on:click=move |_| set_active_id.set(thread.id)
                                >
                                    <span class="chat-item-glyph">"◌"</span>
                                    <span class="chat-item-title">{thread.title.clone()}</span>
                                </button>
                            }
                        }
                    />
                </div>
                <div class="chat-side-foot">"Chat test · lokal"</div>
            </aside>

            <div class="chat-main">
                <div class="chat-head">
                    <select
                        class="chat-model"
                        prop:value=move || model.get()
                        on:change=move |ev| set_model.set(event_target_value(&ev))
                    >
                        <For
                            each=move || models.get()
                            key=|id| id.clone()
                            children=move |id: String| {
                                let value = id.clone();
                                view! { <option value=value>{id}</option> }
                            }
                        />
                    </select>
                    <span class="badge badge-live">"OpenAI-compatible /v1"</span>
                </div>

                <div class="chat-messages">
                    <Show
                        when=move || active_messages().is_empty()
                        fallback=move || view! {
                            <For
                                each=move || {
                                    active_messages()
                                        .into_iter()
                                        .enumerate()
                                        .collect::<Vec<_>>()
                                }
                                key=|(index, _)| *index
                                children=move |(_, msg): (usize, ChatMsg)| {
                                    view! {
                                        <div class=move || {
                                            if msg.role == "user" { "chat-msg user" } else { "chat-msg assistant" }
                                        }>
                                            <div class="chat-avatar">
                                                {if msg.role == "user" { "You" } else { "A" }}
                                            </div>
                                            <div class="chat-bubble">{msg.content.clone()}</div>
                                        </div>
                                    }
                                }
                            />
                        }
                    >
                        <div class="chat-welcome">
                            <div class="chat-welcome-mark">"A"</div>
                            <h3>"Chat Test"</h3>
                            <p>"Coba route /v1/chat/completions lewat model yang aktif."</p>
                        </div>
                    </Show>
                </div>

                <form class="composer" on:submit=send>
                    <textarea
                        placeholder="Kirim pesan..."
                        prop:value=move || draft.get()
                        on:input=move |ev| set_draft.set(event_target_value(&ev))
                    ></textarea>
                    <button class="send-btn" type="submit" disabled=move || busy.get()>
                        {move || if busy.get() { "…" } else { "↑" }}
                    </button>
                </form>
                <div class=move || {
                    if chat_error.get().is_empty() { "chat-note hidden" } else { "chat-note" }
                }>
                    {move || chat_error.get()}
                </div>
            </div>
        </div>
    }
}

#[component]
pub fn App() -> impl IntoView {
    let (active_tab, set_active_tab) = signal(0usize);
    let (media_open, set_media_open) = signal(false);
    let (media_child, set_media_child) = signal(0usize);
    let (search, set_search) = signal(String::new());
    let (detail_provider, set_detail_provider) = signal(None::<&'static ProviderPreset>);

    let (connections, set_connections) = signal(Vec::<Connection>::new());
    let (combos, set_combos) = signal(Vec::<Combo>::new());
    let (aliases, set_aliases) = signal(BTreeMap::<String, String>::new());
    let (keys, set_keys) = signal(Vec::<ApiKey>::new());
    let (settings, set_settings) = signal(Settings::default());
    let (usage, set_usage) = signal(Vec::<Value>::new());
    let (error, set_error) = signal(String::new());
    let (loading, set_loading) = signal(false);

    // Form state — provider modal.
    let (modal_open, set_modal_open) = signal(false);
    let (c_provider, set_c_provider) = signal(String::new());
    let (c_auth, set_c_auth) = signal(String::new());
    let (c_name, set_c_name) = signal(String::new());
    let (c_base, set_c_base) = signal(String::new());
    let (c_key, set_c_key) = signal(String::new());

    // Form state — combo / alias / key / settings.
    let (show_combo_form, set_show_combo_form) = signal(false);
    let (editing_combo, set_editing_combo) = signal(None::<String>);
    let (combo_name, set_combo_name) = signal(String::new());
    let (combo_kind, set_combo_kind) = signal(String::new());
    let (combo_models, set_combo_models) = signal(String::new());
    let (alias_name, set_alias_name) = signal(String::new());
    let (alias_target, set_alias_target) = signal(String::new());
    let (key_value, set_key_value) = signal(String::new());
    let (key_name, set_key_name) = signal(String::new());
    let (require_key, set_require_key) = signal(false);
    let (strategy, set_strategy) = signal(String::new());
    let (admin_password, set_admin_password) = signal(String::new());

    let load_all = {
        move || {
            set_loading.set(true);
            set_error.set(String::new());
            spawn_local(async move {
                let result = async {
                    set_connections.set(fetch::<Vec<Connection>>("/connections").await?);
                    set_combos.set(fetch::<Vec<Combo>>("/combos").await?);
                    set_aliases.set(fetch::<BTreeMap<String, String>>("/aliases").await?);
                    set_keys.set(fetch::<Vec<ApiKey>>("/keys").await?);
                    let s = fetch::<Settings>("/settings").await?;
                    set_require_key.set(s.require_api_key);
                    set_strategy.set(s.combo_strategy.clone());
                    set_settings.set(s);
                    set_usage.set(fetch::<Vec<Value>>("/usage").await?);
                    Ok::<(), String>(())
                }
                .await;
                if let Err(e) = result {
                    set_error.set(e);
                }
                set_loading.set(false);
            });
        }
    };

    // Mutasi → reload semua (satu loader, tanpa duplikasi state fetch).
    let mutate = {
        let load_all = load_all;
        move |method: &'static str, path: String, body: Value| {
            set_error.set(String::new());
            spawn_local(async move {
                if let Err(e) = crate::api::send_json(method, &path, &body).await {
                    set_error.set(e);
                }
                load_all();
            });
        }
    };

    load_all();

    let open_modal = move |p: Option<&'static ProviderPreset>| {
        set_modal_open.set(true);
        set_c_provider.set(p.map(|v| v.id).unwrap_or_default().to_owned());
        set_c_name.set(p.map(|v| v.name).unwrap_or_default().to_owned());
        set_c_auth.set(p.map(|v| v.auth_type).unwrap_or_default().to_owned());
        set_c_base.set(p.map(|v| v.base_url).unwrap_or_default().to_owned());
        set_c_key.set(String::new());
    };

    let move_combo = {
        let load_all = load_all;
        move |id: String, delta: isize| {
            let mut list = combos.get();
            let Some(pos) = list.iter().position(|c| c.id == id) else {
                return;
            };
            let target = pos as isize + delta;
            if target < 0 || target as usize >= list.len() {
                return;
            }
            list.swap(pos, target as usize);
            spawn_local(async move {
                if let Err(e) = reorder_combos(list).await {
                    set_error.set(e);
                }
                load_all();
            });
        }
    };

    let page_title = move || PAGE_TITLES[active_tab.get()];
    let query = move || search.get().trim().to_lowercase();

    let provider_section = move |cat: &'static str, title: &'static str, desc: &'static str| {
        view! {
            <section class="card section-card">
                <div class="section-head">
                    <div>
                        <h3 class="section-title">{title}</h3>
                        <p class="section-sub">{desc}</p>
                    </div>
                    <button class="btn btn-ghost" type="button" on:click=move |_| open_modal(None)>
                        "+ Tambah"
                    </button>
                </div>
                <div class="providers-grid">
                    <For
                        each=move || {
                            let q = query();
                            presets(cat)
                                .into_iter()
                                .filter(move |p| {
                                    matches_query(p.name, &q) || matches_query(p.id, &q)
                                })
                                .collect::<Vec<_>>()
                        }
                        key=|p| p.id
                        children=move |p: &'static ProviderPreset| {
                            let pid = p.id;
                            let count = move || {
                                connections.get().iter().filter(|c| c.provider == pid).count()
                            };
                            let all_off = move || {
                                let cs: Vec<_> = connections
                                    .get()
                                    .into_iter()
                                    .filter(|c| c.provider == pid)
                                    .collect();
                                !cs.is_empty() && cs.iter().all(|c| !c.is_active)
                            };
                            let initial = pid.get(0..2).unwrap_or("??").to_uppercase();
                            let logo = format!("/providers/{}.png", pid);
                            let use_logo = pid != "runcrate" && pid != "nace";
                            view! {
                                <div
                                    class=move || if all_off() { "provider-card inactive" } else { "provider-card" }
                                    on:click=move |_| set_detail_provider.set(Some(p))
                                >
                                    <div class="p-top">
                                        <div class=cat_class(p.category)>
                                            {if use_logo {
                                                view! { <img class="p-logo" src=logo alt=p.name /> }.into_any()
                                            } else {
                                                view! { <span>{initial}</span> }.into_any()
                                            }}
                                        </div>
                                        <div class="p-info">
                                            <div class="p-name">{p.name}</div>
                                            <div class="p-meta">
                                                <span class="badge badge-count">
                                                    {move || format!("{} koneksi", count())}
                                                </span>
                                            </div>
                                        </div>
                                        <button
                                            type="button"
                                            class=move || {
                                                if count() == 0 { "toggle hidden" }
                                                else if all_off() { "toggle" }
                                                else { "toggle on" }
                                            }
                                            title="Aktif / nonaktifkan provider"
                                            on:click=move |ev| {
                                                ev.stop_propagation();
                                                let active = all_off();
                                                let cs: Vec<Connection> = connections
                                                    .get()
                                                    .into_iter()
                                                    .filter(|c| c.provider == pid)
                                                    .collect();
                                                spawn_local(async move {
                                                    for c in cs {
                                                        let _ = crate::api::send_json(
                                                            "PATCH",
                                                            &format!("/connections/{}", segment(&c.id)),
                                                            &json!({ "isActive": active }),
                                                        ).await;
                                                    }
                                                    load_all();
                                                });
                                            }
                                        >
                                            <span class="toggle-knob"></span>
                                        </button>
                                    </div>
                                </div>
                            }
                        }
                    />
                </div>
            </section>
        }
    };

    let detail_view = move || -> AnyView {
        let Some(p) = detail_provider.get() else {
            return view! {}.into_any();
        };
        let pid = p.id;
        let logo = format!("/providers/{}.png", pid);
        let add_label = if p.auth_type == "apikey" { "Add API Key" } else { "Add Connection" };
        view! {
            <section class="card section-card detail-card">
                <button class="btn btn-ghost" type="button" on:click=move |_| set_detail_provider.set(None)>
                    "← Back to Providers"
                </button>
                <div class="detail-hero">
                    {if pid == "runcrate" || pid == "nace" {
                        view! { <div class="detail-logo detail-initial">{pid.get(0..2).unwrap_or("??")}</div> }.into_any()
                    } else {
                        view! { <img class="detail-logo" src=logo alt=p.name /> }.into_any()
                    }}
                    <div>
                        <h3 class="section-title">{p.name}</h3>
                        <p class="section-sub">{format!("{} · {}", pid, p.category)}</p>
                    </div>
                </div>
            </section>

            <section class="card section-card detail-card">
                <div class="section-head">
                    <div>
                        <h3 class="section-title">"Connections"</h3>
                        <p class="section-sub">"Kredensial tersimpan untuk provider ini."</p>
                    </div>
                    <button class="btn btn-primary" type="button" on:click=move |_| open_modal(Some(p))>
                        {add_label}
                    </button>
                </div>
                {move || {
                    let list: Vec<Connection> = connections
                        .get()
                        .into_iter()
                        .filter(|c| c.provider == pid)
                        .collect();
                    if list.is_empty() {
                        return view! {
                            <div class="empty-state">
                                <div class="empty-shape"></div>
                                <p>"No connections yet"</p>
                                <span class="muted">"Tambah koneksi untuk mulai memakai provider ini."</span>
                            </div>
                        }.into_any();
                    }
                    view! {
                        <div class="table-wrap">
                            <table class="data-table">
                                <thead><tr><th>"Nama"</th><th>"API Key"</th><th>"Base URL"</th><th>"Status"</th><th>"Aksi"</th></tr></thead>
                                <tbody>
                                    <For
                                        each=move || {
                                            connections.get().into_iter().filter(|c| c.provider == pid).collect::<Vec<_>>()
                                        }
                                        key=|c| c.id.clone()
                                        children=move |c: Connection| {
                                            let cid = segment(&c.id);
                                            let cid_del = cid.clone();
                                            let name = c.name.clone().unwrap_or_else(|| p.name.to_owned());
                                            let masked = masked_key(&c.data);
                                            let base = c.data.get("baseUrl").and_then(Value::as_str)
                                                .unwrap_or("—").to_owned();
                                            view! {
                                                <tr>
                                                    <td>{name}</td>
                                                    <td class="mono">{masked}</td>
                                                    <td class="mono">{base}</td>
                                                    <td>{if c.is_active { "Aktif" } else { "Nonaktif" }}</td>
                                                    <td class="row-actions">
                                                        <button class="btn btn-small btn-ghost" type="button" on:click=move |_| mutate(
                                                            "PATCH",
                                                            format!("/connections/{}", cid),
                                                            json!({ "isActive": !c.is_active }),
                                                        )>"Toggle"</button>
                                                        <button class="btn btn-small btn-danger" type="button" on:click=move |_| mutate(
                                                            "DELETE",
                                                            format!("/connections/{}", cid_del),
                                                            json!({}),
                                                        )>"Hapus"</button>
                                                    </td>
                                                </tr>
                                            }
                                        }
                                    />
                                </tbody>
                            </table>
                        </div>
                    }.into_any()
                }}
            </section>

            <section class="card section-card detail-card">
                <div class="section-head"><h3 class="section-title">"Round Robin"</h3></div>
                <div class="form-grid">
                    <label class="field checkbox-row">
                        <input
                            type="checkbox"
                            prop:checked=move || settings.get().combo_strategy == "round_robin"
                            on:change=move |ev| {
                                let mut s = settings.get();
                                s.combo_strategy = if event_target_checked(&ev) { "round_robin".to_owned() } else { String::new() };
                                let body = serde_json::to_value(s).unwrap_or_else(|_| json!({}));
                                mutate("PUT", "/settings".to_owned(), body);
                            }
                        />
                        <span>"Aktifkan round robin untuk provider ini"</span>
                    </label>
                    <label class="field">
                        <span>"Sticky:"</span>
                        <input
                            type="number" min="1"
                            value=move || settings.get().combo_sticky_round_robin_limit.to_string()
                            on:change=move |ev| {
                                let n = event_target_value(&ev).parse::<usize>().unwrap_or(1);
                                let mut s = settings.get();
                                s.combo_sticky_round_robin_limit = n;
                                let body = serde_json::to_value(s).unwrap_or_else(|_| json!({}));
                                mutate("PUT", "/settings".to_owned(), body);
                            }
                        />
                    </label>
                </div>
            </section>

            <section class="card section-card detail-card">
                <div class="section-head">
                    <div>
                        <h3 class="section-title">"Available Models"</h3>
                        <p class="section-sub">{format!("{} model dari katalog 9router.", models_for(pid).len())}</p>
                    </div>
                </div>
                {move || {
                    let models: &'static [ModelPreset] = models_for(pid);
                    if models.is_empty() {
                        return view! {
                            <div class="empty-state">
                                <div class="empty-shape"></div>
                                <p>"Tidak ada model statis untuk provider ini."</p>
                            </div>
                        }.into_any();
                    }
                    view! {
                        <div class="model-grid">
                            <For
                                each=move || models.iter()
                                key=|m| m.id
                                children=move |m: &ModelPreset| view! {
                                    <div class="model-card">
                                        <div class="model-name">{m.name}</div>
                                        <div class="model-id mono">{m.id}</div>
                                        {if m.kind.is_empty() {
                                            view! {}.into_any()
                                        } else {
                                            view! { <span class="badge badge-count">{m.kind}</span> }.into_any()
                                        }}
                                    </div>
                                }
                            />
                        </div>
                    }.into_any()
                }}
            </section>
        }.into_any()
    };

    view! {
        <div class="app-shell">
            <aside class="sidebar">
                <div class="traffic" aria-hidden="true">
                    <span class="t-dot t-red"></span><span class="t-dot t-yellow"></span><span class="t-dot t-green"></span>
                </div>
                <div class="brand">
                    <div class="brand-mark">"A"</div>
                    <div>
                        <div class="brand-title">"AmbisRouter"</div>
                        <div class="brand-sub">"Rust gateway · v0.1"</div>
                    </div>
                </div>

                <nav class="nav">
                    <div class="nav-label">"Dashboard"</div>
                    <button class=move || tab_class(active_tab.get(), 0) on:click=move |_| set_active_tab.set(0)>
                        <span class="nav-icon">"E"</span><span class="nav-text">"Endpoint & Key"</span>
                    </button>
                    <button class=move || tab_class(active_tab.get(), 1) on:click=move |_| set_active_tab.set(1)>
                        <span class="nav-icon">"P"</span><span class="nav-text">"Providers"</span>
                    </button>
                    <button class=move || tab_class(active_tab.get(), 2) on:click=move |_| set_active_tab.set(2)>
                        <span class="nav-icon">"C"</span><span class="nav-text">"Combo & Vision Adapter"</span>
                    </button>
                    <button class=move || tab_class(active_tab.get(), 3) on:click=move |_| set_active_tab.set(3)>
                        <span class="nav-icon">"U"</span><span class="nav-text">"Usage"</span>
                    </button>
                    <button class=move || tab_class(active_tab.get(), 13) on:click=move |_| set_active_tab.set(13)>
                        <span class="nav-icon">"T"</span><span class="nav-text">"Chat Test"</span>
                    </button>

                    <div class="nav-label">"Tools"</div>
                    <button class=move || tab_class(active_tab.get(), 4) on:click=move |_| set_active_tab.set(4)>
                        <span class="nav-icon">"Q"</span><span class="nav-text">"Quota Tracker"</span>
                    </button>
                    <button class=move || tab_class(active_tab.get(), 5) on:click=move |_| set_active_tab.set(5)>
                        <span class="nav-icon">"T"</span><span class="nav-text">"Token Saver"</span>
                    </button>
                    <button class=move || tab_class(active_tab.get(), 6) on:click=move |_| set_active_tab.set(6)>
                        <span class="nav-icon">&gt;</span><span class="nav-text">"CLI Tools"</span>
                    </button>
                    <button
                        class=move || tab_class(active_tab.get(), 7)
                        on:click=move |_| {
                            let next = !media_open.get();
                            set_media_open.set(next);
                            if next { set_active_tab.set(7); }
                        }
                    >
                        <span class="nav-icon">"M"</span><span class="nav-text">"Media Providers"</span>
                        <span class=move || if media_open.get() { "nav-chevron open" } else { "nav-chevron" }>"›"</span>
                    </button>
                    <div class=move || if media_open.get() { "subnav" } else { "subnav hidden" }>
                        <For
                            each=move || MEDIA_INDICES.to_vec()
                            key=|i| *i
                            children=move |i: usize| {
                                view! {
                                    <button
                                        class=move || sub_class(if active_tab.get() == 7 { media_child.get() } else { usize::MAX }, i)
                                        on:click=move |_| {
                                            set_active_tab.set(7);
                                            set_media_child.set(i);
                                        }
                                    >
                                        <span class="sub-dot"></span>{MEDIA_NAMES[i]}
                                    </button>
                                }
                            }
                        />
                    </div>

                    <div class="nav-label">"System"</div>
                    <button class=move || tab_class(active_tab.get(), 8) on:click=move |_| set_active_tab.set(8)>
                        <span class="nav-icon">"X"</span><span class="nav-text">"Proxy Pools"</span>
                    </button>
                    <button class=move || tab_class(active_tab.get(), 9) on:click=move |_| set_active_tab.set(9)>
                        <span class="nav-icon">"S"</span><span class="nav-text">"Skills"</span>
                    </button>
                    <button class=move || tab_class(active_tab.get(), 10) on:click=move |_| set_active_tab.set(10)>
                        <span class="nav-icon">"L"</span><span class="nav-text">"Console Log"</span>
                    </button>
                    <button class=move || tab_class(active_tab.get(), 11) on:click=move |_| set_active_tab.set(11)>
                        <span class="nav-icon">"R"</span><span class="nav-text">"Translator"</span>
                    </button>
                    <button class=move || tab_class(active_tab.get(), 12) on:click=move |_| set_active_tab.set(12)>
                        <span class="nav-icon">"G"</span><span class="nav-text">"Settings"</span>
                    </button>
                </nav>

                <div class="sidebar-foot">
                    <div class="side-status"><span class="pill-dot"></span>"Local gateway"</div>
                    <button
                        class="side-import"
                        on:click=move |_| mutate("POST", "/import/9router".to_owned(), json!({}))
                    >
                        "Import dari 9router"
                    </button>
                </div>
            </aside>

            <div class="main-column">
                <header class="topbar">
                    <div class="crumb">
                        <div class="crumb-title">{page_title}</div>
                        <div class="crumb-sub">"Dashboard / "{page_title}</div>
                    </div>
                    <div class="top-actions">
                        <label class="search">
                            <span class="search-glyph">"⌕"</span>
                            <input
                                placeholder="Cari di halaman ini..."
                                value=move || search.get()
                                on:input=move |ev| set_search.set(event_target_value(&ev))
                            />
                        </label>
                        <span class="pill"><span class="pill-dot"></span>"Local gateway"</span>
                        <button class="copy-btn" type="button" title="Endpoint OpenAI-compatible">
                            "http://localhost:20128/v1"
                        </button>
                    </div>
                </header>

                <main class="content">
                    <div class=move || if loading.get() { "status" } else { "status hidden" }>"Memuat…"</div>
                    <div class=move || if error.get().is_empty() { "banner hidden" } else { "banner" }>
                        {move || error.get()}
                    </div>

                    {/* 1 — Endpoint & Key */}
                    <section class=move || page_class(active_tab.get(), 0)>
                        <div class="page-head">
                            <div><h2 class="page-title">"Endpoint & Key"</h2><p class="page-sub">"Base URL, API key, dan alias routing."</p></div>
                        </div>
                        <div class="cards-two">
                            <div class="card endpoint-card">
                                <div class="section-head"><h3 class="section-title">"Endpoint"</h3><span class="badge badge-live">"aktif"</span></div>
                                <div class="endpoint-url">"http://localhost:20128/v1"</div>
                                <p class="hint">"Kompatibel dengan OpenAI SDK. Gunakan API key di bawah bila diwajibkan."</p>
                            </div>
                            <div class="card">
                                <div class="section-head"><h3 class="section-title">"Tambah API key"</h3></div>
                                <form
                                    class="form-grid"
                                    on:submit=move |ev| {
                                        ev.prevent_default();
                                        let value = key_value.get().trim().to_owned();
                                        if value.is_empty() { return; }
                                        mutate("POST", "/keys".to_owned(), json!({ "key": value, "name": key_name.get() }));
                                        set_key_value.set(String::new());
                                        set_key_name.set(String::new());
                                    }
                                >
                                    <label class="field"><span>"Nama"</span><input placeholder="Opsional" value=move || key_name.get() on:input=move |ev| set_key_name.set(event_target_value(&ev)) /></label>
                                    <label class="field"><span>"Key"</span><input placeholder="sk-..." value=move || key_value.get() on:input=move |ev| set_key_value.set(event_target_value(&ev)) /></label>
                                    <div class="form-actions"><button class="btn btn-primary" type="submit">"Tambah key"</button></div>
                                </form>
                            </div>
                        </div>
                        <div class="card table-card">
                            <div class="section-head"><h3 class="section-title">"API keys"</h3><span class="muted">{move || format!("{} key", keys.get().len())}</span></div>
                            <div class="table-wrap">
                                <table>
                                    <thead><tr><th>Nama</th><th>Key</th><th>Status</th><th>Aksi</th></tr></thead>
                                    <tbody>
                                        <For
                                            each=move || {
                                                let q = query();
                                                keys.get().into_iter().filter(move |k| {
                                                    matches_query(k.name.as_deref().unwrap_or_default(), &q)
                                                        || matches_query(&k.key, &q)
                                                }).collect::<Vec<_>>()
                                            }
                                            key=|k| k.id.clone()
                                            children=move |k: ApiKey| {
                                                let id = k.id.clone();
                                                view! {
                                                    <tr>
                                                        <td>{k.name.unwrap_or_else(|| "—".to_owned())}</td>
                                                        <td class="mono">{k.key}</td>
                                                        <td><span class=move || if k.is_active { "badge badge-live" } else { "badge badge-off" }>{if k.is_active { "aktif" } else { "nonaktif" }}</span></td>
                                                        <td><button class="btn btn-small btn-danger" on:click=move |_| mutate("DELETE", format!("/keys/{}", segment(&id)), json!({}))>"Hapus"</button></td>
                                                    </tr>
                                                }
                                            }
                                        />
                                    </tbody>
                                </table>
                            </div>
                        </div>
                        <div class="card table-card">
                            <div class="section-head"><h3 class="section-title">"Aliases"</h3><span class="muted">"Nama model alternatif → target"</span></div>
                            <form
                                class="form-grid"
                                on:submit=move |ev| {
                                    ev.prevent_default();
                                    let name = alias_name.get().trim().to_owned();
                                    let target = alias_target.get().trim().to_owned();
                                    if name.is_empty() || target.is_empty() { return; }
                                    mutate("PUT", "/aliases".to_owned(), json!({ "name": name, "target": target }));
                                    set_alias_name.set(String::new());
                                    set_alias_target.set(String::new());
                                }
                            >
                                <label class="field"><span>"Alias"</span><input placeholder="model-alias" value=move || alias_name.get() on:input=move |ev| set_alias_name.set(event_target_value(&ev)) /></label>
                                <label class="field"><span>"Target"</span><input placeholder="provider/model" value=move || alias_target.get() on:input=move |ev| set_alias_target.set(event_target_value(&ev)) /></label>
                                <div class="form-actions"><button class="btn btn-primary" type="submit">"Simpan alias"</button></div>
                            </form>
                            <div class="table-wrap">
                                <table>
                                    <thead><tr><th>Alias</th><th>Target</th><th>Aksi</th></tr></thead>
                                    <tbody>
                                        <For
                                            each=move || {
                                                let q = query();
                                                aliases.get().into_iter().filter(move |(n, t)| {
                                                    matches_query(n, &q) || matches_query(t, &q)
                                                }).collect::<Vec<_>>()
                                            }
                                            key=|(name, _)| name.clone()
                                            children=move |(name, target): (String, String)| {
                                                let url_name = segment(&name);
                                                view! {
                                                    <tr>
                                                        <td class="mono">{name}</td>
                                                        <td class="mono">{target}</td>
                                                        <td><button class="btn btn-small btn-danger" on:click=move |_| mutate("DELETE", format!("/aliases/{url_name}"), json!({}))>"Hapus"</button></td>
                                                    </tr>
                                                }
                                            }
                                        />
                                    </tbody>
                                </table>
                            </div>
                        </div>
                    </section>

                    {/* 2 — Providers */}
                    <section class=move || page_class(active_tab.get(), 1)>
                        <div class="page-head">
                            <div><h2 class="page-title">"Providers"</h2><p class="page-sub">"{visible().count()} preset tersedia dari katalog 9router."</p></div>
                            <button class="btn btn-primary" type="button" on:click=move |_| open_modal(None)>"+ Tambah koneksi"</button>
                        </div>
                        <div class=move || if detail_provider.get().is_some() { "hidden" } else { "" }>
                            {provider_section("webCookie", "Web Cookie", "Login browser / cookie sesi.")}
                            {provider_section("oauth", "OAuth", "Koneksi OAuth resmi.")}
                            {provider_section("freeTier", "Free Tier", "Provider dengan kuota gratis.")}
                            {provider_section("apikey", "API Key", "Provider berbasis kunci API.")}
                        </div>
                        <div class=move || if detail_provider.get().is_some() { "" } else { "hidden" }>
                            {detail_view}
                        </div>
                    </section>

                    {/* 3 — Combo & Vision Adapter */}
                    <section class=move || page_class(active_tab.get(), 2)>
                        <div class="page-head">
                            <div><h2 class="page-title">"Combo & Vision Adapter"</h2><p class="page-sub">"Rantai fallback model untuk Cursor / Claude."</p></div>
                            <button class="btn btn-primary" type="button" on:click=move |_| {
                                set_editing_combo.set(None);
                                set_combo_name.set(String::new());
                                set_combo_kind.set(String::new());
                                set_combo_models.set(String::new());
                                set_show_combo_form.set(true);
                            }>
                                "+ Buat combo"
                            </button>
                        </div>
                        <div class="combo-banner">
                            <span class="banner-icon">"i"</span>
                            <div><strong>"Cursor / Claude Default"</strong><p>"Susun model ids berurutan; yang gagal otomatis lanjut ke model berikutnya."</p></div>
                        </div>
                        <form
                            class=move || if show_combo_form.get() { "card form-card" } else { "card form-card hidden" }
                            on:submit=move |ev| {
                                ev.prevent_default();
                                let name = combo_name.get().trim().to_owned();
                                let models: Vec<String> = combo_models.get().split(',')
                                    .map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
                                if name.is_empty() || models.is_empty() { return; }
                                let editing = editing_combo.get();
                                let body = json!({
                                    "id": editing.clone().unwrap_or_default(),
                                    "name": name,
                                    "kind": combo_kind.get(),
                                    "models": models,
                                });
                                spawn_local(async move {
                                    if let Some(id) = editing {
                                        let _ = crate::api::send_json(
                                            "DELETE", &format!("/combos/{}", segment(&id)), &json!({}),
                                        ).await;
                                    }
                                    if let Err(e) = crate::api::send_json("POST", "/combos", &body).await {
                                        set_error.set(e);
                                    }
                                    set_show_combo_form.set(false);
                                    set_editing_combo.set(None);
                                    set_combo_name.set(String::new());
                                    set_combo_kind.set(String::new());
                                    set_combo_models.set(String::new());
                                    load_all();
                                });
                            }
                        >
                            <label class="field"><span>"Nama"</span><input placeholder="cursor-default" value=move || combo_name.get() on:input=move |ev| set_combo_name.set(event_target_value(&ev)) /></label>
                            <label class="field"><span>"Kind"</span><input placeholder="llm" value=move || combo_kind.get() on:input=move |ev| set_combo_kind.set(event_target_value(&ev)) /></label>
                            <label class="field field-wide"><span>"Models (pisah koma)"</span><textarea rows="3" placeholder="openai/gpt-4o, anthropic/claude-sonnet" on:input=move |ev| set_combo_models.set(event_target_value(&ev))>{move || combo_models.get()}</textarea></label>
                            <div class="form-actions">
                                <button class="btn btn-ghost" type="button" on:click=move |_| set_show_combo_form.set(false)>"Batal"</button>
                                <button class="btn btn-primary" type="submit">"Simpan combo"</button>
                            </div>
                        </form>
                        <div class="combo-toolbar">
                            <span class="muted">{move || format!("{} combo tersimpan", combos.get().len())}</span>
                            <span class="badge badge-cookie">"fallback — urutan penting"</span>
                        </div>
                        <div class="combo-grid">
                            <For
                                each=move || {
                                    let q = query();
                                    combos.get().into_iter().filter(move |c| {
                                        matches_query(&c.name, &q)
                                            || c.models.iter().any(|m| matches_query(m, &q))
                                    }).collect::<Vec<_>>()
                                }
                                key=|c| c.id.clone()
                                children=move |c: Combo| {
                                    let id = c.id.clone();
                                    let id_up = id.clone();
                                    let id_down = id.clone();
                                    let id_edit = id.clone();
                                    let name = c.name.clone();
                                    let kind = c.kind.clone().unwrap_or_else(|| "llm".to_owned());
                                    let models = c.models.clone();
                                    let models_edit = models.clone();
                                    view! {
                                        <div class="combo-card">
                                            <div class="combo-head">
                                                <div>
                                                    <div class="combo-name">{name.clone()}</div>
                                                    <div class="combo-kind">{kind.clone()}</div>
                                                </div>
                                                <div class="combo-actions">
                                                    <button class="btn-icon" type="button" title="Naik" on:click=move |_| move_combo(id_up.clone(), -1)>"↑"</button>
                                                    <button class="btn-icon" type="button" title="Turun" on:click=move |_| move_combo(id_down.clone(), 1)>"↓"</button>
                                                    <button class="btn-icon" type="button" title="Edit" on:click=move |_| {
                                                        set_editing_combo.set(Some(id_edit.clone()));
                                                        set_combo_name.set(name.clone());
                                                        set_combo_kind.set(kind.clone());
                                                        set_combo_models.set(models_edit.join(", "));
                                                        set_show_combo_form.set(true);
                                                    }>"✎"</button>
                                                    <button class="btn-icon btn-danger" type="button" title="Hapus" on:click=move |_| mutate("DELETE", format!("/combos/{}", segment(&id)), json!({}))>"×"</button>
                                                </div>
                                            </div>
                                            <div class="chips">
                                                <For
                                                    each=move || models.clone()
                                                    key=|m| m.clone()
                                                    children=move |m: String| view! { <span class="chip">{m}</span> }
                                                />
                                            </div>
                                        </div>
                                    }
                                }
                            />
                        </div>
                    </section>

                    {/* 4 — Usage */}
                    <section class=move || page_class(active_tab.get(), 3)>
                        <div class="page-head">
                            <div><h2 class="page-title">"Usage"</h2><p class="page-sub">"Statistik request dari log lokal."</p></div>
                        </div>
                        <div class="stats-grid">
                            <div class="stat-card">
                                <div class="stat-label">"Total request"</div>
                                <div class="stat-value">{move || usage.get().len().to_string()}</div>
                                <div class="stat-foot">"semua periode"</div>
                            </div>
                            <div class="stat-card">
                                <div class="stat-label">"Error rate"</div>
                                <div class="stat-value">{move || {
                                    let u = usage.get();
                                    let bad = u.iter().filter(|e| num(e, "status") >= 400.0).count();
                                    let rate = if u.is_empty() { 0.0 } else { bad as f64 * 100.0 / u.len() as f64 };
                                    format!("{rate:.1}%")
                                }}</div>
                                <div class="stat-foot">"status ≥ 400"</div>
                            </div>
                            <div class="stat-card">
                                <div class="stat-label">"Avg latency"</div>
                                <div class="stat-value">{move || {
                                    let u = usage.get();
                                    let avg = if u.is_empty() { 0.0 } else {
                                        u.iter().map(|e| num(e, "latency_ms")).sum::<f64>() / u.len() as f64
                                    };
                                    format!("{avg:.0} ms")
                                }}</div>
                                <div class="stat-foot">"rata-rata per request"</div>
                            </div>
                            <div class="stat-card">
                                <div class="stat-label">"Tokens"</div>
                                <div class="stat-value">{move || {
                                    let total: u64 = usage.get().iter()
                                        .map(|e| (num(e, "prompt_tokens") + num(e, "completion_tokens")) as u64)
                                        .sum();
                                    total.to_string()
                                }}</div>
                                <div class="stat-foot">"prompt + completion"</div>
                            </div>
                        </div>
                        <div class="card table-card">
                            <div class="section-head"><h3 class="section-title">"Detail request"</h3><span class="muted">"log terbaru"</span></div>
                            <div class="table-wrap">
                                <table>
                                    <thead><tr><th>Waktu</th><th>Model</th><th>Provider</th><th>Status</th><th>Latensi</th><th>Prompt</th><th>Completion</th></tr></thead>
                                    <tbody>
                                        <For
                                            each=move || {
                                                let q = query();
                                                usage.get().into_iter().filter(move |e| {
                                                    matches_query(&field(e, "model"), &q)
                                                        || matches_query(&field(e, "provider"), &q)
                                                }).collect::<Vec<_>>()
                                            }
                                            key=|e| e.to_string()
                                            children=move |e: Value| {
                                                let err = is_error(&e);
                                                view! {
                                                <tr>
                                                    <td class="mono">{field(&e, "ts_ms")}</td>
                                                    <td>{field(&e, "model")}</td>
                                                    <td>{field(&e, "provider")}</td>
                                                    <td><span class=move || if err { "badge badge-error" } else { "badge badge-live" }>{field(&e, "status")}</span></td>
                                                    <td>{field(&e, "latency_ms")}</td>
                                                    <td>{field(&e, "prompt_tokens")}</td>
                                                    <td>{field(&e, "completion_tokens")}</td>
                                                </tr>
                                                }
                                            }
                                        />
                                    </tbody>
                                </table>
                            </div>
                        </div>
                    </section>

                    {/* 5 — 12: placeholder modern */}
                    <section class=move || page_class(active_tab.get(), 4)>
                        <EmptyPage title="Quota Tracker" body="Pantau kuota tiap provider di sini." />
                    </section>
                    <section class=move || page_class(active_tab.get(), 5)>
                        <EmptyPage title="Token Saver" body="Analisis penghematan token akan tampil di sini." />
                    </section>
                    <section class=move || page_class(active_tab.get(), 6)>
                        <EmptyPage title="CLI Tools" body="Perintah CLI dan generator konfigurasi." />
                    </section>
                    <section class=move || page_class(active_tab.get(), 7)>
                        <div class="page-head">
                            <div><h2 class="page-title">{move || MEDIA_NAMES[media_child.get()]}</h2><p class="page-sub">"Media Providers · build Rust"</p></div>
                        </div>
                        <EmptyPage title="Media Providers" body="Pilih salah satu submenu untuk melihat modul media." />
                    </section>
                    <section class=move || page_class(active_tab.get(), 8)>
                        <EmptyPage title="Proxy Pools" body="Kelola pool proxy outbound di sini." />
                    </section>
                    <section class=move || page_class(active_tab.get(), 9)>
                        <EmptyPage title="Skills" body="Daftar skill dan tool agent." />
                    </section>
                    <section class=move || page_class(active_tab.get(), 10)>
                        <EmptyPage title="Console Log" body="Log konsol gateway real-time." />
                    </section>
                    <section class=move || page_class(active_tab.get(), 11)>
                        <EmptyPage title="Translator" body="Terjemahan multiprovider akan tersedia di sini." />
                    </section>

                    {/* 14 — Chat Test */}
                    <section class=move || page_class(active_tab.get(), 13)>
                        <div class="page-head">
                            <div><h2 class="page-title">"Chat Test"</h2><p class="page-sub">"Coba model aktif lewat endpoint OpenAI-compatible."</p></div>
                        </div>
                        <ChatPlayground />
                    </section>

                    {/* 13 — Settings */}
                    <section class=move || page_class(active_tab.get(), 12)>
                        <div class="page-head">
                            <div><h2 class="page-title">"Settings"</h2><p class="page-sub">"Konfigurasi gateway, akses admin, dan migrasi."</p></div>
                        </div>
                        <div class="settings-grid">
                            <div class="card">
                                <div class="section-head"><h3 class="section-title">"Gateway"</h3></div>
                                <form
                                    class="form-grid"
                                    on:submit=move |ev| {
                                        ev.prevent_default();
                                        let mut s = settings.get();
                                        s.require_api_key = require_key.get();
                                        s.combo_strategy = strategy.get();
                                        let body = serde_json::to_value(s).unwrap_or_else(|_| json!({}));
                                        mutate("PUT", "/settings".to_owned(), body);
                                    }
                                >
                                    <label class="field field-wide checkbox-row">
                                        <input
                                            type="checkbox"
                                            prop:checked=move || require_key.get()
                                            on:change=move |ev| set_require_key.set(event_target_checked(&ev))
                                        />
                                        <span>"Wajibkan API key untuk /v1"</span>
                                    </label>
                                    <label class="field field-wide"><span>"Combo strategy"</span><input placeholder="fallback" value=move || strategy.get() on:input=move |ev| set_strategy.set(event_target_value(&ev)) /></label>
                                    <div class="form-actions"><button class="btn btn-primary" type="submit">"Simpan pengaturan"</button></div>
                                </form>
                            </div>
                            <div class="card">
                                <div class="section-head"><h3 class="section-title">"Login admin"</h3><span class="badge badge-count">"Basic auth"</span></div>
                                <form
                                    class="form-grid"
                                    on:submit=move |ev| {
                                        ev.prevent_default();
                                        crate::api::set_password(&admin_password.get());
                                        load_all();
                                    }
                                >
                                    <label class="field field-wide"><span>"Password"</span><input type="password" placeholder="Admin password" value=move || admin_password.get() on:input=move |ev| set_admin_password.set(event_target_value(&ev)) /></label>
                                    <div class="form-actions"><button class="btn btn-primary" type="submit">"Login"</button></div>
                                </form>
                            </div>
                            <div class="card">
                                <div class="section-head"><h3 class="section-title">"Migrasi"</h3></div>
                                <p class="hint">"Impor koneksi, combo, dan key dari instalasi 9router lokal."</p>
                                <button class="btn btn-ghost" on:click=move |_| mutate("POST", "/import/9router".to_owned(), json!({}))>
                                    "Import dari 9router"
                                </button>
                            </div>
                        </div>
                    </section>
                </main>
            </div>
        </div>

        {/* Modal tambah koneksi provider */}
        <div class=move || if modal_open.get() { "modal-backdrop" } else { "modal-backdrop hidden" }>
            <div class="modal">
                <div class="modal-head">
                    <h3>"Tambah koneksi provider"</h3>
                    <button class="modal-close" type="button" on:click=move |_| set_modal_open.set(false)>"×"</button>
                </div>
                <form
                    on:submit=move |ev| {
                        ev.prevent_default();
                        let provider = c_provider.get().trim().to_owned();
                        if provider.is_empty() { return; }
                        let name = c_name.get().trim().to_owned();
                        let body = json!({
                            "provider": provider,
                            "authType": c_auth.get(),
                            "name": if name.is_empty() { Value::Null } else { Value::String(name) },
                            "priority": 0,
                            "isActive": true,
                            "data": { "baseUrl": c_base.get(), "apiKey": c_key.get() },
                        });
                        set_modal_open.set(false);
                        mutate("POST", "/connections".to_owned(), body);
                    }
                >
                    <div class="modal-body form-grid">
                        <label class="field field-wide"><span>"Preset 9router"</span>
                            <select on:change=move |ev| {
                                let id = event_target_value(&ev);
                                if let Some(p) = get(&id) {
                                    set_c_provider.set(p.id.to_owned());
                                    set_c_name.set(p.name.to_owned());
                                    if !p.auth_type.is_empty() { set_c_auth.set(p.auth_type.to_owned()); }
                                    if !p.base_url.is_empty() { set_c_base.set(p.base_url.to_owned()); }
                                }
                            }>
                                <option value="">"— pilih preset —"</option>
                                <optgroup label="Web cookie"><For each=move || presets("webCookie") key=|p| p.id children=move |p| view! { <option value=p.id>{p.name}</option> } /></optgroup>
                                <optgroup label="OAuth"><For each=move || presets("oauth") key=|p| p.id children=move |p| view! { <option value=p.id>{p.name}</option> } /></optgroup>
                                <optgroup label="Free tier"><For each=move || presets("freeTier") key=|p| p.id children=move |p| view! { <option value=p.id>{p.name}</option> } /></optgroup>
                                <optgroup label="Free"><For each=move || presets("free") key=|p| p.id children=move |p| view! { <option value=p.id>{p.name}</option> } /></optgroup>
                                <optgroup label="API key"><For each=move || presets("apikey") key=|p| p.id children=move |p| view! { <option value=p.id>{p.name}</option> } /></optgroup>
                            </select>
                        </label>
                        <label class="field"><span>"Provider id"</span><input placeholder="openrouter" value=move || c_provider.get() on:input=move |ev| set_c_provider.set(event_target_value(&ev)) /></label>
                        <label class="field"><span>"Nama"</span><input placeholder="Nama koneksi" value=move || c_name.get() on:input=move |ev| set_c_name.set(event_target_value(&ev)) /></label>
                        <label class="field"><span>"Auth type"</span><input placeholder="apikey" value=move || c_auth.get() on:input=move |ev| set_c_auth.set(event_target_value(&ev)) /></label>
                        <label class="field"><span>"Base URL"</span><input placeholder="https://..." value=move || c_base.get() on:input=move |ev| set_c_base.set(event_target_value(&ev)) /></label>
                        <label class="field field-wide"><span>"API key / token / cookie"</span><input placeholder="Masukkan kredensial" value=move || c_key.get() on:input=move |ev| set_c_key.set(event_target_value(&ev)) /></label>
                    </div>
                    <div class="modal-foot">
                        <button class="btn btn-ghost" type="button" on:click=move |_| set_modal_open.set(false)>"Batal"</button>
                        <button class="btn btn-primary" type="submit">"Simpan"</button>
                    </div>
                </form>
            </div>
        </div>
    }
}
