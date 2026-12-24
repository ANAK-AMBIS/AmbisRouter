pub mod aliases;
pub mod app;
pub mod cli_tools;
pub mod combos;
pub mod connections;
pub mod deployment;
pub mod import;
pub mod keys;
pub mod local_ops;
pub mod logs;
pub mod mcp_api;
pub mod models;
pub mod oidc_saml;
pub mod provider_nodes;
pub mod provider_probes;
pub mod proxy_pools;
pub mod providers;
pub mod pxlpipe;
pub mod settings;
pub mod settings_extra;
pub mod system;
pub mod translator_api;
pub mod usage;
pub mod usage_extra;
pub mod usage_stream;

use crate::Components;
use axum::routing::{delete, get, patch, post, put};
use axum::Router;
use std::sync::Arc;

pub fn router() -> Router<Arc<Components>> {
    Router::new()
        .route(
            "/settings",
            get(settings_extra::settings_get)
                .put(settings::put)
                .patch(settings_extra::settings_patch),
        )
        .route("/settings/require-login", get(settings_extra::require_login))
        .route("/settings/database", get(settings_extra::database_export).post(settings_extra::database_import))
        .route(
            "/connections",
            get(connections::list).post(connections::create),
        )
        .route(
            "/connections/{id}",
            patch(connections::update).delete(connections::delete),
        )
        .route("/combos", get(combos::list).post(combos::create))
        .route("/combos/presets", get(combos::presets))
        .route(
            "/combos/{id}",
            get(combos::get)
                .put(combos::update)
                .delete(combos::delete),
        )
        .route("/aliases", get(aliases::list).put(aliases::put))
        .route("/aliases/{name}", delete(aliases::delete))
        .route("/keys", get(keys::list).post(keys::create))
        .route("/keys/generate", post(keys::generate))
        .route("/keys/{id}", put(keys::update).delete(keys::delete))
        .route("/keys/{id}/reveal", get(keys::reveal))
        .route("/usage", get(usage::list))
        .route("/usage/stats", get(usage_extra::stats))
        .route("/usage/keys", get(usage_extra::keys))
        .route("/usage/history", get(usage_extra::history))
        .route("/usage/chart", get(usage_extra::chart))
        .route("/usage/logs", get(usage_extra::logs))
        .route("/usage/request-logs", get(usage_extra::request_logs))
        .route("/usage/providers", get(usage_extra::providers))
        .route("/usage/request-details", get(usage_extra::request_details))
        .route("/usage/stream", get(usage_stream::stream))
        .route("/usage/{id}", get(crate::quota::show))
        .route("/providers", get(providers::list).post(providers::create))
        .route("/providers/client", get(providers::client))
        .route(
            "/providers/{id}",
            get(providers::get)
                .put(providers::update)
                .delete(providers::delete),
        )
        .route(
            "/providers/{id}/overrides",
            get(providers::get_overrides).put(providers::put_overrides),
        )
        .route(
            "/provider-nodes",
            get(provider_nodes::list).post(provider_nodes::create),
        )
        .route(
            "/provider-nodes/{id}",
            put(provider_nodes::update).delete(provider_nodes::delete),
        )
        .route("/import/9router", get(import::preview).post(import::import_9router))
        .route("/auth/status", get(crate::dashboard_auth::status))
        .route("/auth/login", post(crate::dashboard_auth::login))
        .route("/auth/logout", post(crate::dashboard_auth::logout))
        .route(
            "/auth/reset-password",
            post(crate::dashboard_auth::reset_password),
        )
        .route("/tags", get(system::tags).options(system::tags_options))
        .route("/health", get(system::health).options(system::health_options))
        .route("/init", get(system::init))
        .route("/version", get(system::version))
        .route("/shutdown", post(system::shutdown))
        .merge(app::router())
        .merge(models::router())
        .merge(provider_probes::router())
        .merge(cli_tools::router())
        .merge(logs::router())
        .merge(local_ops::router())
        .merge(deployment::router())
        .merge(proxy_pools::router())
        .merge(translator_api::router())
        .merge(mcp_api::router())
        .merge(pxlpipe::router())
        .merge(oidc_saml::router())
        .nest("/oauth", crate::oauth::router())
}
