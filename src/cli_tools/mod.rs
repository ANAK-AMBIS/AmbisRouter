//! Mengatur alat coding di komputer ini supaya memakai router: Claude Code, Codex, OpenCode,
//! Cline, dan Copilot di VS Code. Hanya isian yang diperlukan yang diubah. File asli disalin ke
//! sebelahnya (`….ambis-backup`), dan `restore` mengembalikan isian itu ke nilai lamanya.

mod edit;

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::secrets::write_private;
use edit::{at, drop, set, Change, Kind};

/// Nama provider di config Codex dan OpenCode.
const ID: &str = "ambisrouter";
const NAME: &str = "AmbisRouter";

/// Isi file dibaca lalu ditulis lagi; dua permintaan sekaligus akan saling menimpa.
static BUSY: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Claude,
    Codex,
    OpenCode,
    Cline,
    Copilot,
}

impl Tool {
    pub const ALL: [Self; 5] = [Self::Claude, Self::Codex, Self::OpenCode, Self::Cline, Self::Copilot];

    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Cline => "cline",
            Self::Copilot => "copilot",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.id() == id)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Cline => "Cline",
            Self::Copilot => "GitHub Copilot (VS Code)",
        }
    }
}

/// Letak config dan program di komputer ini, serta alamat router dari komputer ini.
#[derive(Clone, Debug)]
pub struct Machine {
    pub base: String,
    pub claude: PathBuf,
    /// Catatan Claude Code sendiri, terpisah dari `settings.json`.
    pub claude_state: PathBuf,
    pub codex: PathBuf,
    pub opencode: PathBuf,
    pub cline: PathBuf,
    /// Folder `User` milik VS Code.
    pub vscode: PathBuf,
    /// Folder tempat program dicari.
    pub programs: Vec<PathBuf>,
}

impl Machine {
    /// Semua config di bawah satu folder pengguna.
    pub fn at(home: &Path, base: &str) -> Self {
        let vscode = if cfg!(windows) {
            home.join("AppData/Roaming/Code/User")
        } else if cfg!(target_os = "macos") {
            home.join("Library/Application Support/Code/User")
        } else {
            home.join(".config/Code/User")
        };
        Self {
            base: base.into(),
            claude: home.join(".claude"),
            claude_state: home.join(".claude.json"),
            codex: home.join(".codex"),
            opencode: home.join(".config/opencode"),
            cline: home.join(".cline"),
            vscode,
            programs: vec![home.join(".local/bin"), home.join(".opencode/bin")],
        }
    }

    /// Sama seperti yang dibaca alat-alatnya: folder pengguna, atau env milik alat itu.
    pub fn from_env() -> Option<Self> {
        let dir = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = dir("USERPROFILE").or_else(|| dir("HOME"))?;
        let mut machine = Self::at(&home, &crate::local_guard::own_address());
        if let Some(claude) = dir("CLAUDE_CONFIG_DIR") {
            machine.claude_state = claude.join(".claude.json");
            machine.claude = claude;
        }
        if let Some(codex) = dir("CODEX_HOME") {
            machine.codex = codex;
        }
        if let Some(config) = dir("XDG_CONFIG_HOME") {
            machine.opencode = config.join("opencode");
        }
        if let Some(cline) = dir("CLINE_DIR") {
            machine.cline = cline;
        }
        if let Some(data) = dir("APPDATA").filter(|_| cfg!(windows)) {
            machine.vscode = data.join("Code/User");
            machine.programs.push(data.join("npm"));
        }
        if let Some(path) = std::env::var_os("PATH") {
            machine.programs.extend(std::env::split_paths(&path));
        }
        Some(machine)
    }

    fn has_program(&self, name: &str) -> bool {
        let ends: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
        self.programs.iter().any(|dir| ends.iter().any(|end| dir.join(format!("{name}{end}")).is_file()))
    }

    fn installed(&self, tool: Tool) -> bool {
        match tool {
            Tool::Claude => self.has_program("claude") || self.claude.join("settings.json").is_file(),
            Tool::Codex => self.has_program("codex") || self.codex.join("config.toml").is_file(),
            Tool::OpenCode => self.has_program("opencode") || self.opencode_file().is_file(),
            Tool::Cline => self.has_program("cline") || self.cline.join("data/globalState.json").is_file(),
            Tool::Copilot => self.vscode.is_dir(),
        }
    }

    /// OpenCode membaca `opencode.jsonc` paling akhir, jadi itu yang menang kalau ada.
    fn opencode_file(&self) -> PathBuf {
        let commented = self.opencode.join("opencode.jsonc");
        if commented.is_file() { commented } else { self.opencode.join("opencode.json") }
    }
}

/// Yang ditulis ke config alat.
#[derive(Clone, Debug, Default)]
pub struct Choice {
    pub key: String,
    pub model: String,
    /// Model per tingkat Claude Code; kosong berarti `model`.
    pub opus: Option<String>,
    pub sonnet: Option<String>,
    pub haiku: Option<String>,
    pub context: i64,
    pub output: i64,
    pub vision: bool,
}

enum Edits {
    Fields(Kind, Vec<Change>),
    /// Satu grup bernama `AmbisRouter` di larik JSON.
    Group(Value),
}

struct Target {
    path: PathBuf,
    edits: Edits,
    /// Hanya disentuh kalau filenya sudah ada.
    only_existing: bool,
}

impl Target {
    fn new(path: PathBuf, kind: Kind, changes: Vec<Change>) -> Self {
        Self { path, edits: Edits::Fields(kind, changes), only_existing: false }
    }

    fn backup(&self) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(".ambis-backup");
        name.into()
    }

    fn apply(&self, text: &str) -> Result<String, String> {
        match &self.edits {
            Edits::Fields(kind, changes) => edit::edit(*kind, text, changes),
            Edits::Group(entry) => edit::edit_group(text, NAME, Some(entry)),
        }
        .map_err(|e| self.explain(e))
    }

    /// `None` berarti filenya dulu tidak ada dan sekarang kosong lagi.
    fn undo(&self, text: &str, original: Option<&str>) -> Result<Option<String>, String> {
        let text = match &self.edits {
            Edits::Fields(kind, changes) => edit::undo(*kind, text, original, changes),
            Edits::Group(_) => edit::edit_group(text, NAME, None),
        }
        .map_err(|e| self.explain(e))?;
        let bare: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        Ok((original.is_some() || !matches!(bare.as_str(), "" | "{}" | "[]")).then_some(text))
    }

    fn explain(&self, problem: String) -> String {
        format!("{} tidak diubah: {problem}", self.path.display())
    }
}

fn targets(tool: Tool, machine: &Machine, choice: &Choice) -> Vec<Target> {
    let Choice { key, model, .. } = choice;
    let v1 = format!("{}/v1", machine.base);
    match tool {
        Tool::Claude => {
            let tier = |own: &Option<String>| own.clone().unwrap_or_else(|| model.clone());
            // Claude Code mengira semua model memuat 200 ribu token.
            let small = choice.context > 0 && choice.context < 200_000;
            let window = small.then(|| Value::from(choice.context.to_string()));
            let mut changes = vec![
                set(&["env", "ANTHROPIC_BASE_URL"], machine.base.as_str()),
                set(&["env", "ANTHROPIC_AUTH_TOKEN"], key.as_str()),
                set(&["env", "ANTHROPIC_DEFAULT_OPUS_MODEL"], tier(&choice.opus)),
                set(&["env", "ANTHROPIC_DEFAULT_SONNET_MODEL"], tier(&choice.sonnet)),
                set(&["env", "ANTHROPIC_DEFAULT_HAIKU_MODEL"], tier(&choice.haiku)),
                set(&["env", "ANTHROPIC_DEFAULT_FABLE_MODEL"], tier(&choice.opus)),
                Change { path: &["env", "CLAUDE_CODE_AUTO_COMPACT_WINDOW"], value: window },
            ];
            // Isian lama yang mengalahkan router atau menunjuk model yang tidak dikenalnya.
            changes.extend([
                drop(&["model"]),
                drop(&["env", "ANTHROPIC_MODEL"]),
                drop(&["env", "ANTHROPIC_SMALL_FAST_MODEL"]),
                drop(&["env", "ANTHROPIC_API_KEY"]),
                drop(&["env", "CLAUDE_CODE_USE_BEDROCK"]),
                drop(&["env", "CLAUDE_CODE_USE_VERTEX"]),
                drop(&["env", "CLAUDE_CODE_USE_FOUNDRY"]),
            ]);
            vec![Target::new(machine.claude.join("settings.json"), Kind::Json, changes)]
        }
        Tool::Codex => {
            let provider = json!({
                "name": NAME,
                "base_url": v1,
                "wire_api": "responses",
                "http_headers": { "Authorization": format!("Bearer {key}") },
            });
            let changes = vec![
                set(&["model"], model.as_str()),
                set(&["model_provider"], ID),
                // Profil bawaan mengalahkan `model` dan `model_provider`.
                drop(&["profile"]),
                set(&["model_providers", ID], provider),
            ];
            vec![Target::new(machine.codex.join("config.toml"), Kind::Toml, changes)]
        }
        Tool::OpenCode => {
            let full = format!("{ID}/{model}");
            let input = if choice.vision { json!(["text", "image"]) } else { json!(["text"]) };
            let provider = json!({
                "npm": "@ai-sdk/openai-compatible",
                "name": NAME,
                "options": { "baseURL": v1, "apiKey": key },
                "models": { model: {
                    "name": model,
                    "tool_call": true,
                    "modalities": { "input": input, "output": ["text"] },
                    "limit": { "context": choice.context, "output": choice.output },
                } },
            });
            let changes = vec![
                set(&["provider", ID], provider),
                set(&["model"], full.as_str()),
                set(&["small_model"], full.as_str()),
            ];
            vec![Target::new(machine.opencode_file(), Kind::Json, changes)]
        }
        Tool::Cline => {
            let data = machine.cline.join("data");
            let state = vec![
                set(&["actModeApiProvider"], "openai"),
                set(&["planModeApiProvider"], "openai"),
                set(&["actModeOpenAiModelId"], model.as_str()),
                set(&["planModeOpenAiModelId"], model.as_str()),
                set(&["openAiBaseUrl"], v1.as_str()),
                set(&["welcomeViewCompleted"], true),
            ];
            let secrets = vec![set(&["openAiApiKey"], key.as_str())];
            // Cline baru memindahkan dua file di atas ke sini sekali saja, lalu hanya membaca ini.
            let settings = json!({ "provider": "openai-compatible", "apiKey": key, "model": model, "baseUrl": v1 });
            let entry = json!({ "settings": settings, "updatedAt": crate::oauth::common::now_iso(), "tokenSource": "manual" });
            let providers = vec![
                set(&["providers", "openai-compatible"], entry),
                set(&["lastUsedProvider"], "openai-compatible"),
            ];
            vec![
                Target::new(data.join("globalState.json"), Kind::Json, state),
                Target::new(data.join("secrets.json"), Kind::Json, secrets),
                Target {
                    only_existing: true,
                    ..Target::new(data.join("settings/providers.json"), Kind::Json, providers)
                },
            ]
        }
        Tool::Copilot => {
            // `apiKey` di file ini hanya boleh menunjuk penyimpanan rahasia VS Code, yang tidak bisa
            // diisi dari luar. Header `Authorization` milik model menggantikannya.
            let entry = json!({
                "name": NAME,
                "vendor": "customendpoint",
                "apiType": "chat-completions",
                "models": [{
                    "id": model,
                    "name": model,
                    "url": format!("{v1}/chat/completions"),
                    "toolCalling": true,
                    "vision": choice.vision,
                    "maxInputTokens": (choice.context - choice.output).max(choice.context / 2),
                    "maxOutputTokens": choice.output,
                    "requestHeaders": { "Authorization": format!("Bearer {key}") },
                }],
            });
            let path = machine.vscode.join("chatLanguageModels.json");
            vec![Target { path, edits: Edits::Group(entry), only_existing: false }]
        }
    }
}

fn load(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} tidak bisa dibaca: {e}", path.display())),
    }
}

/// Tulis lewat file sementara, supaya alat tidak pernah membaca config yang baru separuh jadi.
fn store(path: &Path, text: &str) -> Result<(), String> {
    // Config yang berupa tautan (misalnya dotfiles) tetap tautan.
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut temp = real.clone().into_os_string();
    temp.push(".ambis-tmp");
    let temp = PathBuf::from(temp);
    let done = write_private(&temp, text.as_bytes()).and_then(|()| {
        if let Ok(old) = fs::metadata(&real) {
            fs::set_permissions(&temp, old.permissions())?;
        }
        fs::rename(&temp, &real)
    });
    done.map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("{} tidak bisa ditulis: {e}", path.display())
    })
}

fn remove(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(format!("{} tidak bisa dihapus: {e}", path.display())),
        _ => Ok(()),
    }
}

/// Isian milik router yang sekarang ada di config alat.
#[derive(Default)]
struct Link {
    base: String,
    model: String,
    /// Model tugas kecil Claude Code, kalau berbeda dari `model`.
    quick: String,
    /// Ditulis oleh router ini (atau setara dengannya), jadi bukan isi asli milik pengguna.
    ours: bool,
}

fn link(tool: Tool, machine: &Machine, keys: &[&str]) -> Result<Link, String> {
    let read = |path: PathBuf, kind: Kind| -> Result<Value, String> {
        let text = load(&path)?.unwrap_or_default();
        edit::read(kind, &text).map_err(|e| format!("{}: {e}", path.display()))
    };
    let text = |value: &Value, path: &[&str]| at(value, path).and_then(Value::as_str).unwrap_or("").to_owned();
    let known = |key: &str| keys.contains(&key);
    Ok(match tool {
        Tool::Claude => {
            let config = read(machine.claude.join("settings.json"), Kind::Json)?;
            let base = text(&config, &["env", "ANTHROPIC_BASE_URL"]);
            let ours = base == machine.base || known(&text(&config, &["env", "ANTHROPIC_AUTH_TOKEN"]));
            let model = text(&config, &["env", "ANTHROPIC_DEFAULT_OPUS_MODEL"]);
            let mut quick = text(&config, &["env", "ANTHROPIC_DEFAULT_HAIKU_MODEL"]);
            if quick == model {
                quick.clear();
            }
            Link { base, model, quick, ours }
        }
        Tool::Codex => {
            let config = read(machine.codex.join("config.toml"), Kind::Toml)?;
            let ours = at(&config, &["model_providers", ID]).is_some();
            let active = text(&config, &["model_provider"]) == ID;
            let base = text(&config, &["model_providers", ID, "base_url"]);
            Link { base: if active { base } else { String::new() }, model: text(&config, &["model"]), ours, ..Link::default() }
        }
        Tool::OpenCode => {
            let config = read(machine.opencode_file(), Kind::Json)?;
            let model = text(&config, &["model"]);
            let model = model.strip_prefix(ID).and_then(|m| m.strip_prefix('/'));
            let base = text(&config, &["provider", ID, "options", "baseURL"]);
            Link {
                base: if model.is_some() { base } else { String::new() },
                model: model.unwrap_or("").to_owned(),
                ours: at(&config, &["provider", ID]).is_some(),
                ..Link::default()
            }
        }
        Tool::Cline => {
            let state = read(machine.cline.join("data/globalState.json"), Kind::Json)?;
            let secrets = read(machine.cline.join("data/secrets.json"), Kind::Json)?;
            let base = text(&state, &["openAiBaseUrl"]);
            let ours = base == format!("{}/v1", machine.base) || known(&text(&secrets, &["openAiApiKey"]));
            let active = text(&state, &["actModeApiProvider"]) == "openai";
            Link {
                base: if active { base } else { String::new() },
                model: text(&state, &["actModeOpenAiModelId"]),
                ours,
                ..Link::default()
            }
        }
        Tool::Copilot => {
            let config = read(machine.vscode.join("chatLanguageModels.json"), Kind::Json)?;
            let group = config.as_array().into_iter().flatten().find(|group| group["name"] == NAME);
            let model = group.map_or(&Value::Null, |group| &group["models"][0]);
            let url = text(model, &["url"]);
            Link {
                base: url.strip_suffix("/chat/completions").unwrap_or("").to_owned(),
                model: text(model, &["id"]),
                ours: group.is_some(),
                ..Link::default()
            }
        }
    })
}

/// Keadaan satu alat untuk dashboard. `keys` = API key router ini, untuk mengenali config sendiri.
pub fn status(tool: Tool, machine: &Machine, keys: &[&str]) -> Value {
    let files: Vec<PathBuf> = targets(tool, machine, &Choice::default())
        .into_iter()
        .filter(|target| !target.only_existing || target.path.exists())
        .map(|target| target.path)
        .collect();
    let (link, error) = match link(tool, machine, keys) {
        Ok(link) => (link, None),
        Err(error) => (Link::default(), Some(error)),
    };
    let current = link.base.trim_end_matches('/').trim_end_matches("/v1") == machine.base;
    let state = match (&error, link.ours, current) {
        (Some(_), ..) => "error",
        (None, true, true) => "connected",
        // Alamat router berubah, atau pengguna memilih provider lain di alatnya.
        (None, true, false) => "stale",
        (None, false, _) => "off",
    };
    json!({
        "id": tool.id(),
        "name": tool.name(),
        "installed": machine.installed(tool),
        "state": state,
        "model": if link.ours { link.model } else { String::new() },
        "quick": if link.ours { link.quick } else { String::new() },
        "files": files,
        "error": error,
    })
}

/// Sambungkan alat ke router. Semua file dihitung dulu; kalau satu tidak terbaca, tidak ada yang
/// ditulis. Mengembalikan file yang diubah.
pub fn apply(tool: Tool, machine: &Machine, choice: &Choice, keys: &[&str]) -> Result<Vec<PathBuf>, String> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let ours = link(tool, machine, keys)?.ours;
    let mut work = Vec::new();
    for target in targets(tool, machine, choice) {
        let old = load(&target.path)?;
        if old.is_none() && target.only_existing {
            continue;
        }
        let new = target.apply(old.as_deref().unwrap_or(""))?;
        work.push((target, old, new));
    }
    // Config yang sudah kita ubah bukan aslinya; cadangan yang pertama yang dipertahankan.
    if !ours {
        for (target, old, _) in &work {
            match old {
                Some(old) => store(&target.backup(), old)?,
                None => remove(&target.backup())?,
            }
        }
    }
    for (i, (target, _, new)) in work.iter().enumerate() {
        if let Err(error) = store(&target.path, new) {
            for (target, old, _) in &work[..i] {
                let _ = match old {
                    Some(old) => store(&target.path, old),
                    None => remove(&target.path),
                };
            }
            return Err(error);
        }
    }
    if tool == Tool::Claude {
        skip_onboarding(&machine.claude_state);
    }
    Ok(work.into_iter().map(|(target, ..)| target.path).collect())
}

/// Kembalikan isian yang diubah `apply` ke nilai lamanya. Perubahan lain sesudahnya tetap.
pub fn restore(tool: Tool, machine: &Machine, keys: &[&str]) -> Result<Vec<PathBuf>, String> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    if !link(tool, machine, keys)?.ours {
        return Err(format!("{} tidak sedang memakai AmbisRouter.", tool.name()));
    }
    // Isi pilihannya tidak penting, tetapi jendela konteks harus ikut supaya isiannya dikenali.
    let any = Choice { context: 1, ..Choice::default() };
    let mut work = Vec::new();
    for target in targets(tool, machine, &any) {
        let Some(text) = load(&target.path)? else { continue };
        let new = target.undo(&text, load(&target.backup())?.as_deref())?;
        work.push((target, new));
    }
    for (target, new) in &work {
        match new {
            Some(new) => store(&target.path, new)?,
            None => remove(&target.path)?,
        }
    }
    for (target, _) in &work {
        remove(&target.backup())?;
    }
    Ok(work.into_iter().map(|(target, _)| target.path).collect())
}

/// Pada pemakaian pertama Claude Code meminta login Anthropic, padahal router tidak membutuhkannya.
/// File ini juga ditulis Claude Code sendiri, jadi hanya disentuh kalau tandanya memang belum ada.
fn skip_onboarding(path: &Path) {
    let result = load(path).and_then(|text| {
        let text = text.unwrap_or_default();
        if edit::read(Kind::Json, &text)?["hasCompletedOnboarding"] == true {
            return Ok(());
        }
        store(path, &edit::edit(Kind::Json, &text, &[set(&["hasCompletedOnboarding"], true)])?)
    });
    if let Err(error) = result {
        tracing::warn!("tanda selesai pengenalan Claude Code tidak tertulis: {error}");
    }
}

#[cfg(test)]
mod tests;
