//! Konstanta kontrak runtime yang harus sama dengan referensi.
//!
//! Nilai di sini menentukan perilaku yang terlihat klien (nilai `max_tokens` default,
//! header yang membedakan traffic, kapan koneksi dianggap macet), jadi semuanya disalin
//! dengan rujukan baris supaya mudah dicek ulang saat referensi naik versi.

/// Versi referensi yang diport.
pub const REFERENCE_VERSION: &str = "0.5.112";

/// `open-sse/config/runtimeConfig.js` — batas token ketika klien tidak mengirim `max_tokens`.
pub const DEFAULT_MAX_TOKENS: u32 = 64_000;
/// `DEFAULT_MIN_TOKENS` dari `open-sse/config/runtimeConfig.js`.
pub const DEFAULT_MIN_TOKENS: u32 = 32_000;

/// `open-sse/config/runtimeConfig.js` — system prompt yang dipakai jalur OAuth Claude.
pub const CLAUDE_SYSTEM_PROMPT: &str = "You are Claude Code, Anthropic's official CLI for Claude.";

/// Nilai `cache_control` yang disisipkan ke blok cacheable.
pub const CACHE_CONTROL_EPHEMERAL: &str = "ephemeral";

/// TTL cache 1 jam untuk prompt besar yang dipakai ulang.
pub const CACHE_CONTROL_LONG_TTL: &str = "1h";

/// `open-sse/config/runtimeConfig.js` — backoff exponential untuk retry per akun.
pub struct Backoff {
    pub base_ms: u64,
    pub max_ms: u64,
    pub max_level: u32,
}

pub const BACKOFF: Backoff = Backoff {
    base_ms: 2_000,
    max_ms: 300_000,
    max_level: 15,
};

/// `open-sse/services/accountFallback.js` — masa cooldown akun setelah gagal.
pub struct Cooldown {
    pub long_ms: u64,
    pub short_ms: u64,
    pub transient_ms: u64,
    pub max_rate_limit_ms: u64,
    pub account_restricted_ms: u64,
}

pub const COOLDOWN: Cooldown = Cooldown {
    long_ms: 120_000,
    short_ms: 5_000,
    transient_ms: 30_000,
    max_rate_limit_ms: 1_800_000,
    account_restricted_ms: 7_200_000,
};

/// Timeout transport upstream.
pub struct Timeouts {
    pub connect_ms: u64,
    pub stream_first_chunk_ms: u64,
    pub stream_stall_ms: u64,
}

pub const TIMEOUTS: Timeouts = Timeouts {
    connect_ms: 60_000,
    stream_first_chunk_ms: 200_000,
    stream_stall_ms: 360_000,
};

/// Port default gateway.
pub const DEFAULT_PORT: u16 = 20_128;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_values_match_reference() {
        assert_eq!(DEFAULT_MAX_TOKENS, 64000);
        assert_eq!(CLAUDE_SYSTEM_PROMPT, "You are Claude Code, Anthropic's official CLI for Claude.");
        assert_eq!((BACKOFF.base_ms, BACKOFF.max_ms, BACKOFF.max_level), (2000, 300000, 15));
        assert_eq!(
            (COOLDOWN.long_ms, COOLDOWN.short_ms, COOLDOWN.transient_ms),
            (120_000, 5_000, 30_000)
        );
        assert_eq!(COOLDOWN.max_rate_limit_ms, 1_800_000);
        assert_eq!(COOLDOWN.account_restricted_ms, 7_200_000);
        assert_eq!(
            (TIMEOUTS.connect_ms, TIMEOUTS.stream_first_chunk_ms, TIMEOUTS.stream_stall_ms),
            (60_000, 200_000, 360_000)
        );
        assert_eq!(DEFAULT_PORT, 20128);
    }

    #[test]
    fn backoff_grows_and_saturates() {
        let delay = |level: u32| (BACKOFF.base_ms << level.min(BACKOFF.max_level)).min(BACKOFF.max_ms);
        assert_eq!(delay(0), 2_000);
        assert_eq!(delay(1), 4_000);
        assert_eq!(delay(8), BACKOFF.max_ms);
        assert_eq!(delay(99), BACKOFF.max_ms);
    }
}
