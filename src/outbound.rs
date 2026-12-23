//! Request keluar di luar jalur chat (media, tes koneksi, pencarian): satu tempat yang mematuhi
//! proxy pool koneksi, supaya tidak ada endpoint yang diam-diam memakai IP asli.

use std::sync::OnceLock;

use ambis_engine::transport::{ProxyRoute, ReqwestClient};
use serde_json::Value;

use crate::{Connection, Snapshot};

/// Hanya untuk menyusun request; pengirimannya lewat [`send`].
pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

/// Jalan keluar koneksi ini: pool, proxy milik koneksi, atau langsung.
pub fn route_for(snap: &Snapshot, conn: &Connection) -> ProxyRoute {
    let specific = conn.data.get("providerSpecificData").unwrap_or(&Value::Null);
    ProxyRoute::for_connection(specific, &snap.proxy_pools)
}

/// Kirim request lewat jalan keluar koneksi. Pesan error tidak memuat URL maupun kredensial.
pub async fn send(
    snap: &Snapshot,
    conn: &Connection,
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, String> {
    let request = request.build().map_err(|_| "invalid upstream request".to_string())?;
    let route = route_for(snap, conn);
    ReqwestClient::new().execute_via(request, &route).await.map_err(|error| {
        tracing::warn!(provider = %conn.provider, %error, "request keluar gagal");
        match route {
            ProxyRoute::Refused(reason) => reason,
            _ => "upstream request failed".to_string(),
        }
    })
}
