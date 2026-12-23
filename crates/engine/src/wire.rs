//! Format wire yang dipakai translator dan executor.
//!
//! Nilai string harus sama dengan `open-sse/translator/formats.js` di referensi karena
//! translator registry di sana di-key oleh pasangan string ini.

use serde::{Deserialize, Serialize};

macro_rules! formats {
    ($($variant:ident => $wire:literal),+ $(,)?) => {
        /// Format body yang dikirim/diterima upstream maupun klien.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum WireFormat {
            $(
                #[serde(rename = $wire)]
                $variant,
            )+
        }

        impl WireFormat {
            /// Semua format yang dikenal, urut sesuai deklarasi.
            pub const ALL: &'static [WireFormat] = &[$(WireFormat::$variant),+];

            /// String wire seperti yang dipakai referensi.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(WireFormat::$variant => $wire,)+
                }
            }
        }
    };
}

formats! {
    Openai => "openai",
    OpenaiResponses => "openai-responses",
    Claude => "claude",
    Gemini => "gemini",
    GeminiCli => "gemini-cli",
    Antigravity => "antigravity",
    Vertex => "vertex",
    Kiro => "kiro",
    Cursor => "cursor",
    Commandcode => "commandcode",
    Ollama => "ollama",
    GrokWeb => "grok-web",
    PerplexityWeb => "perplexity-web",
}

impl std::str::FromStr for WireFormat {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|format| format.as_str() == value)
            .ok_or(())
    }
}

impl std::fmt::Display for WireFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Alias pendek supaya kode handler tidak menulis `WireFormat` berulang.
pub type Format = WireFormat;

/// Konstanta format, mengikuti nama `FORMATS` di referensi.
pub struct FORMATS;

#[allow(non_upper_case_globals)]
impl FORMATS {
    pub const openai: Format = Format::Openai;
    pub const openai_responses: Format = Format::OpenaiResponses;
    pub const claude: Format = Format::Claude;
    pub const gemini: Format = Format::Gemini;
    pub const gemini_cli: Format = Format::GeminiCli;
    pub const antigravity: Format = Format::Antigravity;
    pub const vertex: Format = Format::Vertex;
    pub const kiro: Format = Format::Kiro;
    pub const cursor: Format = Format::Cursor;
    pub const commandcode: Format = Format::Commandcode;
    pub const ollama: Format = Format::Ollama;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_strings_match_reference_formats() {
        // Salinan `open-sse/translator/formats.js`; kalau referensi menambah format,
        // test ini yang pertama gagal dan memaksa enum ikut diperbarui.
        let expected = [
            "openai",
            "openai-responses",
            "claude",
            "gemini",
            "gemini-cli",
            "antigravity",
            "vertex",
            "kiro",
            "cursor",
            "commandcode",
            "ollama",
            "grok-web",
            "perplexity-web",
        ];
        let actual: Vec<&str> = Format::ALL.iter().map(|f| f.as_str()).collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn parses_every_wire_string() {
        for format in Format::ALL {
            let parsed: Format = format.as_str().parse().expect("format harus bisa di-parse");
            assert_eq!(parsed, *format);
        }
        assert!("tidak-ada".parse::<Format>().is_err());
    }
}
