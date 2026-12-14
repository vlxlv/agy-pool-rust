use serde::{Deserialize, Serialize};
use std::sync::{LazyLock, RwLock};

use crate::dashboard::telemetry::LatencyStatsDto;
use crate::storage::Pool;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusResponse {
    pub version: String,
    pub status: String,
    pub listen: String,
    pub strategy: String,
    pub uptime_secs: u64,
    pub memory_rss_bytes: u64,
    pub in_flight_requests: i64,
    pub total_requests: u64,
    pub qps: f64,
    pub latency: LatencyStatsDto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindowDto {
    pub fraction: f64,
    pub remaining_percent: f64,
    pub reset_at_unix: i64,
    pub reset_in_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountModelStatDto {
    pub model: String,
    pub requests: i64,
    pub total_tokens: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountDto {
    pub id: String,
    pub name: String,
    pub email_masked: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub storage_status: String,
    pub scheduler_state: String,
    pub five_hour: Option<QuotaWindowDto>,
    pub weekly: Option<QuotaWindowDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub third_party_5h: Option<QuotaWindowDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub third_party_weekly: Option<QuotaWindowDto>,
    #[serde(default)]
    pub cooldown_secs: u64,
    #[serde(default)]
    pub error_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_url: Option<String>,
    pub hits: i64,
    pub in_flight: i64,
    /// The account the native `agy` CLI currently uses (`pool.active_account_id`).
    pub is_cli_base: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<AccountModelStatDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottleneck_window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottleneck_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottleneck_3p_window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottleneck_3p_score: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountsResponse {
    pub accounts: Vec<AccountDto>,
    pub total_accounts: usize,
    pub active_accounts: usize,
    pub show_email_allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForecastResponse {
    pub runway_hours: Option<f64>,
    pub runway_text: String,
    pub is_sustainable: bool,
    pub burn_rate_requests_per_hour: f64,
    pub window_used: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SseStatsEvent {
    pub in_flight: i64,
    pub qps: f64,
    pub rss_mb: f64,
}

static RUNTIME_META: LazyLock<RwLock<Option<(String, jiff::Timestamp)>>> = LazyLock::new(|| RwLock::new(None));

pub fn set_runtime_meta(listen: String, started_at: jiff::Timestamp) {
    let mut lock = RUNTIME_META.write().unwrap_or_else(|e| e.into_inner());
    *lock = Some((listen, started_at));
}

pub fn get_runtime_meta() -> (String, jiff::Timestamp) {
    let lock = RUNTIME_META.read().unwrap_or_else(|e| e.into_inner());
    if let Some((listen, started_at)) = lock.as_ref() {
        (listen.clone(), *started_at)
    } else {
        (String::from("127.0.0.1:8899"), jiff::Timestamp::now())
    }
}

pub fn mask_email(email: &str) -> String {
    let email = email.trim();
    if email.is_empty() {
        return String::new();
    }
    if let Some((local, domain)) = email.split_once('@') {
        let chars: Vec<char> = local.chars().collect();
        if chars.is_empty() {
            format!("***@{domain}")
        } else if chars.len() <= 2 {
            format!("{}***@{domain}", chars[0])
        } else {
            format!("{}***{}@{domain}", chars[0], chars[chars.len() - 1])
        }
    } else {
        let mut chars = email.chars();
        if let Some(first) = chars.next() {
            format!("{first}***")
        } else {
            String::new()
        }
    }
}

pub fn build_status_response() -> StatusResponse {
    let (listen, started_at) = get_runtime_meta();
    let now_jiff = jiff::Timestamp::now();
    let uptime_secs = (now_jiff.as_second() - started_at.as_second()).max(0) as u64;

    let strategy = match crate::storage::load_pool() {
        Ok(pool) => {
            if pool.strategy.is_empty() {
                "smart".to_string()
            } else {
                pool.strategy
            }
        }
        Err(_) => "smart".to_string(),
    };

    let memory_rss_bytes = crate::daemon::runtime::process_rss_bytes();

    let in_flight_map = crate::observability::all_in_flight_generations();
    let in_flight_requests: i64 = in_flight_map.values().sum();

    let snap = crate::observability::snapshot();
    let total_requests = snap.generation_requests;

    let (latency, qps) = crate::dashboard::telemetry::latency_and_qps_snapshot(std::time::Instant::now());

    StatusResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
        status: "running".to_string(),
        listen,
        strategy,
        uptime_secs,
        memory_rss_bytes,
        in_flight_requests,
        total_requests,
        qps,
        latency,
    }
}

fn build_quota_window_dto(
    fraction_opt: Option<f64>,
    reset_time_opt: Option<std::time::SystemTime>,
    now_ts: f64,
) -> Option<QuotaWindowDto> {
    fraction_opt.map(|fraction| {
        let remaining_percent = (fraction * 1000.0).round() / 10.0;
        let reset_at_unix = reset_time_opt
            .and_then(|st| {
                st.duration_since(std::time::SystemTime::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_secs() as i64)
            })
            .unwrap_or(0);
        let reset_in_secs = if (reset_at_unix as f64) > now_ts {
            (reset_at_unix as f64 - now_ts).ceil() as u64
        } else {
            0
        };
        QuotaWindowDto {
            fraction,
            remaining_percent,
            reset_at_unix,
            reset_in_secs,
        }
    })
}

fn build_quota_window_from_state(win: Option<&crate::storage::QuotaWindow>, now_ts: f64) -> Option<QuotaWindowDto> {
    let win = win?;
    let fraction = crate::quota::parse_quota_fraction(win.fraction)?;
    let reset_time = crate::quota::parse_iso_or_timestamp(win.reset_time.as_ref()).and_then(|ts| {
        // try_from_secs_f64 + checked_add: absurd upstream values must not panic the endpoint.
        let d = std::time::Duration::try_from_secs_f64(ts).ok()?;
        std::time::SystemTime::UNIX_EPOCH.checked_add(d)
    });
    build_quota_window_dto(Some(fraction), reset_time, now_ts)
}

/// Evaluates one quota window into `(is_bottleneck, urgency_score)` where lower scores are more urgent.
/// Mirrors scheduler pace awareness: healthy (>=80%) or ahead-of-pace (>=25% with q >= r) windows are not bottlenecks.
fn evaluate_window_pressure(win: &QuotaWindowDto, r_override: Option<f64>, window_secs: f64) -> (bool, f64) {
    let q = win.fraction.clamp(0.0, 1.0);
    let r = r_override.unwrap_or_else(|| {
        if win.reset_in_secs > 0 {
            (win.reset_in_secs as f64 / window_secs).min(1.0)
        } else {
            1.0
        }
    });
    let pace = q - r;
    let is_bottleneck = q < 0.25 || (q < 0.60 && pace < 0.0) || (q < 0.70 && pace < -0.30);
    // Score partitions: [-2.00, -1.85] critical/depleted, [-1.50, -0.25] pace bottleneck, [0.25, 1.001] healthy.
    let score = if q <= 0.15 {
        -2.0 + q
    } else if is_bottleneck {
        pace.clamp(-1.0, 0.25) - 0.5 + 0.001 * (1.0 - r)
    } else {
        q + 0.001 * (1.0 - r)
    };
    (is_bottleneck, (score * 10_000.0).round() / 10_000.0)
}

fn evaluate_pool_bottleneck(
    w5: Option<&QuotaWindowDto>,
    r5_override: Option<f64>,
    tag5: &'static str,
    ww: Option<&QuotaWindowDto>,
    r7_override: Option<f64>,
    tagw: &'static str,
) -> (Option<String>, Option<f64>) {
    let mut best_bn: Option<(&'static str, f64)> = None;
    let mut best_any: Option<f64> = None;

    for (win_opt, r_ov, tag, span) in [
        (w5, r5_override, tag5, crate::config::WINDOW_5H_SECS),
        (ww, r7_override, tagw, crate::config::WINDOW_7D_SECS),
    ] {
        let Some(win) = win_opt else { continue };
        let (is_bn, score) = evaluate_window_pressure(win, r_ov, span);
        best_any = Some(best_any.map_or(score, |cur| cur.min(score)));
        if is_bn && best_bn.is_none_or(|(_, cur)| score < cur) {
            best_bn = Some((tag, score));
        }
    }

    (best_bn.map(|(t, _)| t.to_string()), best_any)
}

pub fn build_accounts_response(
    pool: &Pool,
    request_show_email: bool,
    expose_validation_url: bool,
    now_ts: f64,
) -> AccountsResponse {
    let show_email_allowed = crate::accounts::is_show_email_enabled(Some(pool));
    let show_email = show_email_allowed && request_show_email;
    let in_flight_map = crate::observability::all_in_flight_generations();
    let models_map = crate::storage::tokens::accounts_models_summary().unwrap_or_default();

    let mut accounts = Vec::with_capacity(pool.accounts.len());

    for acc in &pool.accounts {
        let cap = crate::quota::compute_capacity_state(acc, now_ts);
        let (q5_frac, qw_frac) = crate::quota::display_quota_fractions(acc.last_quota.as_ref());

        let five_hour = build_quota_window_dto(q5_frac, cap.reset5_time, now_ts);
        let weekly = build_quota_window_dto(qw_frac, cap.reset7_time, now_ts);
        let third_party_5h =
            build_quota_window_from_state(acc.last_quota.as_ref().and_then(|q| q.third_party_5h.as_ref()), now_ts);
        let third_party_weekly = build_quota_window_from_state(
            acc.last_quota.as_ref().and_then(|q| q.third_party_weekly.as_ref()),
            now_ts,
        );
        let (bottleneck_window, bottleneck_score) = evaluate_pool_bottleneck(
            five_hour.as_ref(),
            Some(cap.r5),
            "5h",
            weekly.as_ref(),
            Some(cap.r7),
            "wk",
        );
        let (bottleneck_3p_window, bottleneck_3p_score) = evaluate_pool_bottleneck(
            third_party_5h.as_ref(),
            None,
            "tp5h",
            third_party_weekly.as_ref(),
            None,
            "tpwk",
        );
        let cooldown_secs = acc
            .rate_limited_until
            .filter(|&r| r > now_ts)
            .map(|r| (r - now_ts).ceil() as u64)
            .unwrap_or(0);
        let validation_url = (expose_validation_url && acc.status == crate::storage::STATUS_VALIDATION_REQUIRED)
            .then_some(acc.validation_url.as_deref())
            .flatten()
            .filter(|u| u.starts_with("https://"))
            .map(ToString::to_string);

        let scheduler_state = if acc.status == crate::storage::STATUS_DISABLED {
            "disabled".to_string()
        } else if acc.rate_limited_until.is_some_and(|r| r > now_ts) {
            "cooling".to_string()
        } else if crate::scheduler::is_restricted(acc) {
            "restricted".to_string()
        } else if cap.is_depleted {
            "depleted".to_string()
        } else if crate::scheduler::is_reserve_capacity(&cap) {
            "reserve".to_string()
        } else {
            "active".to_string()
        };

        let storage_status = if acc.status.is_empty() {
            "active".to_string()
        } else {
            acc.status.clone()
        };

        let email_masked = mask_email(&acc.email);
        let email = if show_email { Some(acc.email.clone()) } else { None };

        let name = crate::accounts::display_account_name(Some(acc), Some(false));
        let hits = acc.hits();
        let in_flight = in_flight_map.get(&acc.id).copied().unwrap_or(0);

        let models = models_map
            .get(&acc.id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|m| AccountModelStatDto {
                model: m.model,
                requests: m.requests,
                total_tokens: m.total_tokens,
            })
            .collect();

        accounts.push(AccountDto {
            id: acc.id.clone(),
            name,
            email_masked,
            email,
            storage_status,
            scheduler_state,
            five_hour,
            weekly,
            third_party_5h,
            third_party_weekly,
            cooldown_secs,
            error_count: acc.error_count,
            last_used_at: acc.last_used_at,
            validation_url,
            hits,
            in_flight,
            is_cli_base: pool.active_account_id.as_deref() == Some(acc.id.as_str()),
            models,
            bottleneck_window,
            bottleneck_score,
            bottleneck_3p_window,
            bottleneck_3p_score,
        });
    }

    let total_accounts = accounts.len();
    let active_accounts = accounts.iter().filter(|a| a.scheduler_state == "active").count();

    AccountsResponse {
        accounts,
        total_accounts,
        active_accounts,
        show_email_allowed,
    }
}

pub fn build_forecast_response(pool: &Pool, now_ts: f64) -> ForecastResponse {
    let forecast = crate::forecast::simulate_quota_runway(pool, None, Some(now_ts));
    let burn_telemetry = forecast
        .as_ref()
        .and_then(|f| f.telemetry.clone())
        .unwrap_or_else(|| crate::forecast::get_burn_rate(pool, Some(now_ts)));

    let mut burn_rate_requests_per_hour = burn_telemetry.gens_per_hour;
    if burn_rate_requests_per_hour.is_nan() {
        burn_rate_requests_per_hour = 0.0;
    }
    let window_used = burn_telemetry.window_used;

    let (is_sustainable, runway_hours, runway_text) = match forecast.as_ref().map(|f| f.summary_verdict()) {
        Some(verdict) => (verdict.is_sustainable, verdict.runway_hours, verdict.runway_text),
        None => (false, None, "Unavailable".to_string()),
    };

    ForecastResponse {
        runway_hours,
        runway_text,
        is_sustainable,
        burn_rate_requests_per_hour,
        window_used,
    }
}

pub fn build_sse_stats_event() -> SseStatsEvent {
    let in_flight_map = crate::observability::all_in_flight_generations();
    let in_flight: i64 = in_flight_map.values().sum();

    let (_, qps) = crate::dashboard::telemetry::latency_and_qps_snapshot(std::time::Instant::now());

    let rss_bytes = crate::daemon::runtime::process_rss_bytes();
    let rss_mb = ((rss_bytes as f64 / (1024.0 * 1024.0)) * 10.0).round() / 10.0;

    SseStatsEvent { in_flight, qps, rss_mb }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenTotalsDto {
    pub total_tokens: i64,
    pub prompt_tokens: i64,
    /// Part of prompt_tokens; not added to total_tokens.
    pub cached_tokens: i64,
    pub output_tokens: i64,
    pub thinking_tokens: i64,
    pub request_count: i64,
    pub aborted_count: i64,
}

impl From<&crate::storage::tokens::TokenCounts> for TokenTotalsDto {
    fn from(c: &crate::storage::tokens::TokenCounts) -> Self {
        TokenTotalsDto {
            total_tokens: c.total(),
            prompt_tokens: c.prompt,
            cached_tokens: c.cached,
            output_tokens: c.output,
            thinking_tokens: c.thinking,
            request_count: c.requests,
            aborted_count: c.aborted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenAccountDto {
    pub account_id: String,
    pub name: String,
    #[serde(flatten)]
    pub totals: TokenTotalsDto,
    /// This account's share of the pool's total_tokens; null when the pool used nothing.
    pub pool_share: Option<f64>,
}

/// One account's usage of one model on one UTC day, so the dashboard can price it at that model's rate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenModelDto {
    /// UTC day, YYYY-MM-DD.
    pub day: String,
    pub account_id: String,
    pub model: String,
    /// Prompts over 200K tokens, billed at the long-context rate.
    pub long_context: bool,
    #[serde(flatten)]
    pub totals: TokenTotalsDto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenBucketDto {
    pub timestamp: i64,
    pub prompt_tokens: i64,
    pub cached_tokens: i64,
    pub output_tokens: i64,
    pub thinking_tokens: i64,
    pub request_count: i64,
    pub total_tokens: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokensResponse {
    pub range: String,
    /// Unix start of the first hour bucket in the range; null for "total".
    pub window_start: Option<i64>,
    pub summary: TokenTotalsDto,
    pub accounts: Vec<TokenAccountDto>,
    /// The same usage split by day, account and model; usage recorded before per-model tracking is not in it.
    pub by_model: Vec<TokenModelDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buckets: Vec<TokenBucketDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaHistoryPointDto {
    pub account_id: String,
    pub name: String,
    pub five_hour_pct: f64,
    pub weekly_pct: f64,
    pub ts: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaBurnWindowDto {
    pub account_id: String,
    /// Cumulative 5-hour quota fraction burned in the latest observed reset cycle (0.0..=1.0).
    pub five_hour_burned: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour_start_ts: Option<i64>,
    /// Cumulative weekly quota fraction burned in the latest observed reset cycle (0.0..=1.0).
    pub weekly_burned: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly_start_ts: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaHistoryResponse {
    pub hours: u64,
    pub points: Vec<QuotaHistoryPointDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub burn_windows: Vec<QuotaBurnWindowDto>,
}

fn reset_key(v: Option<&serde_json::Value>) -> String {
    match v {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn reset_changed(prev_raw: &str, prev_ts: Option<f64>, cur_raw: &str, cur_ts: Option<f64>) -> bool {
    if let (Some(a), Some(b)) = (prev_ts, cur_ts) {
        (b - a).abs() > 60.0
    } else {
        prev_raw != cur_raw
    }
}

/// Computes cumulative quota fraction burned in the latest observed 5h and 7d reset cycles per account.
/// Ignores upward jumps (resets or noise) and resets accumulation whenever the reset timestamp changes.
pub fn compute_burn_windows(records: &[crate::quota::QuotaHistoryRecord], now_unix: i64) -> Vec<QuotaBurnWindowDto> {
    let cutoff = now_unix.saturating_sub(7 * 86_400);
    let mut by_account: std::collections::BTreeMap<&str, Vec<&crate::quota::QuotaHistoryRecord>> = Default::default();
    for r in records {
        if r.ts >= cutoff {
            by_account.entry(r.account.as_str()).or_default().push(r);
        }
    }

    let mut out = Vec::with_capacity(by_account.len());
    for (account_id, mut recs) in by_account {
        recs.sort_by_key(|r| r.ts);
        let mut g5_reset_cur = String::new();
        let mut g5_reset_ts: Option<f64> = None;
        let mut g5_prev: Option<f64> = None;
        let mut g5_burned = 0.0_f64;
        let mut g5_start: Option<i64> = None;

        let mut gw_reset_cur = String::new();
        let mut gw_reset_ts: Option<f64> = None;
        let mut gw_prev: Option<f64> = None;
        let mut gw_burned = 0.0_f64;
        let mut gw_start: Option<i64> = None;

        for r in recs {
            let frac5 = r.g5.clamp(0.0, 1.0);
            let rk5 = reset_key(r.g5_reset.as_ref());
            let rts5 = r.g5_reset.as_ref().and_then(crate::quota::parse_iso_or_timestamp);
            let new_g5_cycle = if !rk5.is_empty() && !g5_reset_cur.is_empty() {
                reset_changed(&g5_reset_cur, g5_reset_ts, &rk5, rts5)
            } else if let Some(prev) = g5_prev {
                // Without reset key, a large upward jump (>5%) indicates a reset.
                frac5 > prev + 0.05
            } else {
                true
            };
            if new_g5_cycle {
                g5_reset_cur = rk5;
                g5_reset_ts = rts5;
                g5_prev = Some(frac5);
                g5_burned = (1.0 - frac5).max(0.0);
                g5_start = Some(r.ts);
            } else if let Some(prev) = g5_prev {
                if frac5 < prev {
                    g5_burned = (g5_burned + (prev - frac5)).clamp(0.0, 1.0);
                }
                g5_prev = Some(frac5);
                if g5_reset_cur.is_empty() && !rk5.is_empty() {
                    g5_reset_cur = rk5;
                    g5_reset_ts = rts5;
                }
            }

            let fracw = r.gw.clamp(0.0, 1.0);
            let rkw = reset_key(r.gw_reset.as_ref());
            let rtsw = r.gw_reset.as_ref().and_then(crate::quota::parse_iso_or_timestamp);
            let new_gw_cycle = if !rkw.is_empty() && !gw_reset_cur.is_empty() {
                reset_changed(&gw_reset_cur, gw_reset_ts, &rkw, rtsw)
            } else if let Some(prev) = gw_prev {
                fracw > prev + 0.05
            } else {
                true
            };
            if new_gw_cycle {
                gw_reset_cur = rkw;
                gw_reset_ts = rtsw;
                gw_prev = Some(fracw);
                gw_burned = (1.0 - fracw).max(0.0);
                gw_start = Some(r.ts);
            } else if let Some(prev) = gw_prev {
                if fracw < prev {
                    gw_burned = (gw_burned + (prev - fracw)).clamp(0.0, 1.0);
                }
                gw_prev = Some(fracw);
                if gw_reset_cur.is_empty() && !rkw.is_empty() {
                    gw_reset_cur = rkw;
                    gw_reset_ts = rtsw;
                }
            }
        }

        out.push(QuotaBurnWindowDto {
            account_id: account_id.to_string(),
            five_hour_burned: (g5_burned * 10_000.0).round() / 10_000.0,
            five_hour_start_ts: g5_start,
            weekly_burned: (gw_burned * 10_000.0).round() / 10_000.0,
            weekly_start_ts: gw_start,
        });
    }
    out
}

pub fn build_quota_history_response(
    pool: &Pool,
    records: &[crate::quota::QuotaHistoryRecord],
    hours: u64,
    now_unix: i64,
) -> QuotaHistoryResponse {
    const MAX_POINTS: usize = 400;
    let burn_windows = compute_burn_windows(records, now_unix);
    let cutoff = now_unix.saturating_sub((hours as i64).saturating_mul(3600));
    let mut points: Vec<QuotaHistoryPointDto> = records
        .iter()
        .filter(|r| r.ts >= cutoff)
        .map(|r| QuotaHistoryPointDto {
            account_id: r.account.clone(),
            name: crate::storage::tokens::account_label(pool, &r.account),
            five_hour_pct: (r.g5.clamp(0.0, 1.0) * 1000.0).round() / 10.0,
            weekly_pct: (r.gw.clamp(0.0, 1.0) * 1000.0).round() / 10.0,
            ts: r.ts,
        })
        .collect();
    points.sort_by_key(|p| p.ts);
    if points.len() > MAX_POINTS {
        // Thin each account evenly across the window instead of dropping the oldest points,
        // so the chart still spans the whole range.
        let mut by_account: std::collections::BTreeMap<String, Vec<QuotaHistoryPointDto>> = Default::default();
        for p in points {
            by_account.entry(p.account_id.clone()).or_default().push(p);
        }
        let cap = (MAX_POINTS / by_account.len()).max(2);
        points = by_account
            .into_values()
            .flat_map(|v| {
                let n = v.len();
                if n <= cap {
                    return v;
                }
                // Evenly spaced indices including first (0) and last (n-1).
                let keep: std::collections::BTreeSet<usize> = (0..cap).map(|i| i * (n - 1) / (cap - 1)).collect();
                v.into_iter()
                    .enumerate()
                    .filter(|(i, _)| keep.contains(i))
                    .map(|(_, p)| p)
                    .collect()
            })
            .collect();
        points.sort_by_key(|p| p.ts);
    }
    QuotaHistoryResponse {
        hours,
        points,
        burn_windows,
    }
}

pub fn build_tokens_response(
    range: crate::storage::tokens::TokenRange,
    now_unix: i64,
) -> Result<TokensResponse, crate::storage::StorageError> {
    let usage = crate::storage::tokens::usage_by_account(range, now_unix)?;
    let buckets_map = crate::storage::tokens::usage_hourly_buckets(range, now_unix)?;
    let buckets: Vec<TokenBucketDto> = buckets_map
        .into_iter()
        .map(|(ts, c)| TokenBucketDto {
            timestamp: ts,
            prompt_tokens: c.prompt,
            cached_tokens: c.cached,
            output_tokens: c.output,
            thinking_tokens: c.thinking,
            request_count: c.requests,
            total_tokens: c.total(),
        })
        .collect();
    let by_model = crate::storage::tokens::usage_by_model(range, now_unix)?
        .into_iter()
        .map(|((day, account_id, model, long_context), c)| TokenModelDto {
            day,
            account_id,
            model,
            long_context,
            totals: (&c).into(),
        })
        .collect();
    let pool = crate::storage::load_pool().unwrap_or_default();
    let summary = crate::storage::tokens::sum(&usage);
    let pool_total = summary.total();
    let mut accounts: Vec<TokenAccountDto> = usage
        .iter()
        .map(|(id, c)| TokenAccountDto {
            account_id: id.clone(),
            name: crate::storage::tokens::account_label(&pool, id),
            totals: c.into(),
            pool_share: (pool_total > 0).then(|| c.total() as f64 / pool_total as f64),
        })
        .collect();
    accounts.sort_by(|a, b| {
        b.totals
            .total_tokens
            .cmp(&a.totals.total_tokens)
            .then_with(|| a.account_id.cmp(&b.account_id))
    });
    Ok(TokensResponse {
        range: range.as_str().to_string(),
        window_start: range.start_bucket(now_unix),
        summary: (&summary).into(),
        accounts,
        by_model,
        buckets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Account, Pool, QuotaState, QuotaWindow, STATUS_DISABLED};

    #[test]
    fn test_mask_email_edge_cases() {
        assert_eq!(mask_email(""), "");
        assert_eq!(mask_email("user@gmail.com"), "u***r@gmail.com");
        assert_eq!(mask_email("a@x.com"), "a***@x.com");
        assert_eq!(mask_email("ab@x.com"), "a***@x.com");
        assert_eq!(mask_email("invalid-email"), "i***");
        assert_eq!(mask_email("äöü@example.com"), "ä***ü@example.com");
    }

    #[test]
    fn test_accounts_dto_null_quotas_and_show_email_toggle() {
        let _lock = crate::config::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let now = 1700000000.0;
        let mut pool = Pool::default();

        let acc_uninit = Account {
            id: "acc_1".to_string(),
            name: "Alice".to_string(),
            email: "alice@example.com".to_string(),
            status: "active".to_string(),
            last_quota: None,
            ..Default::default()
        };

        let acc_cooling = Account {
            id: "acc_2".to_string(),
            name: "Bob".to_string(),
            email: "bob@example.com".to_string(),
            status: "active".to_string(),
            rate_limited_until: Some(now + 60.0),
            ..Default::default()
        };

        let acc_reserve = Account {
            id: "acc_3".to_string(),
            name: "Charlie".to_string(),
            email: "charlie@example.com".to_string(),
            status: "active".to_string(),
            last_quota: Some(QuotaState {
                gemini_5h: Some(QuotaWindow {
                    fraction: Some(0.08),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };

        let acc_disabled = Account {
            id: "acc_4".to_string(),
            name: "David".to_string(),
            email: "david@example.com".to_string(),
            status: STATUS_DISABLED.to_string(),
            ..Default::default()
        };

        let acc_expired_reset = Account {
            id: "acc_5".to_string(),
            name: "Eve".to_string(),
            email: "eve@example.com".to_string(),
            status: "active".to_string(),
            last_quota: Some(QuotaState {
                gemini_5h: Some(QuotaWindow {
                    fraction: Some(0.85),
                    reset_time: Some(serde_json::json!(now - 10.0)),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };

        pool.accounts = vec![acc_uninit, acc_cooling, acc_reserve, acc_disabled, acc_expired_reset];

        // Default config (pool.show_email == None): server forbids revealing full emails even if query requests it.
        let res_gated = build_accounts_response(&pool, true, true, now);
        assert!(!res_gated.show_email_allowed);
        let val_gated = serde_json::to_value(&res_gated).expect("serialize res_gated");
        let accs_gated = val_gated
            .get("accounts")
            .and_then(|v| v.as_array())
            .expect("accounts array");
        assert!(accs_gated[0].get("email").is_none());
        assert_eq!(
            accs_gated[0].get("email_masked").and_then(|v| v.as_str()),
            Some("a***e@example.com")
        );

        // When pool enables show_email = Some(true), client toggle controls visibility.
        pool.show_email = Some(true);
        let res_no_email = build_accounts_response(&pool, false, true, now);
        assert!(res_no_email.show_email_allowed);
        let val_no_email = serde_json::to_value(&res_no_email).expect("serialize res_no_email");
        let accs_no_email = val_no_email
            .get("accounts")
            .and_then(|v| v.as_array())
            .expect("accounts array");
        assert!(accs_no_email[0].get("email").is_none());

        let res_with_email = build_accounts_response(&pool, true, true, now);
        assert!(res_with_email.show_email_allowed);
        let val_with_email = serde_json::to_value(&res_with_email).expect("serialize res_with_email");
        let accs_with_email = val_with_email
            .get("accounts")
            .and_then(|v| v.as_array())
            .expect("accounts array");
        assert_eq!(
            accs_with_email[0].get("email").and_then(|v| v.as_str()),
            Some("alice@example.com")
        );

        assert_eq!(accs_no_email[0].get("five_hour"), Some(&serde_json::Value::Null));
        assert_eq!(accs_no_email[0].get("weekly"), Some(&serde_json::Value::Null));

        let acc5_json = &accs_no_email[4];
        let reset_in_secs = acc5_json
            .get("five_hour")
            .and_then(|h| h.get("reset_in_secs"))
            .and_then(|v| v.as_u64())
            .expect("reset_in_secs must exist");
        assert_eq!(reset_in_secs, 0);

        let states: Vec<&str> = res_no_email
            .accounts
            .iter()
            .map(|a| a.scheduler_state.as_str())
            .collect();
        assert!(states.contains(&"active"));
        assert!(states.contains(&"reserve"));
        assert!(states.contains(&"cooling"));
        assert!(states.contains(&"disabled"));

        // An over-weekly-pace account above the weekly reserve floor stays "active", not "reserve".
        let mut pace_pool = Pool::default();
        pace_pool.accounts.push(Account {
            id: "acc_pace".to_string(),
            name: "Pace".to_string(),
            status: "active".to_string(),
            last_quota: Some(QuotaState {
                gemini_5h: Some(QuotaWindow {
                    fraction: Some(0.90),
                    reset_time: Some(serde_json::json!(now + 3600.0)),
                    ..Default::default()
                }),
                gemini_weekly: Some(QuotaWindow {
                    fraction: Some(0.11),
                    reset_time: Some(serde_json::json!(now + 72.0 * 3600.0)),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        });
        let pace_res = build_accounts_response(&pace_pool, false, false, now);
        assert_eq!(pace_res.accounts[0].scheduler_state, "active");
    }

    #[test]
    fn test_accounts_dto_dual_pool_cooldown_and_validation() {
        let _lock = crate::config::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let now = 1700000000.0;
        let mut pool = Pool::default();
        pool.accounts.push(Account {
            id: "acc_tp".to_string(),
            name: "Grace".to_string(),
            email: "grace@example.com".to_string(),
            status: crate::storage::STATUS_VALIDATION_REQUIRED.to_string(),
            validation_url: Some("https://accounts.google.com/verify?x=1".to_string()),
            rate_limited_until: Some(now + 42.3),
            error_count: 3,
            last_used_at: Some(1699999900),
            last_quota: Some(QuotaState {
                gemini_5h: Some(QuotaWindow {
                    fraction: Some(0.9),
                    ..Default::default()
                }),
                third_party_5h: Some(QuotaWindow {
                    fraction: Some(0.45),
                    reset_time: Some(serde_json::json!(now + 3600.0)),
                    ..Default::default()
                }),
                third_party_weekly: Some(QuotaWindow {
                    fraction: Some(0.8),
                    reset_time: Some(serde_json::json!(now + 86400.0)),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        });
        // Non-https validation_url must never be exposed.
        pool.accounts.push(Account {
            id: "acc_http".to_string(),
            name: "Heidi".to_string(),
            status: crate::storage::STATUS_VALIDATION_REQUIRED.to_string(),
            validation_url: Some("http://insecure.example.com".to_string()),
            ..Default::default()
        });

        let res = build_accounts_response(&pool, false, true, now);
        let a = &res.accounts[0];
        assert_eq!(a.cooldown_secs, 43);
        assert_eq!(a.error_count, 3);
        assert_eq!(a.last_used_at, Some(1699999900));
        assert_eq!(
            a.validation_url.as_deref(),
            Some("https://accounts.google.com/verify?x=1")
        );
        assert_eq!(a.third_party_5h.as_ref().unwrap().remaining_percent, 45.0);
        assert_eq!(a.third_party_5h.as_ref().unwrap().reset_in_secs, 3600);
        assert_eq!(a.third_party_weekly.as_ref().unwrap().remaining_percent, 80.0);
        assert!(res.accounts[1].validation_url.is_none());

        // Read-open mode (no token, no opt-out) must not leak the verification URL.
        let res_open = build_accounts_response(&pool, false, false, now);
        assert!(res_open.accounts[0].validation_url.is_none());

        // An absurd reset time must not panic; it just drops the reset.
        pool.accounts[0]
            .last_quota
            .as_mut()
            .unwrap()
            .third_party_5h
            .as_mut()
            .unwrap()
            .reset_time = Some(serde_json::json!(1e300));
        let res_huge = build_accounts_response(&pool, false, true, now);
        assert_eq!(
            res_huge.accounts[0].third_party_5h.as_ref().unwrap().remaining_percent,
            45.0
        );
    }

    #[test]
    fn test_quota_history_downsample_spans_window() {
        let _lock = crate::config::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let now = 1700000000_i64;
        let pool = Pool::default();
        let rec = |acc: &str, ts: i64| crate::quota::QuotaHistoryRecord {
            account: acc.to_string(),
            g5: 0.5,
            g5_reset: None,
            gw: 0.5,
            gw_reset: None,
            ts,
        };
        // 4 accounts x 300 points spread over 7 days.
        let records: Vec<_> = (0..4)
            .flat_map(|a| (0..300).map(move |i| rec(&format!("acc_{a}"), now - 168 * 3600 + 1 + i * 2000)))
            .collect();
        let res = build_quota_history_response(&pool, &records, 168, now);
        assert!(res.points.len() <= 400);
        for a in 0..4 {
            let id = format!("acc_{a}");
            let ts: Vec<i64> = res.points.iter().filter(|p| p.account_id == id).map(|p| p.ts).collect();
            assert_eq!(ts.first(), Some(&(now - 168 * 3600 + 1)), "oldest point kept for {id}");
            assert_eq!(
                ts.last(),
                Some(&(now - 168 * 3600 + 1 + 299 * 2000)),
                "newest point kept for {id}"
            );
        }
    }

    #[test]
    fn test_quota_history_dto_filtering_and_cap() {
        let _lock = crate::config::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let now = 1700000000_i64;
        let mut pool = Pool::default();
        pool.accounts.push(Account {
            id: "acc_1".to_string(),
            name: "Alice".to_string(),
            ..Default::default()
        });
        let records = vec![
            crate::quota::QuotaHistoryRecord {
                account: "acc_1".to_string(),
                g5: 0.9,
                g5_reset: None,
                gw: 0.8,
                gw_reset: None,
                ts: now - 30 * 3600, // outside 24h
            },
            crate::quota::QuotaHistoryRecord {
                account: "acc_1".to_string(),
                g5: 0.725,
                g5_reset: None,
                gw: 0.65,
                gw_reset: None,
                ts: now - 100,
            },
        ];
        let res = build_quota_history_response(&pool, &records, 24, now);
        assert_eq!(res.hours, 24);
        assert_eq!(res.points.len(), 1);
        assert_eq!(res.points[0].name, "Alice");
        assert_eq!(res.points[0].five_hour_pct, 72.5);
        assert_eq!(res.points[0].weekly_pct, 65.0);
    }

    #[test]
    fn test_forecast_dto_verdicts_and_nan_safety() {
        let _lock = crate::config::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let now = 1700000000.0;

        // 1. Empty pool must NOT claim Sustainable
        let empty_pool = Pool::default();
        let res_empty = build_forecast_response(&empty_pool, now);
        assert!(!res_empty.is_sustainable);
        assert_eq!(res_empty.runway_hours, None);
        assert_eq!(res_empty.runway_text, "No Accounts");
        assert_eq!(res_empty.burn_rate_requests_per_hour, 0.0);
        let json_str = serde_json::to_string(&res_empty).expect("valid JSON");
        assert!(!json_str.contains("NaN"));

        // 2. All restricted pool must NOT claim Sustainable
        let restricted_pool = Pool {
            accounts: vec![Account {
                id: "acc_1".to_string(),
                status: STATUS_DISABLED.to_string(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let res_restricted = build_forecast_response(&restricted_pool, now);
        assert!(!res_restricted.is_sustainable);
        assert_eq!(res_restricted.runway_hours, None);
        assert_eq!(res_restricted.runway_text, "All Restricted");

        // 3. Idle pool with scarce 5h quota stalls at benchmark pace (< 24h)
        let scarce_pool = Pool {
            accounts: vec![Account {
                id: "acc_1".to_string(),
                status: "active".to_string(),
                last_quota: Some(QuotaState {
                    gemini_5h: Some(QuotaWindow {
                        fraction: Some(0.15),
                        reset_time: Some(serde_json::json!(now + 4.5 * 3600.0)),
                        ..Default::default()
                    }),
                    gemini_weekly: Some(QuotaWindow {
                        fraction: Some(0.95),
                        reset_time: Some(serde_json::json!(now + 6.0 * 86400.0)),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        };
        let res_scarce = build_forecast_response(&scarce_pool, now);
        assert!(!res_scarce.is_sustainable);
        assert!(res_scarce.runway_hours.is_some());

        // 4. Multi-account healthy pool with ample quota is Sustainable
        let healthy_pool = Pool {
            accounts: (1..=3)
                .map(|i| Account {
                    id: format!("acc_{i}"),
                    status: "active".to_string(),
                    last_quota: Some(QuotaState {
                        gemini_5h: Some(QuotaWindow {
                            fraction: Some(1.0),
                            reset_time: Some(serde_json::json!(now + (i as f64) * 3600.0)),
                            ..Default::default()
                        }),
                        gemini_weekly: Some(QuotaWindow {
                            fraction: Some(1.0),
                            reset_time: Some(serde_json::json!(now + 6.0 * 86400.0)),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let res_healthy = build_forecast_response(&healthy_pool, now);
        assert!(res_healthy.is_sustainable);
        assert_eq!(res_healthy.runway_hours, None);
        assert_eq!(res_healthy.runway_text, "Sustainable");

        // 5. Pool where 5h is fine (>= 24h) but weekly quota exhausts (< 7d)
        let weekly_pinch_pool = Pool {
            accounts: (1..=3)
                .map(|i| Account {
                    id: format!("acc_{i}"),
                    status: "active".to_string(),
                    last_quota: Some(QuotaState {
                        gemini_5h: Some(QuotaWindow {
                            fraction: Some(1.0),
                            reset_time: Some(serde_json::json!(now + (i as f64) * 1800.0)),
                            ..Default::default()
                        }),
                        gemini_weekly: Some(QuotaWindow {
                            fraction: Some(0.05),
                            reset_time: Some(serde_json::json!(now + 6.5 * 86400.0)),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let res_weekly = build_forecast_response(&weekly_pinch_pool, now);
        assert!(!res_weekly.is_sustainable);
        assert!(res_weekly.runway_hours.is_some());
        assert!(
            res_weekly.runway_text.contains("(weekly)"),
            "expected weekly text, got {}",
            res_weekly.runway_text
        );
    }

    #[test]
    fn test_runtime_meta_and_status_response() {
        let _env = crate::cli::test_support::cli_test_env();

        let ts = jiff::Timestamp::from_second(1700000000).unwrap();
        set_runtime_meta("0.0.0.0:9999".to_string(), ts);
        let (listen, started) = get_runtime_meta();
        assert_eq!(listen, "0.0.0.0:9999");
        assert_eq!(started, ts);

        let status = build_status_response();
        assert_eq!(status.listen, "0.0.0.0:9999");
        assert_eq!(status.status, "running");
        assert!(!status.version.is_empty());

        let sse = build_sse_stats_event();
        assert!(sse.rss_mb >= 0.0);
    }

    #[test]
    fn accounts_response_marks_cli_base() {
        let pool = crate::storage::Pool {
            accounts: vec![
                crate::storage::Account {
                    id: "acc_1".to_string(),
                    ..Default::default()
                },
                crate::storage::Account {
                    id: "acc_2".to_string(),
                    ..Default::default()
                },
            ],
            active_account_id: Some("acc_2".to_string()),
            ..Default::default()
        };
        let resp = build_accounts_response(&pool, false, true, 0.0);
        let flags: Vec<(String, bool)> = resp.accounts.iter().map(|a| (a.id.clone(), a.is_cli_base)).collect();
        assert_eq!(flags, vec![("acc_1".to_string(), false), ("acc_2".to_string(), true)]);
    }

    #[test]
    fn test_compute_burn_windows_tracks_latest_cycle_and_resets() {
        let now = 1_750_000_000_i64;
        let records = vec![
            // Older 5h cycle for acc_1 (should be superseded when g5_reset changes)
            crate::quota::QuotaHistoryRecord {
                account: "acc_1".to_string(),
                g5: 0.60,
                g5_reset: Some(serde_json::json!(now - 10_000)),
                gw: 0.90,
                gw_reset: Some(serde_json::json!(now + 500_000)),
                ts: now - 15_000,
            },
            // New 5h cycle starts at 0.95 (already 5% burned), same weekly cycle drops 0.90 -> 0.85
            crate::quota::QuotaHistoryRecord {
                account: "acc_1".to_string(),
                g5: 0.95,
                g5_reset: Some(serde_json::json!(now + 10_000)),
                gw: 0.85,
                gw_reset: Some(serde_json::json!(now + 500_000)),
                ts: now - 3_600,
            },
            // Further burn in same 5h & weekly cycle: g5 0.95 -> 0.80 (+0.15 = 0.20 total), gw 0.85 -> 0.82 (+0.03 = 0.18 total)
            crate::quota::QuotaHistoryRecord {
                account: "acc_1".to_string(),
                g5: 0.80,
                g5_reset: Some(serde_json::json!(now + 10_000)),
                gw: 0.82,
                gw_reset: Some(serde_json::json!(now + 500_000)),
                ts: now - 600,
            },
        ];
        let wins = compute_burn_windows(&records, now);
        assert_eq!(wins.len(), 1);
        let w = &wins[0];
        assert_eq!(w.account_id, "acc_1");
        assert!((w.five_hour_burned - 0.20).abs() < 1e-4, "g5={}", w.five_hour_burned);
        assert_eq!(w.five_hour_start_ts, Some(now - 3_600));
        assert!((w.weekly_burned - 0.18).abs() < 1e-4, "gw={}", w.weekly_burned);
        assert_eq!(w.weekly_start_ts, Some(now - 15_000));
    }

    #[test]
    fn test_compute_burn_windows_tolerates_reset_time_jitter() {
        let now = 1_750_000_000_i64;
        let records = vec![
            crate::quota::QuotaHistoryRecord {
                account: "acc_1".to_string(),
                g5: 0.90,
                g5_reset: Some(serde_json::json!("2025-06-15T10:00:00Z")),
                gw: 0.95,
                gw_reset: Some(serde_json::json!("2025-06-22T10:00:00.000Z")),
                ts: now - 3_600,
            },
            // 2-second jitter & different fractional formatting should NOT split the cycle.
            crate::quota::QuotaHistoryRecord {
                account: "acc_1".to_string(),
                g5: 0.80,
                g5_reset: Some(serde_json::json!("2025-06-15T10:00:02.500Z")),
                gw: 0.90,
                gw_reset: Some(serde_json::json!("2025-06-22T10:00:03Z")),
                ts: now - 1_800,
            },
            // >60s shift on 5h starts a new 5h cycle, while 15s jitter on weekly stays in same cycle.
            crate::quota::QuotaHistoryRecord {
                account: "acc_1".to_string(),
                g5: 0.96,
                g5_reset: Some(serde_json::json!("2025-06-15T15:00:00Z")),
                gw: 0.88,
                gw_reset: Some(serde_json::json!("2025-06-22T10:00:15Z")),
                ts: now - 600,
            },
        ];
        let wins = compute_burn_windows(&records, now);
        assert_eq!(wins.len(), 1);
        let w = &wins[0];
        assert!((w.five_hour_burned - 0.04).abs() < 1e-4, "g5={}", w.five_hour_burned);
        assert_eq!(w.five_hour_start_ts, Some(now - 600));
        assert!((w.weekly_burned - 0.12).abs() < 1e-4, "gw={}", w.weekly_burned);
        assert_eq!(w.weekly_start_ts, Some(now - 3_600));
    }

    #[test]
    fn test_account_bottleneck_evaluates_pace_reset_and_3p() {
        let now = 1_750_000_000.0_f64;
        let iso = |secs_ahead: i64| {
            let ts = jiff::Timestamp::from_second(now as i64 + secs_ahead).unwrap();
            serde_json::Value::String(ts.to_string())
        };

        let make_acc = |id: &str, lq: crate::storage::QuotaState| crate::storage::Account {
            id: id.to_string(),
            last_quota: Some(lq),
            ..Default::default()
        };

        // 1. Weekly at 75% with 1 day left (pace7 > 0) and 5h at 95%: healthy, no bottleneck.
        let healthy_late_week = make_acc(
            "acc_healthy",
            crate::storage::QuotaState {
                gemini_5h: Some(crate::storage::QuotaWindow {
                    fraction: Some(0.95),
                    reset_time: Some(iso(16_000)),
                    ..Default::default()
                }),
                gemini_weekly: Some(crate::storage::QuotaWindow {
                    fraction: Some(0.75),
                    reset_time: Some(iso(86_400)),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );

        // 2. 5h at 40% with 4.5h left (pace5 < 0) vs weekly at 35% with 1 day left (pace7 > 0): 5h is the real bottleneck.
        let five_h_pace_pinch = make_acc(
            "acc_5h_pinch",
            crate::storage::QuotaState {
                gemini_5h: Some(crate::storage::QuotaWindow {
                    fraction: Some(0.40),
                    reset_time: Some(iso(16_200)),
                    ..Default::default()
                }),
                gemini_weekly: Some(crate::storage::QuotaWindow {
                    fraction: Some(0.35),
                    reset_time: Some(iso(86_400)),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );

        // 3. Critically low 10% even near reset, plus 3P weekly over-pace bottleneck (55% with 6d left).
        let critical_and_3p = make_acc(
            "acc_crit_3p",
            crate::storage::QuotaState {
                gemini_5h: Some(crate::storage::QuotaWindow {
                    fraction: Some(0.10),
                    reset_time: Some(iso(900)),
                    ..Default::default()
                }),
                gemini_weekly: Some(crate::storage::QuotaWindow {
                    fraction: Some(0.85),
                    reset_time: Some(iso(400_000)),
                    ..Default::default()
                }),
                third_party_5h: Some(crate::storage::QuotaWindow {
                    fraction: Some(0.90),
                    reset_time: Some(iso(15_000)),
                    ..Default::default()
                }),
                third_party_weekly: Some(crate::storage::QuotaWindow {
                    fraction: Some(0.55),
                    reset_time: Some(iso(6 * 86_400)),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );

        let pool = Pool {
            accounts: vec![healthy_late_week, five_h_pace_pinch, critical_and_3p],
            ..Default::default()
        };
        let resp = build_accounts_response(&pool, false, false, now);
        let by_id = |id: &str| resp.accounts.iter().find(|a| a.id == id).unwrap();

        let a1 = by_id("acc_healthy");
        assert_eq!(a1.bottleneck_window, None);
        assert_eq!(a1.bottleneck_3p_window, None);

        let a2 = by_id("acc_5h_pinch");
        assert_eq!(a2.bottleneck_window.as_deref(), Some("5h"));

        let a3 = by_id("acc_crit_3p");
        assert_eq!(a3.bottleneck_window.as_deref(), Some("5h"));
        assert_eq!(a3.bottleneck_3p_window.as_deref(), Some("tpwk"));
        assert!(a3.bottleneck_score.unwrap() < a2.bottleneck_score.unwrap());
        assert!(a2.bottleneck_score.unwrap() < a1.bottleneck_score.unwrap());
    }
}
