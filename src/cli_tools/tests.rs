use super::*;

const BASE: &str = "http://127.0.0.1:20128";
const KEY: &str = "sk-router-uji";

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ambis-cli-{name}-{}", crate::secrets::random_text(8)));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn machine(&self) -> Machine {
        Machine::at(&self.0, BASE)
    }

    fn write(&self, path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Semua file di folder ini beserta isinya.
    fn files(&self) -> Vec<(PathBuf, String)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
            for entry in fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                match entry.is_dir() {
                    true => walk(&entry, out),
                    false => out.push((entry.clone(), fs::read_to_string(&entry).unwrap())),
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.0, &mut out);
        out.sort();
        out
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn choice(model: &str) -> Choice {
    Choice { key: KEY.into(), model: model.into(), context: 128_000, output: 16_000, ..Default::default() }
}

/// Config yang sudah dipakai sehari-hari, untuk semua alat.
fn seed(home: &Home, machine: &Machine) {
    home.write(&machine.claude_state, r#"{"hasCompletedOnboarding":true}"#);
    home.write(
        &machine.claude.join("settings.json"),
        "{\n  \"model\": \"claude-opus-5\",\n  \"env\": { \"ANTHROPIC_API_KEY\": \"sk-ant-asli\", \"LAIN\": \"1\" },\n  \"hooks\": {}\n}\n",
    );
    home.write(
        &machine.codex.join("config.toml"),
        "# milikku\nmodel = \"gpt-5\"\nprofile = \"kerja\"\n\n[profiles.kerja]\nmodel = \"o3\"\n",
    );
    home.write(
        &machine.opencode.join("opencode.jsonc"),
        "{\n  // milikku\n  \"model\": \"anthropic/claude\",\n  \"theme\": \"gelap\",\n}\n",
    );
    let data = machine.cline.join("data");
    home.write(&data.join("globalState.json"), "{\n  \"actModeApiProvider\": \"cline\",\n  \"mode\": \"act\"\n}");
    home.write(&data.join("secrets.json"), "{\n  \"openAiApiKey\": \"sk-asli\"\n}");
    home.write(
        &data.join("settings/providers.json"),
        "{\n  \"version\": 1,\n  \"lastUsedProvider\": \"cline\",\n  \"providers\": {}\n}",
    );
    home.write(&machine.vscode.join("chatLanguageModels.json"), "[\n  { \"name\": \"Lain\", \"vendor\": \"copilot\" }\n]");
}

fn values(files: Vec<(PathBuf, String)>) -> Vec<(PathBuf, Value)> {
    files
        .into_iter()
        .map(|(path, text)| {
            let kind = if path.extension().is_some_and(|e| e == "toml") { Kind::Toml } else { Kind::Json };
            let value = edit::read(kind, &text).unwrap();
            (path, value)
        })
        .collect()
}

#[test]
fn every_tool_goes_back_to_its_own_config() {
    let home = Home::new("bolak-balik");
    let machine = home.machine();
    seed(&home, &machine);
    let before = home.files();
    for tool in Tool::ALL {
        assert_eq!(status(tool, &machine, &[KEY])["state"], "off", "{tool:?}");
        apply(tool, &machine, &choice("tim"), &[KEY]).unwrap();
        // Ganti model: cadangan yang pertama tidak boleh tertimpa.
        apply(tool, &machine, &choice("openai/gpt-5"), &[KEY]).unwrap();
        let now = status(tool, &machine, &[KEY]);
        assert_eq!((&now["state"], &now["model"]), (&json!("connected"), &json!("openai/gpt-5")), "{tool:?}");
        // Port router berganti.
        let moved = Machine { base: "http://127.0.0.1:9999".into(), ..machine.clone() };
        assert_eq!(status(tool, &moved, &[KEY])["state"], "stale", "{tool:?}");
        restore(tool, &moved, &[KEY]).unwrap();
        assert_eq!(status(tool, &machine, &[KEY])["state"], "off", "{tool:?}");
        assert!(restore(tool, &machine, &[KEY]).is_err());
    }
    let after = home.files();
    assert_eq!(values(after.clone()), values(before.clone()));
    let text = |files: &[(PathBuf, String)], end: &str| {
        files.iter().find(|(path, _)| path.to_string_lossy().ends_with(end)).unwrap().1.clone()
    };
    assert_eq!(text(&after, "config.toml"), text(&before, "config.toml"));
    assert!(text(&after, "opencode.jsonc").contains("// milikku"));
}

#[test]
fn a_new_computer_ends_up_empty_again() {
    let home = Home::new("baru");
    let machine = home.machine();
    for tool in Tool::ALL {
        assert_eq!(status(tool, &machine, &[KEY])["installed"], false, "{tool:?}");
        apply(tool, &machine, &choice("tim"), &[KEY]).unwrap();
        assert_eq!(status(tool, &machine, &[KEY])["state"], "connected", "{tool:?}");
        apply(tool, &machine, &choice("lain"), &[KEY]).unwrap();
        restore(tool, &machine, &[KEY]).unwrap();
    }
    // Tanda pengenalan Claude Code tetap; sisanya bersih, termasuk cadangan.
    let left = home.files();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].0, machine.claude_state);
}

#[test]
fn claude_code_settings() {
    let home = Home::new("claude");
    let machine = home.machine();
    seed(&home, &machine);
    let picked = Choice { haiku: Some("openai/gpt-5-mini".into()), ..choice("tim") };
    apply(Tool::Claude, &machine, &picked, &[KEY]).unwrap();
    let settings = edit::read(Kind::Json, &fs::read_to_string(machine.claude.join("settings.json")).unwrap()).unwrap();
    assert_eq!(
        settings,
        json!({
            "env": {
                "LAIN": "1",
                "ANTHROPIC_BASE_URL": BASE,
                "ANTHROPIC_AUTH_TOKEN": KEY,
                "ANTHROPIC_DEFAULT_OPUS_MODEL": "tim",
                "ANTHROPIC_DEFAULT_SONNET_MODEL": "tim",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL": "openai/gpt-5-mini",
                "ANTHROPIC_DEFAULT_FABLE_MODEL": "tim",
                "CLAUDE_CODE_AUTO_COMPACT_WINDOW": "128000",
            },
            "hooks": {},
        })
    );
    assert_eq!(status(Tool::Claude, &machine, &[KEY])["quick"], "openai/gpt-5-mini");
    // Izin yang ditambahkan Claude Code sesudahnya tidak hilang.
    let path = machine.claude.join("settings.json");
    let later = edit::edit(Kind::Json, &fs::read_to_string(&path).unwrap(), &[set(&["izin"], true)]).unwrap();
    fs::write(&path, later).unwrap();
    restore(Tool::Claude, &machine, &[KEY]).unwrap();
    let settings = edit::read(Kind::Json, &fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(settings["izin"], true);
    assert_eq!(settings["env"], json!({ "ANTHROPIC_API_KEY": "sk-ant-asli", "LAIN": "1" }));
    assert_eq!(settings["model"], "claude-opus-5");
}

#[test]
fn a_broken_config_is_left_alone() {
    let home = Home::new("rusak");
    let machine = home.machine();
    seed(&home, &machine);
    home.write(&machine.codex.join("config.toml"), "model = = rusak");
    home.write(&machine.cline.join("data/secrets.json"), "{ \"openAiApiKey\": ");
    let before = home.files();
    for tool in [Tool::Codex, Tool::Cline] {
        assert_eq!(status(tool, &machine, &[KEY])["state"], "error");
        let error = apply(tool, &machine, &choice("tim"), &[KEY]).unwrap_err();
        assert!(error.contains("yang sah"), "{error}");
    }
    assert_eq!(home.files(), before);
}
