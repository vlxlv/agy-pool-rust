pub mod auth;
pub mod control;
pub mod dto;
pub mod telemetry;

use auth::BearerCheck;
pub use auth::PeerAddr;

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body, Frame};
use hyper::{Method, Request, Response, StatusCode};

use crate::config::DashboardConfig;
use crate::proxy::body::{ProxyBody, full_body};

/// The dashboard's embedded files: two pages and the stylesheet and script they share.
/// Returns (content type, body) for a dashboard asset route.
fn dashboard_asset(route: &str) -> Option<(&'static str, &'static str)> {
    const HTML: &str = "text/html; charset=utf-8";
    match route {
        "/" | "/dashboard" => Some((HTML, include_str!("assets/pool.html"))),
        "/dashboard/traffic" => Some((HTML, include_str!("assets/traffic.html"))),
        "/dashboard/app.css" => Some(("text/css; charset=utf-8", include_str!("assets/app.css"))),
        "/dashboard/app.js" => Some(("text/javascript; charset=utf-8", include_str!("assets/app.js"))),
        _ => None,
    }
}

pub struct SseBody {
    rx: tokio::sync::mpsc::Receiver<Bytes>,
}

impl SseBody {
    pub fn new(rx: tokio::sync::mpsc::Receiver<Bytes>) -> Self {
        Self { rx }
    }
}

impl Body for SseBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(data)) => Poll::Ready(Some(Ok(Frame::data(data)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

fn method_not_allowed(allow: &'static str) -> Response<ProxyBody> {
    let mut resp = Response::new(full_body(Bytes::from_static(b"Method Not Allowed\n")));
    *resp.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
    resp.headers_mut()
        .insert(hyper::header::ALLOW, hyper::header::HeaderValue::from_static(allow));
    resp.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp
}

fn forbidden() -> Response<ProxyBody> {
    let mut resp = Response::new(full_body(Bytes::from_static(b"Forbidden\n")));
    *resp.status_mut() = StatusCode::FORBIDDEN;
    resp.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp
}

fn internal_error() -> Response<ProxyBody> {
    let mut resp = Response::new(full_body(Bytes::from_static(b"Internal Server Error\n")));
    *resp.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    resp.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp
}

fn parse_authority(authority: &str) -> Option<(&str, Option<u16>)> {
    if authority.is_empty()
        || authority
            .bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b'@' | b'/' | b'\\' | b'?' | b'#'))
    {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let close_idx = rest.find(']')?;
        let host = &rest[..close_idx];
        host.parse::<std::net::Ipv6Addr>().ok()?;
        let after = &rest[close_idx + 1..];
        if after.is_empty() {
            return Some((host, None));
        }
        let port_str = after.strip_prefix(':')?;
        if port_str.is_empty() {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        return Some((host, Some(port)));
    }

    if authority.parse::<std::net::IpAddr>().is_ok() {
        return Some((authority, None));
    }

    if let Some((host, port_str)) = authority.rsplit_once(':') {
        if host.contains(':') || host.is_empty() || port_str.is_empty() {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        Some((host, Some(port)))
    } else {
        Some((authority, None))
    }
}

fn is_allowed_hostname(host: &str) -> bool {
    // Numeric IP literals (127.0.0.1, ::1, Tailscale 100.x.y.z / fd7a::, LAN IPs) are immune to DNS rebinding.
    if host.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty() || normalized.split('.').any(|label| label.is_empty()) {
        return false;
    }
    // Single-label hostnames cover Tailscale MagicDNS short names (e.g. `http://myhost:8899`).
    // Assumes no untrusted DNS search suffix on browsers opening the dashboard.
    if !normalized.contains('.') {
        return true;
    }
    if normalized.ends_with(".localhost") || normalized.ends_with(".local") || normalized.ends_with(".ts.net") {
        return true;
    }
    let (listen, _) = dto::get_runtime_meta();
    for entry in listen.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((listen_host, _)) = parse_authority(entry) {
            let listen_norm = listen_host.trim_end_matches('.');
            if !listen_norm.is_empty() && normalized.eq_ignore_ascii_case(listen_norm) {
                return true;
            }
        }
    }
    false
}

fn is_valid_host_and_origin(req: &Request<hyper::body::Incoming>, is_html_document: bool) -> bool {
    let host_headers: Vec<_> = req.headers().get_all(hyper::header::HOST).iter().collect();
    if host_headers.len() > 1 {
        return false;
    }
    let authority_str = if let Some(h) = host_headers.first() {
        let Ok(s) = h.to_str() else {
            return false;
        };
        s
    } else if let Some(auth) = req.uri().authority() {
        auth.as_str()
    } else {
        return false;
    };

    let Some((req_host, req_port)) = parse_authority(authority_str) else {
        return false;
    };
    if !is_allowed_hostname(req_host) {
        return false;
    }

    let origin_headers: Vec<_> = req.headers().get_all(hyper::header::ORIGIN).iter().collect();
    if origin_headers.len() > 1 {
        return false;
    }
    if let Some(origin_val) = origin_headers.first() {
        let Ok(origin_str) = origin_val.to_str() else {
            return false;
        };
        let Ok(origin_url) = url::Url::parse(origin_str) else {
            return false;
        };
        if !matches!(origin_url.scheme(), "http" | "https") {
            return false;
        }
        let Some(origin_host_raw) = origin_url.host_str() else {
            return false;
        };
        let origin_host = origin_host_raw.trim_start_matches('[').trim_end_matches(']');
        let hosts_match = match (
            origin_host.parse::<std::net::IpAddr>(),
            req_host.parse::<std::net::IpAddr>(),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => origin_host
                .trim_end_matches('.')
                .eq_ignore_ascii_case(req_host.trim_end_matches('.')),
        };
        if !hosts_match {
            return false;
        }
        let port_matches = match req_port {
            Some(p) => origin_url.port_or_known_default() == Some(p),
            None => origin_url.port().is_none(),
        };
        if !port_matches {
            return false;
        }
    }

    if let Some(fetch_site) = req.headers().get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && fetch_site.trim().eq_ignore_ascii_case("cross-site")
    {
        let is_top_level_navigate = is_html_document
            && req
                .headers()
                .get("sec-fetch-mode")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("navigate"))
            && req
                .headers()
                .get("sec-fetch-dest")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|d| d.trim().eq_ignore_ascii_case("document"));
        if !is_top_level_navigate {
            return false;
        }
    }

    true
}

fn json_response(bytes: Vec<u8>) -> Response<ProxyBody> {
    let mut resp = Response::new(full_body(Bytes::from(bytes)));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("application/json"),
    );
    resp.headers_mut().insert(
        hyper::header::CACHE_CONTROL,
        hyper::header::HeaderValue::from_static("no-store"),
    );
    resp
}

fn api_error(status: StatusCode, code: &str, message: &str) -> Response<ProxyBody> {
    let body = serde_json::json!({ "error": { "code": code, "message": message } });
    let mut resp = json_response(serde_json::to_vec(&body).unwrap_or_default());
    *resp.status_mut() = status;
    resp
}

fn unauthorized() -> Response<ProxyBody> {
    let mut resp = api_error(
        StatusCode::UNAUTHORIZED,
        "UNAUTHORIZED",
        "missing or invalid dashboard token",
    );
    resp.headers_mut().insert(
        hyper::header::WWW_AUTHENTICATE,
        hyper::header::HeaderValue::from_static("Bearer"),
    );
    resp
}

fn too_many_failures() -> Response<ProxyBody> {
    let mut resp = api_error(
        StatusCode::TOO_MANY_REQUESTS,
        "TOO_MANY_AUTH_FAILURES",
        "too many invalid dashboard tokens; retry in 60 seconds",
    );
    resp.headers_mut().insert(
        hyper::header::RETRY_AFTER,
        hyper::header::HeaderValue::from_static("60"),
    );
    resp
}

/// None = allowed. Without a configured token, reads stay open as in 0.3.x.
fn read_gate(req: &Request<hyper::body::Incoming>, token: Option<&str>) -> Option<Response<ProxyBody>> {
    let token = token?;
    match auth::check_bearer(req.headers(), auth::peer_ip(req.extensions()), token) {
        BearerCheck::Ok => None,
        BearerCheck::Throttled => Some(too_many_failures()),
        BearerCheck::Missing | BearerCheck::Invalid => Some(unauthorized()),
    }
}

/// Without a token, only an operator opt-out lets requests through. Used by mutations and by
/// the config/diagnostics reads, which expose more than the 0.3.x read API.
fn token_gate(
    req: &Request<hyper::body::Incoming>,
    cfg: &DashboardConfig,
    token: Option<&str>,
) -> Option<Response<ProxyBody>> {
    match token {
        Some(_) => read_gate(req, token),
        None if cfg.allow_unauthenticated_control => None,
        None => Some(api_error(
            StatusCode::FORBIDDEN,
            "TOKEN_REQUIRED_FOR_CONTROL",
            "set dashboard.auth_token or AGY_POOL_DASHBOARD_TOKEN to enable dashboard controls",
        )),
    }
}

/// Mutations need the custom header (forces a CORS preflight, which is never granted),
/// a JSON content type, and the token unless the operator opted out.
fn control_gate(
    req: &Request<hyper::body::Incoming>,
    cfg: &DashboardConfig,
    token: Option<&str>,
) -> Option<Response<ProxyBody>> {
    let header = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok());
    if header("x-agy-pool-control") != Some("1") {
        return Some(api_error(
            StatusCode::FORBIDDEN,
            "CONTROL_HEADER_REQUIRED",
            "missing X-Agy-Pool-Control: 1 header",
        ));
    }
    let is_json = header(hyper::header::CONTENT_TYPE.as_str()).is_some_and(|v| {
        v.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("application/json")
    });
    if !is_json {
        return Some(api_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "JSON_REQUIRED",
            "Content-Type must be application/json",
        ));
    }
    token_gate(req, cfg, token)
}

fn auth_status_response(
    req: &Request<hyper::body::Incoming>,
    cfg: &DashboardConfig,
    token: Option<&str>,
) -> Response<ProxyBody> {
    let authenticated = match token {
        None => true,
        Some(t) => match auth::check_bearer(req.headers(), auth::peer_ip(req.extensions()), t) {
            BearerCheck::Ok => true,
            BearerCheck::Throttled => return too_many_failures(),
            BearerCheck::Missing | BearerCheck::Invalid => false,
        },
    };
    let body = serde_json::json!({
        "auth_required": token.is_some(),
        "authenticated": authenticated,
        "control_enabled": token.is_some() || cfg.allow_unauthenticated_control,
    });
    json_response(serde_json::to_vec(&body).unwrap_or_default())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StrategyRequest {
    strategy: String,
}

async fn set_strategy(req: Request<hyper::body::Incoming>) -> Response<ProxyBody> {
    let invalid = || {
        api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "body must be {\"strategy\": \"smart\" | \"max_quota\"}",
        )
    };
    let Ok(body) = http_body_util::Limited::new(req.into_body(), 4096).collect().await else {
        return invalid();
    };
    let strategy = match serde_json::from_slice::<StrategyRequest>(&body.to_bytes()) {
        Ok(r)
            if matches!(
                r.strategy.as_str(),
                crate::config::STRATEGY_SMART | crate::config::STRATEGY_MAX_QUOTA
            ) =>
        {
            r.strategy
        }
        _ => return invalid(),
    };
    let to_save = strategy.clone();
    let saved = tokio::task::spawn_blocking(move || {
        crate::storage::pool_transaction(move |p| {
            p.strategy = to_save;
            Ok(())
        })
    })
    .await;
    match saved {
        Ok(Ok(())) => json_response(
            serde_json::to_vec(&serde_json::json!({ "ok": true, "strategy": strategy })).unwrap_or_default(),
        ),
        Ok(Err(e)) => {
            // Storage errors can carry file paths; keep them in the log, not the response.
            crate::observability::log_message_level(
                crate::observability::LogLevel::Error,
                "DASHBOARD",
                &format!("failed to save strategy: {e}"),
            );
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "STORAGE_ERROR",
                "failed to save strategy",
            )
        }
        Err(_) => internal_error(),
    }
}

async fn update_check_response(query: Option<&str>) -> Response<ProxyBody> {
    let force = query
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .any(|(k, v)| (k == "refresh" || k == "force") && (v == "true" || v == "1"))
        })
        .unwrap_or(false);
    match crate::cli::update::check_latest_update(force).await {
        Ok(result) => json_response(serde_json::to_vec(&result).unwrap_or_default()),
        Err(e) => {
            crate::observability::log_message_level(
                crate::observability::LogLevel::Warn,
                "DASHBOARD",
                &format!("update check failed: {e}"),
            );
            api_error(
                StatusCode::BAD_GATEWAY,
                "UPDATE_CHECK_FAILED",
                "could not check for updates; see the gateway log",
            )
        }
    }
}

async fn update_apply_response() -> Response<ProxyBody> {
    match crate::cli::update::apply_latest_update(crate::cli::update::RestartMode::Delayed(Duration::from_millis(500)))
        .await
    {
        Ok(None) => api_error(StatusCode::CONFLICT, "UP_TO_DATE", "already running the latest release"),
        Ok(Some(latest_version)) => {
            let body = serde_json::json!({
                "ok": true,
                "version": latest_version,
                "message": format!("Upgraded to {latest_version}; restarting gateway"),
            });
            json_response(serde_json::to_vec(&body).unwrap_or_default())
        }
        Err(e) => {
            crate::observability::log_message_level(
                crate::observability::LogLevel::Error,
                "DASHBOARD",
                &format!("update apply failed: {e}"),
            );
            // The caller passed the control gate; the reason (dpkg-owned, checksum, permissions) is what they need.
            api_error(StatusCode::INTERNAL_SERVER_ERROR, "UPDATE_APPLY_FAILED", &e)
        }
    }
}

/// Requests the dashboard answers; everything else goes to the proxy. `POST /` stays a proxy call.
pub fn owns(method: &Method, path: &str) -> bool {
    (path == "/" && method == Method::GET)
        || path == "/dashboard"
        || path.starts_with("/dashboard/")
        || path.starts_with("/api/v1/")
}

pub async fn serve(req: Request<hyper::body::Incoming>) -> Response<ProxyBody> {
    let path = req.uri().path();
    // `/dashboard/` and `/api/v1/status/` keep working as in 0.3.x.
    let route = match path.strip_suffix('/') {
        Some(p) if !p.is_empty() => p,
        _ => path,
    }
    .to_owned();
    let is_html = matches!(route.as_str(), "/" | "/dashboard" | "/dashboard/traffic");
    if !is_valid_host_and_origin(&req, is_html) {
        return forbidden();
    }

    let cfg = crate::config::get_static_config().dashboard;
    let token = crate::config::dashboard_token(&cfg);
    let token = token.as_deref();
    let is_get = req.method() == Method::GET;
    let is_post = req.method() == Method::POST;

    match route.as_str() {
        r if is_get && let Some((content_type, body)) = dashboard_asset(r) => asset_response(content_type, body),
        r if dashboard_asset(r).is_some() => method_not_allowed("GET"),
        "/api/v1/auth/status"
        | "/api/v1/status"
        | "/api/v1/accounts"
        | "/api/v1/forecast"
        | "/api/v1/events"
        | "/api/v1/tokens"
        | "/api/v1/quota/history"
        | "/api/v1/config"
        | "/api/v1/diagnostics"
            if !is_get =>
        {
            method_not_allowed("GET")
        }
        "/api/v1/auth/status" => auth_status_response(&req, &cfg, token),
        "/api/v1/strategy" if !is_post => method_not_allowed("POST"),
        "/api/v1/strategy" => match control_gate(&req, &cfg, token) {
            Some(denied) => denied,
            None => set_strategy(req).await,
        },
        "/api/v1/update" if !is_get && !is_post => method_not_allowed("GET, POST"),
        "/api/v1/update" if is_get => {
            if let Some(denied) = read_gate(&req, token) {
                return denied;
            }
            update_check_response(req.uri().query()).await
        }
        "/api/v1/update" => match control_gate(&req, &cfg, token) {
            Some(denied) => denied,
            None => update_apply_response().await,
        },
        "/api/v1/status"
        | "/api/v1/accounts"
        | "/api/v1/forecast"
        | "/api/v1/events"
        | "/api/v1/tokens"
        | "/api/v1/quota/history" => {
            if let Some(denied) = read_gate(&req, token) {
                return denied;
            }
            match route.as_str() {
                "/api/v1/status" => status_response().await,
                "/api/v1/accounts" => {
                    // The verification URL is a control-grade secret: only reveal it when controls are authorised.
                    let expose_validation_url = token.is_some() || cfg.allow_unauthenticated_control;
                    accounts_response(req.uri().query(), expose_validation_url).await
                }
                "/api/v1/forecast" => forecast_response().await,
                "/api/v1/tokens" => tokens_response(req.uri().query()).await,
                "/api/v1/quota/history" => quota_history_response(req.uri().query()).await,
                _ => events_response(),
            }
        }
        "/api/v1/config" | "/api/v1/diagnostics" => match token_gate(&req, &cfg, token) {
            Some(denied) => denied,
            None if route == "/api/v1/config" => control::config_response(),
            None => control::diagnostics_response().await,
        },
        "/api/v1/config/reload" if !is_post => method_not_allowed("POST"),
        "/api/v1/config/reload" => match control_gate(&req, &cfg, token) {
            Some(denied) => denied,
            None => control::reload_config().await,
        },
        r if r.starts_with("/api/v1/accounts/") && !is_post => method_not_allowed("POST"),
        r if r.starts_with("/api/v1/accounts/") => match control_gate(&req, &cfg, token) {
            Some(denied) => denied,
            None => {
                let rest = r.strip_prefix("/api/v1/accounts/").unwrap_or_default().to_owned();
                control::handle(&rest, req).await
            }
        },
        _ => api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "unknown dashboard API path"),
    }
}

fn asset_response(content_type: &'static str, body: &'static str) -> Response<ProxyBody> {
    use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue, X_CONTENT_TYPE_OPTIONS};
    let mut resp = Response::new(full_body(Bytes::from_static(body.as_bytes())));
    let headers = resp.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    // The files are compiled in, so a browser must not keep an old page's script after an upgrade.
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp
}

async fn status_response() -> Response<ProxyBody> {
    let Ok(status) = tokio::task::spawn_blocking(dto::build_status_response).await else {
        return internal_error();
    };
    json_response(serde_json::to_vec(&status).unwrap_or_default())
}

async fn accounts_response(query: Option<&str>, expose_validation_url: bool) -> Response<ProxyBody> {
    let request_show_email = query
        .map(|q| url::form_urlencoded::parse(q.as_bytes()).any(|(k, v)| k == "show_email" && (v == "true" || v == "1")))
        .unwrap_or(false);
    let check_stale = !crate::config::is_test_mode();
    let Ok((accounts, stale)) = tokio::task::spawn_blocking(move || {
        let pool = crate::storage::load_pool().unwrap_or_default();
        let now_ts = jiff::Timestamp::now().as_second() as f64;
        let stale: Vec<crate::storage::Account> = if check_stale {
            pool.accounts
                .iter()
                .filter(|acc| {
                    acc.status != crate::storage::STATUS_DISABLED
                        && !crate::scheduler::is_restricted(acc)
                        && crate::quota::refresh_needed(acc, now_ts)
                })
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let dto = dto::build_accounts_response(&pool, request_show_email, expose_validation_url, now_ts);
        (dto, stale)
    })
    .await
    else {
        return internal_error();
    };
    for acc in &stale {
        crate::quota::schedule_quota_refresh_simple(acc);
    }
    json_response(serde_json::to_vec(&accounts).unwrap_or_default())
}

async fn forecast_response() -> Response<ProxyBody> {
    let Ok(forecast) = tokio::task::spawn_blocking(|| {
        let pool = crate::storage::load_pool().unwrap_or_default();
        let now_ts = jiff::Timestamp::now().as_second() as f64;
        dto::build_forecast_response(&pool, now_ts)
    })
    .await
    else {
        return internal_error();
    };
    json_response(serde_json::to_vec(&forecast).unwrap_or_default())
}

async fn tokens_response(query: Option<&str>) -> Response<ProxyBody> {
    let raw = query
        .and_then(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .find(|(k, _)| k == "range")
                .map(|(_, v)| v.into_owned())
        })
        .unwrap_or_else(|| "24h".to_string());
    let Some(range) = crate::storage::tokens::TokenRange::parse(&raw) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "range must be one of 1h, 24h, 7d, 30d, 90d, total",
        );
    };
    let now = crate::clock::now_unix() as i64;
    let Ok(result) = tokio::task::spawn_blocking(move || dto::build_tokens_response(range, now)).await else {
        return internal_error();
    };
    match result {
        Ok(body) => json_response(serde_json::to_vec(&body).unwrap_or_default()),
        Err(e) => {
            crate::observability::log_message_level(
                crate::observability::LogLevel::Error,
                "DASHBOARD",
                &format!("failed to read token usage: {e}"),
            );
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "STORAGE_ERROR",
                "could not read token usage; see the gateway log",
            )
        }
    }
}

async fn quota_history_response(query: Option<&str>) -> Response<ProxyBody> {
    let hours = query
        .and_then(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .find(|(k, _)| k == "hours")
                .and_then(|(_, v)| v.parse::<u64>().ok())
        })
        .unwrap_or(24)
        .clamp(1, 168);
    let now = crate::clock::now_unix() as i64;
    let Ok(body) = tokio::task::spawn_blocking(move || {
        let pool = crate::storage::load_pool().unwrap_or_default();
        let path = crate::config::data_dir().join(crate::quota::QUOTA_HISTORY_FILE);
        // Include the rotated file so the window survives a rotation.
        let mut records = crate::quota::read_quota_history(Some(
            &path.with_file_name(format!("{}.1", crate::quota::QUOTA_HISTORY_FILE)),
        ))
        .unwrap_or_default();
        records.extend(crate::quota::read_quota_history(Some(&path)).unwrap_or_default());
        dto::build_quota_history_response(&pool, &records, hours, now)
    })
    .await
    else {
        return internal_error();
    };
    json_response(serde_json::to_vec(&body).unwrap_or_default())
}

fn events_response() -> Response<ProxyBody> {
    let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(64);
    let (recent, mut audit_rx) = telemetry::subscribe_with_replay(20);

    tokio::spawn(async move {
        let last_replayed_id = recent.iter().map(|e| e.id).max().unwrap_or(0);
        for ev in recent {
            if let Ok(data) = serde_json::to_string(&ev) {
                let msg = format!("id: {}\nevent: audit\ndata: {data}\n\n", ev.id);
                if tx.send(Bytes::from(msg)).await.is_err() {
                    return;
                }
            }
        }

        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(2),
            Duration::from_secs(2),
        );

        loop {
            tokio::select! {
                _ = tx.closed() => {
                    break;
                }
                recv_res = audit_rx.recv() => {
                    match recv_res {
                        Ok(ev) => {
                            if ev.id <= last_replayed_id {
                                continue;
                            }
                            if let Ok(data) = serde_json::to_string(&ev) {
                                let msg = format!("id: {}\nevent: audit\ndata: {data}\n\n", ev.id);
                                if tx.send(Bytes::from(msg)).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            continue;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            break;
                        }
                    }
                }
                _ = ticker.tick() => {
                    let stats = dto::build_sse_stats_event();
                    if let Ok(data) = serde_json::to_string(&stats) {
                        let msg = format!("event: stats\ndata: {data}\n\n");
                        if tx.send(Bytes::from(msg)).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });

    let mut resp = Response::new(SseBody::new(rx).boxed());
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp.headers_mut().insert(
        hyper::header::CACHE_CONTROL,
        hyper::header::HeaderValue::from_static("no-cache"),
    );
    resp.headers_mut().insert(
        hyper::header::CONNECTION,
        hyper::header::HeaderValue::from_static("keep-alive"),
    );
    resp
}
