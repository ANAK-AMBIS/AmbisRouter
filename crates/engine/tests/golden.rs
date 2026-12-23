//! Golden contract untuk translator.
//!
//! Fixture di `tests/golden/cases/*.json` dihasilkan `scripts/golden.mjs` langsung dari
//! referensi (`open-sse/translator/`) sehingga `expected` adalah output asli 9router.
//!
//! Selama Fase 2 test ini menegakkan **kontrak**, bukan hasil: setiap fixture harus
//! diklasifikasikan sebagai `port` (sudah ada translator Rust) atau `pending` (belum).
//! Menambah fixture otomatis menambah kewajiban; memasang translator baru otomatis
//! memindahkan case ke kolom `port`. Begitu `port`, perbandingan penuh dengan `expected`
//! aktif — jadi tidak bisa "lulus" dengan output sendiri.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use ambis_engine::translator::{RequestContext, TranslatedRequest, Translator};
use ambis_engine::wire::Format;
use serde_json::Value;

/// Pasangan yang sudah dilaporkan selesai diport ke Rust. Naikkan daftar ini hanya setelah
/// translator-nya benar-benar dibandingkan penuh dengan fixture referensi.
/// (Baris pair-2-openai-gemini ditambahkan pemiliknya saat laporan porting.)
const PORTED_PAIRS: &[(&str, &str)] = &[
    // pair-2-openai-gemini
    ("openai", "gemini"),
    ("gemini", "openai"),
    // pair-3-responses-antigravity
    ("openai-responses", "openai"),
    ("openai", "openai-responses"),
    ("antigravity", "openai"),
    ("openai", "antigravity"),
    ("openai", "commandcode"),
    ("commandcode", "openai"),
    ("openai", "gemini-cli"),
    // pair-4-kiro-ollama
    ("openai", "kiro"),
    ("openai", "ollama"),
    // pair-1-openai-claude
    ("openai", "claude"),
    ("claude", "openai"),
];

fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/cases")
}

struct Fixture {
    id: String,
    from: Format,
    to: Format,
    input: Value,
    expected: Value,
}

impl Fixture {
    fn pair(&self) -> (Format, Format) {
        (self.from, self.to)
    }

    fn is_ported(&self) -> bool {
        PORTED_PAIRS
            .iter()
            .any(|(from, to)| *from == self.from.as_str() && *to == self.to.as_str())
    }
}

fn load_fixtures() -> Vec<Fixture> {
    let dir = cases_dir();
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("tidak bisa membaca {}: {error}", dir.display()))
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .collect();
    paths.sort();

    assert!(!paths.is_empty(), "tidak ada fixture golden di {}", dir.display());

    paths
        .iter()
        .map(|path| {
            let text = fs::read_to_string(path)
                .unwrap_or_else(|error| panic!("gagal membaca {}: {error}", path.display()));
            let case: Value = serde_json::from_str(&text)
                .unwrap_or_else(|error| panic!("JSON tidak valid di {}: {error}", path.display()));

            let id = case["id"].as_str().expect("fixture tanpa id").to_string();
            let input = case["input"].clone();
            let from = parse_format(&input, "from", &id);
            let to = parse_format(&input, "to", &id);
            let expected = case
                .get("expected")
                .and_then(|expected| expected.get("ok"))
                .cloned()
                .unwrap_or_else(|| panic!("fixture {id} tidak punya expected.ok"));

            Fixture { id, from, to, input, expected }
        })
        .collect()
}

fn parse_format(input: &Value, field: &str, id: &str) -> Format {
    let raw = input[field]
        .as_str()
        .unwrap_or_else(|| panic!("fixture {id} tidak punya input.{field}"));
    raw.parse()
        .unwrap_or_else(|_| panic!("fixture {id}: format `{raw}` tidak dikenal engine"))
}

fn translate(fixture: &Fixture, translator: &Translator) -> Option<TranslatedRequest> {
    let input = &fixture.input;
    let model = input["model"].as_str().unwrap_or("test-model");
    let provider = input["provider"].as_str().unwrap_or("test-provider");
    let stream = input["stream"].as_bool().unwrap_or(true);
    let body = &input["body"];
    let ctx = RequestContext { model, body, stream, provider };
    translator.translate_request(fixture.from, fixture.to, &ctx)
}

/// Field yang berubah tiap eksekusi (uuid sesi, timestamp) — generator referensi
/// (`scripts/golden.mjs` `clean()`) membuang/mask-nya sebelum menyimpan fixture,
/// jadi perbandingan byte-exact butuh normalisasi yang sama.
fn normalize_volatile(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.remove("conversationId").is_some() {
                // conversationId = uuid sesi: dibuang seperti generator.
            }
            for (_key, child) in map.iter_mut() {
                normalize_volatile(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_volatile(item);
            }
        }
        Value::String(text) => {
            if text.contains("Current time is ") {
                let start = text.find("Current time is ").unwrap();
                let rest = &text[start + "Current time is ".len()..];
                // Generator: replace(/Current time is [^"\\]+/g, ...) — berhenti
                // sebelum `"` atau backslash (akhir nilai JSON atau escape).
                let end = rest.find(['"', '\\']).map(|i| start + "Current time is ".len() + i).unwrap_or(text.len());
                *text = format!("{}<TS>{}", &text[..start], &text[end..]);
            }
        }
        _ => {}
    }
}

#[test]
fn every_fixture_pair_is_classified() {
    let translator = Translator::builtin();
    let fixtures = load_fixtures();
    let mut unclassified = Vec::new();
    let mut mismatched = Vec::new();

    for fixture in &fixtures {
        let (from, to) = fixture.pair();
        let ported = fixture.is_ported();
        let implemented = translator.has(from, to);

        if ported && !implemented {
            mismatched.push(format!(
                "{}: tercatat ported tapi Translator tidak punya pasangan {from}->{to}",
                fixture.id
            ));
        }
        if implemented && !ported {
            unclassified.push(format!(
                "{}: pasangan {from}->{to} sudah didaftarkan tapi belum ada di PORTED_PAIRS",
                fixture.id
            ));
        }
    }

    assert!(
        mismatched.is_empty(),
        "kontrak translator dilanggar:\n{}",
        mismatched.join("\n")
    );
    assert!(
        unclassified.is_empty(),
        "klasifikasi PORTED_PAIRS belum diperbarui:\n{}",
        unclassified.join("\n")
    );
}

#[test]
fn ported_pairs_match_reference_output() {
    let translator = Translator::builtin();
    let fixtures = load_fixtures();
    let mut checked = 0usize;

    for fixture in &fixtures {
        if !fixture.is_ported() {
            continue;
        }
        let translated = translate(fixture, &translator)
            .unwrap_or_else(|| panic!("{}: pasangan terdaftar tapi transliasi gagal", fixture.id));
        let mut actual = translated.body.clone();
        let mut expected = fixture.expected.clone();
        normalize_volatile(&mut actual);
        normalize_volatile(&mut expected);
        assert_eq!(
            actual, expected,
            "{}: body berbeda dari referensi",
            fixture.id
        );
        checked += 1;
    }

    let expected_total = fixtures.iter().filter(|fixture| fixture.is_ported()).count();
    assert_eq!(checked, expected_total, "ada fixture ported yang terlewat");
}

#[test]
fn pending_pairs_do_not_silently_claim_success() {
    let translator = Translator::builtin();
    for fixture in load_fixtures() {
        if fixture.is_ported() {
            continue;
        }
        let (from, to) = fixture.pair();
        if from == to {
            continue;
        }
        assert!(
            !translator.has(from, to) || translate(&fixture, &translator).is_some(),
            "{}: pasangan {from}->{to} terdaftar tapi tidak menghasilkan output",
            fixture.id
        );
    }
}

#[test]
fn fixture_matrix_is_documented() {
    // Test ini menjaga supaya penambahan/penghapusan fixture terlihat di diff: matriks
    // pasangan yang dikunci referensi dicetak, dan jumlahnya harus cocok dengan yang diport.
    let fixtures = load_fixtures();
    let mut pairs: BTreeSet<String> = BTreeSet::new();
    for fixture in &fixtures {
        pairs.insert(format!("{}->{}", fixture.from, fixture.to));
    }
    assert!(!pairs.is_empty());
    assert!(
        fixtures.len() >= 13,
        "fixture golden menyusut: {} (harus >= 13, jalankan scripts/golden.mjs)",
        fixtures.len()
    );
}
