//! AWS Signature Version 4 — port `open-sse/utils/awsSigv4.js`.
//!
//! Referensi menandatangani setiap request POST JSON tanpa query string dengan
//! node:crypto; modul ini memakai `hmac` + `sha2` yang sudah ada di workspace
//! (bukan aws-sdk-rs). Tanda tangan diverifikasi golden terhadap vektor
//! `tests/unit/aws-sigv4.test.js` referensi.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

/// Konstanta protokol SigV4 (`open-sse/config/awsConstants.js#AWS_SIGV4`).
pub struct AwsSigV4;

impl AwsSigV4 {
    pub const ALGORITHM: &'static str = "AWS4-HMAC-SHA256";
    pub const TERMINATOR: &'static str = "aws4_request";
    pub const KEY_PREFIX: &'static str = "AWS4";
    pub const DATE_HEADER: &'static str = "x-amz-date";
    pub const SECURITY_TOKEN_HEADER: &'static str = "x-amz-security-token";
}

/// Percent-encode per RFC 3986: hanya `A-Z a-z 0-9 - _ . ~` yang lolos.
/// `encodeURIComponent` JS menyisakan `!'()*`, jaki AWS escape juga — padanan
/// `escapeUri()` di referensi.
pub fn escape_uri(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn sha256_hex(payload: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(payload);
    hex_lower(&hasher.finalize())
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC menerima key ukuran apa pun");
    mac.update(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hmac_chain(mut key: Vec<u8>, parts: &[&str]) -> Vec<u8> {
    for part in parts {
        key = hmac_sha256(&key, part.as_bytes()).to_vec();
    }
    key
}

/// Kredensial AWS yang dipakai menandatangani satu request.
#[derive(Clone, Debug)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
}

/// Header yang sudah ditandatangani, siap dikirim bersama request.
#[derive(Clone, Debug, PartialEq)]
pub struct SignedHeaders {
    /// Semua header yang harus dikirim (termasuk `host`, `x-amz-date`, dan
    /// sesi token bila ada), plus `Authorization`.
    pub headers: Vec<(String, String)>,
    /// Nilai header `Authorization`.
    pub authorization: String,
}

impl SignedHeaders {
    /// Cari header berdasarkan nama (case-insensitive).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Input penandatanganan, padanan `signAwsRequest({ ... })` di referensi.
pub struct SignRequest<'a> {
    pub method: &'a str,
    /// Absolute URL. Path sudah di-escape sekali oleh pemanggil (buildUrl).
    pub url: &'a str,
    /// Header tambahan yang ikut ditandatangani (mis. Content-Type, Accept).
    pub headers: &'a [(String, String)],
    /// Body yang sudah diserialisasi.
    pub body: &'a str,
    pub region: &'a str,
    pub service: &'a str,
    pub credentials: &'a AwsCredentials,
    /// Bedrock (non-S3) memakai double-encode; `false` hanya untuk gaya S3.
    pub double_encode_path: bool,
    /// Waktu signing dalam format amzDate "20150830T123600Z".
    pub amz_date: &'a str,
    /// "20150830" — 8 karakter pertama `amz_date`.
    pub date_stamp: &'a str,
}

/// Canonical URI: semua service kecuali S3 meng-escape tiap segmen path dua
/// kali, jadi model id `...v1%3A0` di kabel ditandatangani sebagai `...v1%253A0`.
fn canonical_path(path: &str, double_encode_path: bool) -> String {
    if !double_encode_path {
        return if path.is_empty() { "/".to_string() } else { path.to_string() };
    }
    let segments: Vec<String> = path
        .split('/')
        .map(|segment| escape_uri(segment))
        .collect();
    let joined = segments.join("/");
    if joined.is_empty() { "/".to_string() } else { joined }
}

/// Nama header dilowercase, nilai di-trim dengan run whitespace dipadatkan,
/// lalu diurutkan berdasarkan nama — sesuai `canonicalizeHeaders` referensi.
fn canonicalize_headers(headers: &[(String, String)]) -> (String, String) {
    let mut entries: Vec<(String, String)> = headers
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| {
            (
                name.to_ascii_lowercase(),
                value.split_whitespace().collect::<Vec<_>>().join(" "),
            )
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let canonical_headers: String = entries
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    let signed_headers = entries
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(";");
    (canonical_headers, signed_headers)
}

/// Tandatangani request dan kembalikan header yang harus dikirim.
///
/// Query string sengaja tidak didukung, sama seperti referensi: semua pemanggil
/// di sini POST tanpa query. Path harus sudah di-escape sekali oleh buildUrl.
pub fn sign_request(input: &SignRequest<'_>) -> Result<SignedHeaders, String> {
    if input.credentials.access_key_id.is_empty() || input.credentials.secret_access_key.is_empty()
    {
        return Err(
            "AWS SigV4 requires both accessKeyId and secretAccessKey".to_string(),
        );
    }

    let (scheme, rest) = input
        .url
        .split_once("://")
        .ok_or_else(|| format!("URL tanpa scheme: {}", input.url))?;
    let (authority, path_and_query) = rest
        .split_once('/')
        .map(|(host, path)| (host.to_string(), format!("/{path}")))
        .unwrap_or((rest.to_string(), "/".to_string()));
    if path_and_query.contains('?') {
        return Err(format!(
            "AWS SigV4 signing does not support query strings. Move the parameters into the request body, or add proper query canonicalisation first."
        ));
    }
    let path = path_and_query;

    let payload_hash = sha256_hex(input.body.as_bytes());

    // Set yang ditandatangani selalu memuat host + x-amz-date; token sesi juga
    // wajib ditandatangani, kalau tidak kredensial STS/SSO ditolak.
    let mut headers_to_sign: Vec<(String, String)> = input.headers.to_vec();
    headers_to_sign.push(("host".to_string(), authority.clone()));
    headers_to_sign.push((AwsSigV4::DATE_HEADER.to_string(), input.amz_date.to_string()));
    if let Some(token) = &input.credentials.session_token {
        headers_to_sign.push((
            AwsSigV4::SECURITY_TOKEN_HEADER.to_string(),
            token.clone(),
        ));
    }
    let (canonical_headers, signed_headers) = canonicalize_headers(&headers_to_sign);

    let canonical_request = [
        input.method.to_ascii_uppercase(),
        canonical_path(&path, input.double_encode_path),
        String::new(),
        canonical_headers,
        signed_headers.clone(),
        payload_hash,
    ]
    .join("\n");

    let credential_scope = format!(
        "{}/{}/{}/{}",
        input.date_stamp, input.region, input.service,
        AwsSigV4::TERMINATOR
    );
    let string_to_sign = [
        AwsSigV4::ALGORITHM,
        input.amz_date,
        &credential_scope,
        &sha256_hex(canonical_request.as_bytes()),
    ]
    .join("\n");

    let signing_key = hmac_chain(
        format!(
            "{}{}",
            AwsSigV4::KEY_PREFIX,
            input.credentials.secret_access_key
        )
        .into_bytes(),
        &[
            input.date_stamp,
            input.region,
            input.service,
            AwsSigV4::TERMINATOR,
        ],
    );
    let signature = hex_lower(&hmac_sha256(&signing_key, string_to_sign.as_bytes()));

    let authorization = format!(
        "{} Credential={}/{}, SignedHeaders={}, Signature={}",
        AwsSigV4::ALGORITHM,
        input.credentials.access_key_id,
        credential_scope,
        signed_headers,
        signature
    );

    Ok(SignedHeaders {
        headers: headers_to_sign,
        authorization,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vektor referensi `tests/unit/aws-sigv4.test.js` (diverifikasi silang
    /// dengan implementasi `aws4` di sana, bukan angka dari port ini).
    const SIGNING_DATE_AMZ: &str = "20150830T123600Z";
    const SIGNING_DATE_STAMP: &str = "20150830";
    const CREDENTIALS: AwsCredentials = AwsCredentials {
        access_key_id: String::new(),
        secret_access_key: String::new(),
        session_token: None,
    };

    fn creds() -> AwsCredentials {
        AwsCredentials {
            access_key_id: "AKIDEXAMPLE".to_string(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_string(),
            session_token: None,
        }
    }

    #[test]
    fn escape_uri_matches_reference() {
        assert_eq!(
            escape_uri("us.anthropic.claude-sonnet-4-20250514-v1:0"),
            "us.anthropic.claude-sonnet-4-20250514-v1%3A0"
        );
        assert_eq!(escape_uri("a!b'c(d)e*f"), "a%21b%27c%28d%29e%2Af");
    }

    #[test]
    fn matches_aws4_reference_for_bedrock_path() {
        let model = escape_uri("us.anthropic.claude-sonnet-4-20250514-v1:0");
        let url = format!(
            "https://bedrock-runtime.us-east-1.amazonaws.com/model/{model}/invoke-with-response-stream"
        );
        let body = r#"{"anthropic_version":"bedrock-2023-05-31","messages":[]}"#;
        let headers = sign_request(&SignRequest {
            method: "POST",
            url: &url,
            headers: &[("Content-Type".to_string(), "application/json".to_string())],
            body,
            region: "us-east-1",
            service: "bedrock",
            credentials: &creds(),
            double_encode_path: true,
            amz_date: SIGNING_DATE_AMZ,
            date_stamp: SIGNING_DATE_STAMP,
        })
        .expect("harus bisa menandatangani");

        assert_eq!(
            headers.authorization,
            "AWS4-HMAC-SHA256 \
             Credential=AKIDEXAMPLE/20150830/us-east-1/bedrock/aws4_request, \
             SignedHeaders=content-type;host;x-amz-date, \
             Signature=53d28679a943780f541a376e6ae08bb2b10379169a756a881a166d63132c94ab"
                .replace("             ", "")
        );
        assert_eq!(headers.get("x-amz-date"), Some(SIGNING_DATE_AMZ));
    }

    #[test]
    fn signs_session_token_into_signed_headers() {
        let model = escape_uri("us.anthropic.claude-sonnet-4-20250514-v1:0");
        let url = format!(
            "https://bedrock-runtime.us-east-1.amazonaws.com/model/{model}/invoke-with-response-stream"
        );
        let mut c = creds();
        c.session_token = Some("FwoGZXIvYXdzEExample".to_string());
        let headers = sign_request(&SignRequest {
            method: "POST",
            url: &url,
            headers: &[("Content-Type".to_string(), "application/json".to_string())],
            body: "{}",
            region: "us-east-1",
            service: "bedrock",
            credentials: &c,
            double_encode_path: true,
            amz_date: SIGNING_DATE_AMZ,
            date_stamp: SIGNING_DATE_STAMP,
        })
        .expect("harus bisa menandatangani");
        assert_eq!(
            headers.get("x-amz-security-token"),
            Some("FwoGZXIvYXdzEExample")
        );
        assert!(headers
            .authorization
            .contains("SignedHeaders=content-type;host;x-amz-date;x-amz-security-token"));
    }

    #[test]
    fn refuses_query_string_and_missing_keys() {
        let model = escape_uri("us.anthropic.claude-sonnet-4-20250514-v1:0");
        let url = format!(
            "https://bedrock-runtime.us-east-1.amazonaws.com/model/{model}/invoke?x=1"
        );
        let err = sign_request(&SignRequest {
            method: "POST",
            url: &url,
            headers: &[],
            body: "{}",
            region: "us-east-1",
            service: "bedrock",
            credentials: &creds(),
            double_encode_path: true,
            amz_date: SIGNING_DATE_AMZ,
            date_stamp: SIGNING_DATE_STAMP,
        })
        .unwrap_err();
        assert!(err.contains("does not support query strings"));
        assert!(CREDENTIALS.access_key_id.is_empty());
        let missing = sign_request(&SignRequest {
            method: "POST",
            url: "https://bedrock-runtime.us-east-1.amazonaws.com/model/m/invoke",
            headers: &[],
            body: "{}",
            region: "us-east-1",
            service: "bedrock",
            credentials: &AwsCredentials {
                access_key_id: "AKIA".to_string(),
                secret_access_key: String::new(),
                session_token: None,
            },
            double_encode_path: true,
            amz_date: SIGNING_DATE_AMZ,
            date_stamp: SIGNING_DATE_STAMP,
        })
        .unwrap_err();
        assert!(missing.contains("accessKeyId and secretAccessKey"));
    }
}
