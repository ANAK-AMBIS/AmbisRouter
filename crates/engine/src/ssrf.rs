//! Perlindungan SSRF untuk semua request upstream ke provider AI.
//!
//! Mencegah koneksi mengarahkan gateway ke layanan internal (`http://web:3000`, `metrics:9090`,
//! Postgres, cloud metadata `169.254.169.254`, IP privat RFC1918/CGNAT/loopback/IPv6 ULA,
//! maupun DNS rebinding ke IP internal).
//!
//! AmbisRouter dipasang di komputer sendiri, jadi upstream lokal (Ollama, LM Studio, vLLM di LAN)
//! diizinkan secara default. Set `AMBIS_ALLOW_PRIVATE_UPSTREAMS=0` untuk menutupnya, misalnya
//! saat router dipasang di server yang dipakai bersama.

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::{Attempt, Policy};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// TTL cache hasil DNS upstream. Setiap hit tetap diverifikasi terhadap IP terlarang.
const DNS_CACHE_TTL: Duration = Duration::from_secs(60);
const DNS_CACHE_MAX: usize = 4096;

type DnsCache = Mutex<HashMap<String, (Instant, Vec<SocketAddr>)>>;

fn dns_cache() -> &'static DnsCache {
    static CACHE: OnceLock<DnsCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn dns_cache_get(host: &str) -> Option<Vec<SocketAddr>> {
    let map = dns_cache().lock().unwrap_or_else(|e| e.into_inner());
    map.get(host)
        .filter(|(at, _)| at.elapsed() < DNS_CACHE_TTL)
        .map(|(_, addrs)| addrs.clone())
}

fn dns_cache_put(host: &str, addrs: &[SocketAddr]) {
    let mut map = dns_cache().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= DNS_CACHE_MAX && !map.contains_key(host) {
        map.retain(|_, (at, _)| at.elapsed() < DNS_CACHE_TTL);
        if map.len() >= DNS_CACHE_MAX {
            return;
        }
    }
    map.insert(host.to_owned(), (Instant::now(), addrs.to_vec()));
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("upstream URL ditolak (SSRF guard): {0}")]
pub struct SsrfError(pub String);

/// `false` hanya bila `AMBIS_ALLOW_PRIVATE_UPSTREAMS` bernilai `0` atau `false`.
pub fn allow_private_upstreams_from_env() -> bool {
    std::env::var("AMBIS_ALLOW_PRIVATE_UPSTREAMS")
        .map(|v| !(v == "0" || v.eq_ignore_ascii_case("false")))
        .unwrap_or(true)
}

/// Cek apakah alamat IP termasuk jaringan internal/khusus yang tidak boleh diakses upstream publik.
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6),
    }
}

pub fn is_forbidden_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_unspecified() // 0.0.0.0/8 (lihat bawah)
        || octets[0] == 0 // 0.0.0.0/8 "this network"
        || ip.is_loopback() // 127.0.0.0/8
        || ip.is_private() // 10/8, 172.16/12, 192.168/16
        || ip.is_link_local() // 169.254.0.0/16 (AWS/GCP/Azure metadata 169.254.169.254)
        || ip.is_broadcast() // 255.255.255.255
        || ip.is_documentation() // 192.0.2/24, 198.51.100/24, 203.0.113/24
        || ip.is_multicast() // 224.0.0.0/4
        || (octets[0] == 100 && (octets[1] & 0b1100_0000) == 64) // 100.64.0.0/10 CGNAT / Tailscale
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0) // 192.0.0.0/24 IETF protocol
        || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)) // 198.18.0.0/15 benchmark
        || octets[0] >= 240 // 240.0.0.0/4 reserved Class E
}

pub fn is_forbidden_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_forbidden_ipv4(mapped);
    }
    let segs = ip.segments();
    // IPv4-compatible `::ffff:0:w.x.y.z` atau `::w.x.y.z`
    if segs[0..5] == [0, 0, 0, 0, 0] && (segs[5] == 0 || segs[5] == 0xffff) {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            segs[6] as u8,
            (segs[7] >> 8) as u8,
            segs[7] as u8,
        );
        if is_forbidden_ipv4(v4) {
            return true;
        }
    }
    // NAT64 well-known prefix 64:ff9b::/96 dan 64:ff9b:1::/48
    if segs[0] == 0x0064 && segs[1] == 0xff9b {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            segs[6] as u8,
            (segs[7] >> 8) as u8,
            segs[7] as u8,
        );
        if is_forbidden_ipv4(v4) {
            return true;
        }
    }
    // 6to4 2002::/16: IPv4 tertanam di segmen 1-2.
    if segs[0] == 0x2002 {
        let v4 = Ipv4Addr::new(
            (segs[1] >> 8) as u8,
            segs[1] as u8,
            (segs[2] >> 8) as u8,
            segs[2] as u8,
        );
        if is_forbidden_ipv4(v4) {
            return true;
        }
    }
    // Teredo 2001:0::/32: tunnel ke IPv4 arbitrer (klien = segmen 6-7 di-XOR) → blok penuh.
    if segs[0] == 0x2001 && segs[1] == 0x0000 {
        return true;
    }
    ip.is_unspecified() // ::
        || ip.is_loopback() // ::1
        || ip.is_multicast() // ff00::/8
        || (segs[0] & 0xfe00) == 0xfc00 // fc00::/7 Unique Local (ULA)
        || (segs[0] & 0xffc0) == 0xfe80 // fe80::/10 Link-Local
        || (segs[0] & 0xffc0) == 0xfec0 // fec0::/10 Site-Local deprecated
        || (segs[0] == 0x2001 && segs[1] == 0x0db8) // 2001:db8::/32 documentation
        || (segs[0] == 0x0100 && segs[1..4] == [0, 0, 0]) // 100::/64 discard-only
}

/// Validasi sintaks, skema (`http`/`https`), userinfo, hostname internal, dan IP literal URL upstream.
pub fn validate_upstream_url(raw: &str, allow_private: bool) -> Result<reqwest::Url, SsrfError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SsrfError("URL kosong".into()));
    }
    let parsed =
        reqwest::Url::parse(trimmed).map_err(|e| SsrfError(format!("URL tidak valid: {e}")))?;

    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(SsrfError(format!(
                "skema '{other}' tidak diizinkan (hanya http/https)"
            )))
        }
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(SsrfError("userinfo (user:pass@) pada URL tidak diizinkan".into()));
    }

    let host_str = parsed
        .host_str()
        .ok_or_else(|| SsrfError("URL tanpa host".into()))?;

    if allow_private {
        return Ok(parsed);
    }

    // Cek IP literal lebih dulu (termasuk bracketed IPv6 `[::1]`).
    let unbracketed = host_str.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(SsrfError(format!("alamat IP internal ditolak: {ip}")));
        }
        return Ok(parsed);
    }

    check_hostname(host_str).map(|()| parsed)
}

fn check_hostname(host: &str) -> Result<(), SsrfError> {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() {
        return Err(SsrfError("hostname kosong".into()));
    }
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
        || lower == "metadata.google.internal"
        || lower == "metadata"
    {
        return Err(SsrfError(format!("hostname internal ditolak: {lower}")));
    }
    // Nama servis Docker/Kubernetes single-label (mis. `web`, `api`, `postgres`, `metrics`).
    if !lower.contains('.') {
        return Err(SsrfError(format!(
            "hostname single-label (internal) ditolak: {lower}"
        )));
    }
    Ok(())
}

/// Custom DNS resolver untuk `reqwest::Client`: me-resolve DNS lalu membuang/menolak semua IP
/// privat/loopback/metadata pada saat koneksi dibuka — menutup celah DNS rebinding.
#[derive(Debug, Clone, Copy)]
pub struct PublicOnlyResolver {
    pub allow_private: bool,
}

impl Resolve for PublicOnlyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let allow_private = self.allow_private;
        type DynErr = Box<dyn std::error::Error + Send + Sync>;
        Box::pin(async move {
            if !allow_private {
                if let Err(e) = check_hostname(&host) {
                    let err: DynErr = Box::new(io::Error::new(io::ErrorKind::PermissionDenied, e));
                    return Err(err);
                }
            }
            let addrs: Vec<SocketAddr> = match dns_cache_get(&host) {
                Some(cached) => cached,
                None => {
                    let lookup = match tokio::net::lookup_host((host.as_str(), 0)).await {
                        Ok(it) => it,
                        Err(e) => {
                            let err: DynErr = Box::new(e);
                            return Err(err);
                        }
                    };
                    let fresh: Vec<SocketAddr> = lookup.collect();
                    if !fresh.is_empty() {
                        dns_cache_put(&host, &fresh);
                    }
                    fresh
                }
            };
            if addrs.is_empty() {
                let err: DynErr = Box::new(io::Error::new(
                    io::ErrorKind::NotFound,
                    "DNS tidak mengembalikan alamat",
                ));
                return Err(err);
            }
            if !allow_private {
                for addr in &addrs {
                    if is_forbidden_ip(addr.ip()) {
                        let err: DynErr = Box::new(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!(
                                "DNS host '{host}' mengarah ke IP internal terlarang ({})",
                                addr.ip()
                            ),
                        ));
                        return Err(err);
                    }
                }
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Kebijakan redirect aman: maksimal 3 hop, dan setiap hop diverifikasi terhadap SSRF guard.
pub fn safe_redirect_policy(allow_private: bool) -> Policy {
    Policy::custom(move |attempt: Attempt| {
        if attempt.previous().len() >= 3 {
            return attempt.error("terlalu banyak redirect dari upstream");
        }
        if let Err(e) = validate_upstream_url(attempt.url().as_str(), allow_private) {
            return attempt.error(e);
        }
        attempt.follow()
    })
}

/// Bangun `reqwest::Client` upstream dengan DNS resolver anti-rebinding dan redirect guard.
pub fn build_safe_client_builder(
    allow_private: bool,
    connect_timeout: Duration,
) -> reqwest::ClientBuilder {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(connect_timeout)
        .redirect(safe_redirect_policy(allow_private));
    if !allow_private {
        builder = builder.dns_resolver(std::sync::Arc::new(PublicOnlyResolver {
            allow_private: false,
        }));
    }
    builder
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_private_loopback_metadata_cgnat_and_ipv6_ranges() {
        for bad in [
            "http://127.0.0.1:8080/v1",
            "http://127.99.1.2/v1",
            "http://0.0.0.0/v1",
            "http://10.0.0.5/v1",
            "http://172.16.0.1/v1",
            "http://172.31.255.254/v1",
            "http://192.168.1.1/v1",
            "http://169.254.169.254/latest/meta-data/",
            "http://100.64.0.1/v1",
            "http://100.127.255.1/v1",
            "http://[::1]:3000/v1",
            "http://[::ffff:127.0.0.1]/v1",
            "http://[::ffff:169.254.169.254]/v1",
            "http://[fd00::1]/v1",
            "http://[2002:7f00:1::]/v1",
            "http://[2002:a9fe:a9fe::]/v1",
            "http://[2001:0:4136:e378:8000:63bf:3fff:fdd2]/v1",
            "http://[64:ff9b:1::a9fe:a9fe]/v1",
            "http://[fe80::1]/v1",
            "http://localhost:3000/v1",
            "http://sub.localhost/v1",
            "http://web:3000/api/control/keys",
            "http://metrics:9090/metrics",
            "http://metadata.google.internal/computeMetadata/v1/",
            "file:///etc/passwd",
            "gopher://127.0.0.1:6379/_INFO",
            "https://user:pass@api.openai.com/v1",
        ] {
            assert!(
                validate_upstream_url(bad, false).is_err(),
                "seharusnya diblokir: {bad}"
            );
        }
    }

    #[test]
    fn allows_public_https_and_escape_hatch_for_dev() {
        for good in [
            "https://api.openai.com/v1/chat/completions",
            "https://openrouter.ai/api/v1",
            "https://api.anthropic.com/v1/messages",
            "https://8.8.8.8/v1",
            "http://1.1.1.1:8080/v1",
        ] {
            assert!(
                validate_upstream_url(good, false).is_ok(),
                "seharusnya diizinkan: {good}"
            );
        }
        assert!(validate_upstream_url("http://127.0.0.1:11434/v1", true).is_ok());
        assert!(validate_upstream_url("http://localhost:11434/v1", true).is_ok());
    }
}

#[cfg(test)]
mod dns_cache_tests {
    use super::*;

    #[test]
    fn dns_cache_roundtrip_returns_stored_addrs() {
        let host = "dns-cache-roundtrip.test.invalid";
        let addr: SocketAddr = "203.0.113.7:0".parse().unwrap();
        assert!(dns_cache_get(host).is_none());
        dns_cache_put(host, &[addr]);
        assert_eq!(dns_cache_get(host).unwrap(), vec![addr]);
    }
}
