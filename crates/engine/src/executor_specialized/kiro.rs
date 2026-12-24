//! Alamat dan header Kiro (`executors/kiro.js`). Jawabannya dibaca `stream::kiro`.

use serde_json::Value;

const URLS: [&str; 3] = [
    // Gateway kiro.dev menolak bentuk request ini dengan 400, jadi permukaan Amazon didahulukan.
    "https://q.us-east-1.amazonaws.com/generateAssistantResponse",
    "https://codewhisperer.us-east-1.amazonaws.com/generateAssistantResponse",
    "https://runtime.us-east-1.kiro.dev/generateAssistantResponse",
];

/// Semua alamat yang boleh dicoba, berurutan. Token IAM Identity Center hanya berlaku di
/// region tempat ia dibuat.
pub fn urls(specific: &Value) -> Vec<String> {
    let region = specific["region"].as_str().map(str::trim).filter(|region| {
        !region.is_empty() && region.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    URLS.iter()
        .map(|url| match region {
            Some(region) if url.contains("amazonaws.com") => url.replace("us-east-1", region),
            _ => url.to_string(),
        })
        .collect()
}

pub fn headers(data: &Value, specific: &Value, url: &str, request_id: String) -> Vec<(String, String)> {
    let method = specific["authMethod"].as_str().unwrap_or("");
    let text = |value: &Value| value.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let access = text(&data["accessToken"]);
    let key = text(&data["apiKey"]);
    let mut out: Vec<(String, String)> = [
        ("Content-Type", "application/json"),
        ("Accept", "application/vnd.amazon.eventstream"),
        ("User-Agent", "AWS-SDK-JS/3.0.0 kiro-ide/1.0.0"),
        ("X-Amz-User-Agent", "aws-sdk-js/3.0.0 kiro-ide/1.0.0"),
        ("Amz-Sdk-Request", "attempt=1; max=3"),
        ("x-amzn-kiro-agent-mode", "spec"),
        ("x-amzn-codewhisperer-machine-id", "kiro-desktop"),
    ]
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .into();
    let mut add = |name: &str, value: String| out.push((name.to_string(), value));
    add("Amz-Sdk-Invocation-Id", request_id);
    if url.contains("://codewhisperer.") {
        add("X-Amz-Target", "AmazonCodeWhispererStreamingService.GenerateAssistantResponse".into());
    }
    // Tanpa `authMethod`, kunci yang ditempel pengguna tetap kunci API.
    let is_key = method == "api_key" || (access.is_none() && key.is_some());
    if is_key {
        if let Some(key) = key.or(access.clone()) {
            add("Authorization", format!("Bearer {key}"));
            add("TokenType", "API_KEY".into());
        }
    } else if let Some(token) = &access {
        add("Authorization", format!("Bearer {token}"));
        if method == "external_idp" {
            add("TokenType", "EXTERNAL_IDP".into());
        }
    }
    if let Some(token) = access {
        add("x-amz-sso-bearer", token);
    }
    if let Some(arn) = text(&specific["profileArn"]) {
        add("x-amzn-codewhisperer-profile-arn", arn);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn get<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    #[test]
    fn a_region_moves_only_the_amazon_hosts() {
        let urls = urls(&json!({ "region": "eu-central-1" }));
        assert_eq!(urls[0], "https://q.eu-central-1.amazonaws.com/generateAssistantResponse");
        assert!(urls[2].starts_with("https://runtime.us-east-1.kiro.dev/"));
        // Region dari data impor tidak boleh mengarahkan token ke host lain.
        assert_eq!(super::urls(&json!({ "region": "evil.test/#" })), super::urls(&json!({})));
    }

    #[test]
    fn each_login_kind_announces_its_token_type() {
        let data = json!({ "accessToken": "t" });
        let oauth = headers(&data, &json!({}), URLS[0], "id".into());
        assert_eq!((get(&oauth, "Authorization"), get(&oauth, "TokenType")), (Some("Bearer t"), None));
        assert_eq!(get(&oauth, "X-Amz-Target"), None);
        let company = headers(&data, &json!({ "authMethod": "external_idp" }), URLS[1], "id".into());
        assert_eq!(get(&company, "TokenType"), Some("EXTERNAL_IDP"));
        assert!(get(&company, "X-Amz-Target").is_some());
        let key = headers(&json!({ "apiKey": "k" }), &json!({}), URLS[0], "id".into());
        assert_eq!((get(&key, "Authorization"), get(&key, "TokenType")), (Some("Bearer k"), Some("API_KEY")));
    }
}
