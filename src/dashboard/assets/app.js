// agy-pool dashboard: code shared by the Pool and Traffic pages.
// A page script fills `agyPage` with hooks (start, poll, tick, accounts, audit, stats), then calls agyBoot().
const agyPage = {};
let showEmail = false;
try { showEmail = localStorage.getItem('agy_show_email') === 'true'; } catch (_) {}
let showEmailAllowed = false;
let themeMode = window.__agyThemeSaved;
let accountsData = [];
let statusData = null;
// The server replays its last 50 events on connect; keep as many so both pages see the same window.
const EVENT_CAP = 50;
let eventList = [];
let sseAbort = null;
let reconnectTimer = null;

// Dashboard auth: the token is kept per tab (session storage) and sent as a Bearer header.
const TOKEN_KEY = 'agy_dashboard_token';
let authToken = '';
try { authToken = sessionStorage.getItem(TOKEN_KEY) || ''; } catch (_) {}
let authOk = false;
let started = false;
let controlEnabled = false;

const $ = (id) => document.getElementById(id);
const callHook = (name, ...args) => { if (typeof agyPage[name] === 'function') agyPage[name](...args); };

function saveToken(t) {
  authToken = t;
  try { if (t) { sessionStorage.setItem(TOKEN_KEY, t); } else { sessionStorage.removeItem(TOKEN_KEY); } } catch (_) {}
}

// keepToken: a 429 lockout may come from someone else, so the token stays valid.
function showTokenCard(message, keepToken) {
  authOk = false;
  $('config-dialog').close();
  if (!keepToken) saveToken('');
  if (sseAbort) { sseAbort.abort(); sseAbort = null; }
  if (reconnectTimer) { clearTimeout(reconnectTimer); reconnectTimer = null; }
  $('reconnect-banner').hidden = true;
  $('token-error').textContent = message || '';
  $('token-card').hidden = false;
  $('token-input').focus();
}

async function agyFetch(url, opts = {}) {
  const headers = Object.assign({}, opts.headers);
  if (authToken) headers['Authorization'] = `Bearer ${authToken}`;
  if ((opts.method || 'GET').toUpperCase() !== 'GET') {
    headers['X-Agy-Pool-Control'] = '1';
    headers['Content-Type'] = 'application/json';
  }
  const res = await fetch(url, Object.assign({}, opts, { headers }));
  if (res.status === 401) showTokenCard('Token rejected. Enter the dashboard token again.');
  if (res.status === 429) showTokenCard('Too many wrong tokens. Wait a minute, then try again.', true);
  return res;
}

let toastTimer = null;
function showToast(message, isError) {
  const el = $('toast');
  el.textContent = message;
  el.className = isError ? 'error' : '';
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { el.hidden = true; }, isError ? 6000 : 3000);
}

// POSTs a control action; returns the parsed body on success, or null after showing the error.
async function control(path, body) {
  try {
    const res = await agyFetch(path, { method: 'POST', body: JSON.stringify(body || {}) });
    let data = null;
    try { data = await res.json(); } catch (_) {}
    if (res.ok) return data || {};
    if (res.status !== 401 && res.status !== 429) {
      showToast((data && data.error && data.error.message) || `HTTP ${res.status}`, true);
    }
  } catch (err) {
    showToast(`Request failed: ${err}`, true);
  }
  return null;
}

// Formatting
function escapeHtml(str) {
  if (str === null || str === undefined) return '';
  return String(str)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}
function formatDuration(seconds) {
  if (seconds === null || seconds === undefined || isNaN(seconds)) return '—';
  if (seconds <= 0) return 'now';
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  const mins = Math.floor((seconds % 3600) / 60);
  const secs = Math.floor(seconds % 60);
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h ${mins}m ${secs}s`;
  if (mins > 0) return `${mins}m ${secs}s`;
  return `${secs}s`;
}
function formatTime(isoStr) {
  if (!isoStr) return '—';
  const d = new Date(isoStr);
  return isNaN(d.getTime()) ? String(isoStr) : d.toTimeString().split(' ')[0];
}
function fmtDurationParts(ms) {
  const n = Number(ms);
  if (ms == null || !Number.isFinite(n)) return { val: '—', unit: '' };
  if (n < 1000) return { val: String(Math.round(n)), unit: 'ms' };
  // Round once, then pick the unit, so 59999 ms is "1m 0.0s" rather than "60.00s".
  const cs = Math.round(n / 10);
  if (cs < 6000) return { val: (cs / 100).toFixed(2), unit: 's' };
  const ds = Math.round(n / 100);
  return { val: `${Math.floor(ds / 600)}m ${((ds % 600) / 10).toFixed(1)}s`, unit: '' };
}
function fmtMs(ms) {
  const p = fmtDurationParts(ms);
  return p.unit ? `${p.val}${p.unit}` : p.val;
}
function fmtTokens(n) {
  n = Number(n) || 0;
  if (n < 1000) return String(n);
  if (n < 1e6) return (n / 1e3).toFixed(1) + 'K';
  if (n < 1e9) return (n / 1e6).toFixed(2) + 'M';
  return (n / 1e9).toFixed(2) + 'B';
}
function sanitizeId(id) {
  return String(id || '').replace(/[^a-zA-Z0-9_-]/g, '_');
}
// Quota levels: under 20% is critical, under 40% is low.
function levelClass(pct) {
  if (pct < 20) return 'bad';
  if (pct < 40) return 'low';
  return '';
}
function clampPct(p) {
  return Math.min(100, Math.max(0, Number(p) || 0));
}
function secondsUntil(deadlineMs) {
  return Math.max(0, Math.ceil((deadlineMs - Date.now()) / 1000));
}
function accountInitials(name) {
  const parts = String(name || '?').trim().split(/[\s._@+-]+/).filter(Boolean);
  if (parts.length >= 2) return (parts[0][0] + parts[1][0]).toUpperCase();
  return String(parts[0] || '?').slice(0, 2).toUpperCase();
}
function renderSparkBars(containerId) {
  const host = $(containerId);
  if (!host) return;
  const sample = eventList
    .filter((ev) => Number.isFinite(Number(ev.total_ms)) && Number(ev.total_ms) >= 0)
    .slice(0, 26)
    .reverse();
  if (sample.length === 0) {
    host.innerHTML = '<i style="height:18%;opacity:0.25"></i>';
    return;
  }
  const maxMs = Math.max(1, ...sample.map((ev) => Number(ev.total_ms)));
  host.innerHTML = sample.map((ev) => {
    const ms = Number(ev.total_ms);
    const h = Math.max(14, Math.round((ms / maxMs) * 100));
    const cls = Number(ev.status) >= 400 ? ' class="err"' : '';
    const tip = `${ev.model || 'rpc'} · ${ev.status} · ${fmtMs(ms)}`;
    return `<i${cls} style="height:${h}%" title="${escapeHtml(tip)}"></i>`;
  }).join('');
}

// Theme
const themeSwitcher = $('theme-switcher');
const themeButtons = Array.from(themeSwitcher.querySelectorAll('.theme-btn'));
const themeMedia = window.__agyThemeMedia;
function syncThemeUI() {
  const state = window.__applyAgyTheme(themeMode);
  themeMode = state.mode;
  for (const btn of themeButtons) {
    const active = btn.dataset.themeValue === themeMode;
    btn.classList.toggle('active', active);
    btn.setAttribute('aria-pressed', active ? 'true' : 'false');
  }
  const modeLabel = themeMode === 'system'
    ? `Auto (${state.effective === 'light' ? 'light' : 'dark'})`
    : (themeMode === 'light' ? 'Light' : 'Dark');
  themeSwitcher.title = `Theme: ${modeLabel}`;
}
syncThemeUI();
themeSwitcher.addEventListener('click', (e) => {
  const btn = e.target.closest('.theme-btn');
  if (!btn) return;
  themeMode = btn.dataset.themeValue || 'system';
  try { localStorage.setItem('agy_theme', themeMode); } catch (_) {}
  syncThemeUI();
});
if (themeMedia) {
  const onSystemThemeChange = () => { if (themeMode === 'system') syncThemeUI(); };
  if (themeMedia.addEventListener) themeMedia.addEventListener('change', onSystemThemeChange);
  else if (themeMedia.addListener) themeMedia.addListener(onSystemThemeChange);
}
window.addEventListener('storage', (e) => {
  // key is null when another tab clears all storage
  if (e.key === 'agy_theme' || e.key === null) {
    themeMode = e.newValue || 'system';
    syncThemeUI();
  }
});

// Gateway status: header version, footer endpoint and uptime
const versionBtn = $('version-btn');
const versionLabel = $('version-pill');
const versionBadge = $('version-update-badge');
function renderUptime() {
  if (!statusData) return;
  $('footer-uptime').textContent = `Up ${formatDuration(statusData.uptime_secs)}`;
  $('footer-requests').textContent = `${(statusData.total_requests || 0).toLocaleString()} requests served`;
}
async function fetchStatus() {
  try {
    const res = await agyFetch('/api/v1/status');
    if (!res.ok) return;
    statusData = await res.json();
    const endpoint = $('footer-endpoint');
    endpoint.textContent = `${window.location.host || statusData.listen}, ${statusData.strategy} routing`;
    if (statusData.listen) endpoint.title = `Listening on ${statusData.listen}`;
    if (!strategySelect.disabled) strategySelect.value = statusData.strategy;
    const ver = statusData.version.startsWith('v') ? statusData.version : `v${statusData.version}`;
    versionLabel.textContent = ver;
    if (!versionBtn.classList.contains('has-update')) {
      versionBtn.title = `agy-pool ${ver}. Click to check for updates.`;
    }
    renderUptime();
    renderPulse();
    callHook('status', statusData);
  } catch (err) {
    console.error('Failed to fetch status:', err);
  }
}

// Updates
const updateBanner = $('update-banner');
const updateTargetVersion = $('update-target-version');
const upgradeBtn = $('upgrade-btn');
const updateMsg = $('update-msg');
const updateDeb = $('update-deb');
const updateDebCmd = $('update-deb-cmd');
let updateDismissed = false;
$('update-dismiss-btn').addEventListener('click', () => {
  updateDismissed = true;
  updateBanner.hidden = true;
});
versionBtn.addEventListener('click', async () => {
  if (versionBtn.classList.contains('has-update')) {
    updateDismissed = false;
    updateBanner.hidden = false;
    const target = !upgradeBtn.hidden ? upgradeBtn : $('update-deb-copy');
    target.focus();
    return;
  }
  showToast('Checking for updates...');
  versionBtn.classList.add('checking');
  try {
    const result = await checkForUpdate(true);
    if (!result) showToast('Could not check for updates. Try again in a minute.', true);
    else if (!result.has_update) showToast(`agy-pool ${versionLabel.textContent} is up to date.`);
  } finally {
    versionBtn.classList.remove('checking');
  }
});
$('update-deb-copy').addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText(updateDebCmd.textContent);
    showToast('Command copied');
  } catch (_) {
    // navigator.clipboard needs HTTPS or localhost; over plain HTTP select the text instead.
    window.getSelection().selectAllChildren(updateDebCmd);
    showToast('Command selected. Press Ctrl+C to copy.');
  }
});
upgradeBtn.addEventListener('click', async () => {
  upgradeBtn.disabled = true;
  upgradeBtn.textContent = 'Upgrading...';
  updateMsg.className = 'update-msg';
  updateMsg.textContent = 'Downloading and applying the update...';
  try {
    const res = await agyFetch('/api/v1/update', { method: 'POST', body: JSON.stringify({}) });
    if (res.ok) {
      const data = await res.json().catch(() => ({}));
      const ver = (data.version || updateTargetVersion.textContent || '').replace(/^v/, '');
      upgradeBtn.textContent = 'Upgraded';
      updateMsg.className = 'update-msg success';
      let seconds = 3;
      const say = () => { updateMsg.textContent = `Upgraded to ${ver}. The gateway restarts; reloading in ${seconds}s...`; };
      say();
      const timer = setInterval(() => {
        seconds -= 1;
        if (seconds <= 0) {
          clearInterval(timer);
          window.location.reload();
        } else {
          say();
        }
      }, 1000);
    } else {
      let errMsg = `HTTP ${res.status}`;
      try { errMsg = (await res.json()).error?.message || errMsg; } catch (_) {}
      upgradeBtn.disabled = false;
      upgradeBtn.textContent = 'Retry upgrade';
      updateMsg.className = 'update-msg error';
      updateMsg.textContent = `Upgrade failed: ${errMsg}`;
    }
  } catch (err) {
    upgradeBtn.disabled = false;
    upgradeBtn.textContent = 'Retry upgrade';
    updateMsg.className = 'update-msg error';
    updateMsg.textContent = `Upgrade failed: ${err.message || err}`;
  }
});
async function checkForUpdate(force = false) {
  if (!authOk) return;
  try {
    const res = await agyFetch(force ? '/api/v1/update?refresh=true' : '/api/v1/update');
    if (!res.ok) return;
    const data = await res.json();
    if (data && data.has_update && data.latest_version) {
      const latestVer = data.latest_version.replace(/^v/, '');
      const curVer = (data.current_version || versionLabel.textContent).replace(/^v/, '');
      updateTargetVersion.textContent = latestVer;
      // A dpkg-owned binary cannot be replaced in place: show the apt command instead of the button.
      const deb = data.package_managed ? data.deb_package_name : null;
      upgradeBtn.hidden = !!data.package_managed || !controlEnabled;
      updateDeb.hidden = !data.package_managed;
      if (data.package_managed && /^https:\/\/github\.com\//.test(data.release_url || '')) {
        $('update-deb-link').href = data.release_url;
      }
      updateDebCmd.textContent = deb
        ? `curl -fLO ${data.release_url.replace('/releases/tag/', '/releases/download/')}/${deb} && sudo apt install ./${deb}`
        : 'sudo apt install ./<file>.deb';
      if (!updateDismissed) updateBanner.hidden = false;
      versionBtn.classList.add('has-update');
      versionBtn.title = `Update available: v${curVer} → v${latestVer}. Click to upgrade.`;
      versionBadge.hidden = false;
      versionBadge.textContent = `↑ v${latestVer}`;
    } else {
      if (!force) updateBanner.hidden = true;
      versionBtn.classList.remove('has-update');
      versionBtn.title = `agy-pool ${versionLabel.textContent}. Click to check for updates.`;
      versionBadge.hidden = true;
      versionBadge.textContent = '';
    }
    return data;
  } catch (err) {
    console.warn('Update check failed:', err);
  }
}

// Routing strategy
const strategySelect = $('strategy-select');
strategySelect.addEventListener('change', async () => {
  const wanted = strategySelect.value;
  strategySelect.disabled = true;
  try {
    await control('/api/v1/strategy', { strategy: wanted });
  } finally {
    strategySelect.disabled = false;
    fetchStatus();
  }
});

// Config & health drawer
const configView = $('config-view');
function renderConfig(data) {
  configView.textContent = data.config ? JSON.stringify(Object.assign({ config_path: data.config_path }, data.config), null, 2) : (data.error || '');
  const restart = data.restart_required_fields || [];
  const note = $('config-restart');
  note.hidden = restart.length === 0;
  note.textContent = `Restart the gateway to apply: ${restart.join(', ')}`;
}
let configPanelSeq = 0;
async function loadConfigPanel() {
  const seq = ++configPanelSeq;
  const list = $('diag-list');
  list.innerHTML = '<li class="faint">Running checks...</li>';
  let cfg = { error: 'Could not load the config.' };
  let items;
  try {
    const [cfgRes, diagRes] = await Promise.all([agyFetch('/api/v1/config'), agyFetch('/api/v1/diagnostics')]);
    cfg = cfgRes.ok ? await cfgRes.json() : { error: `Could not load the config (HTTP ${cfgRes.status}).` };
    if (!diagRes.ok) throw new Error(`HTTP ${diagRes.status}`);
    const d = await diagRes.json();
    items = d.checks.map(c => `<li class="diag-${escapeHtml(c.status)}"><strong>${escapeHtml(c.name)}</strong> ${escapeHtml(c.detail)}</li>`).join('');
  } catch (err) {
    items = `<li class="diag-error">Checks failed: ${escapeHtml(String(err))}</li>`;
  }
  // A later load (reload, rerun) owns the panel; a slow earlier answer must not overwrite it.
  if (seq !== configPanelSeq) return;
  renderConfig(cfg);
  list.innerHTML = items;
}
$('config-btn').addEventListener('click', () => {
  const dlg = $('config-dialog');
  if (!dlg.open) dlg.showModal();
  loadConfigPanel();
});
$('diag-rerun-btn').addEventListener('click', loadConfigPanel);
$('reload-config-btn').addEventListener('click', async (e) => {
  const btn = e.currentTarget;
  btn.disabled = true;
  const data = await control('/api/v1/config/reload', {});
  btn.disabled = false;
  if (!data) return;
  const applied = data.applied_fields.length ? data.applied_fields.join(', ') : 'nothing changed';
  const restart = data.restart_required_fields;
  showToast(restart.length
    ? `Applied: ${applied}. Restart needed for: ${restart.join(', ')}`
    : `Config reloaded (${applied}).`, restart.length > 0);
  loadConfigPanel();
  fetchStatus();
});

// Clicking the dimmed area around a modal closes it; Esc already does.
document.addEventListener('click', (e) => {
  if (e.target instanceof HTMLDialogElement && e.target.open) e.target.close();
});

// Accounts (the Pool page shows them; both pages use them for the pulse)
async function fetchAccounts() {
  try {
    const res = await agyFetch(`/api/v1/accounts?show_email=${showEmail ? 'true' : 'false'}`);
    if (!res.ok) return;
    const data = await res.json();
    const fetchedAtMs = Date.now();
    showEmailAllowed = Boolean(data.show_email_allowed);
    accountsData = (data.accounts || []).map((acc) => {
      for (const win of [acc.five_hour, acc.weekly, acc.third_party_5h, acc.third_party_weekly]) {
        if (win && win.reset_at_unix > 0) {
          win._deadlineMs = fetchedAtMs + (Number(win.reset_in_secs) || 0) * 1000;
        }
      }
      acc._cooldownDeadlineMs = Number(acc.cooldown_secs) > 0
        ? fetchedAtMs + Number(acc.cooldown_secs) * 1000
        : null;
      return acc;
    });
    renderPulse();
    callHook('accounts', data);
  } catch (err) {
    console.error('Failed to fetch accounts:', err);
  }
}

// Pool-wide quota: the average over accounts in rotation, and the soonest reset of each window.
function poolSummary(poolKind = 'gemini') {
  const k5 = poolKind === '3p' ? 'third_party_5h' : 'five_hour';
  const kw = poolKind === '3p' ? 'third_party_weekly' : 'weekly';
  const sum = { five: null, weekly: null, nextFiveMs: null, nextWeeklyMs: null, active: 0, fallback: 0, reserve: 0, cooling: 0 };
  let five = 0, fiveN = 0, wk = 0, wkN = 0;
  for (const acc of accountsData) {
    const st = acc.scheduler_state;
    if (st === 'reserve') sum.reserve += 1;
    if (st === 'cooling') sum.cooling += 1;
    if (st === 'reserve' || st === 'cooling' || st === 'depleted') sum.fallback += 1;
    if (st !== 'active') continue;
    sum.active += 1;
    const w5 = acc[k5];
    if (w5) {
      five += clampPct(w5.remaining_percent);
      fiveN += 1;
      const d = w5._deadlineMs;
      if (d !== undefined && (sum.nextFiveMs === null || d < sum.nextFiveMs)) sum.nextFiveMs = d;
    }
    const ww = acc[kw];
    if (ww) {
      wk += clampPct(ww.remaining_percent);
      wkN += 1;
      const d = ww._deadlineMs;
      if (d !== undefined && (sum.nextWeeklyMs === null || d < sum.nextWeeklyMs)) sum.nextWeeklyMs = d;
    }
  }
  if (fiveN) sum.five = five / fiveN;
  if (wkN) sum.weekly = wk / wkN;
  return sum;
}

// Generation speed counts output and thinking tokens.
// Decode mode measures streaming throughput excluding TTFT: output / (total_ms - ttfb_ms).
// E2E mode measures full model-call throughput: output / total_ms.
const SHORT_SAMPLE_MIN_TOKENS = 16;
const SHORT_SAMPLE_MIN_MS = 300;
let speedMode = 'decode';
try { if (localStorage.getItem('agy_speed_mode') === 'e2e') speedMode = 'e2e'; } catch (_) {}

function outputTokens(ev) {
  return (Number(ev.output_tokens) || 0) + (Number(ev.thinking_tokens) || 0);
}
function measureSpeed(ev, mode = speedMode) {
  const tok = outputTokens(ev);
  const totalMs = Number(ev.total_ms) || 0;
  const ttfbMs = Number(ev.ttfb_ms) || 0;
  if (tok <= 0 || totalMs <= 0) return { status: 'missing', value: null, tokens: tok, ms: 0 };
  const ms = mode === 'decode' ? Math.max(0, totalMs - ttfbMs) : totalMs;
  if (ms <= 0) return { status: 'missing', value: null, tokens: tok, ms: 0 };
  if (tok < SHORT_SAMPLE_MIN_TOKENS || ms < SHORT_SAMPLE_MIN_MS) {
    return { status: 'short', value: null, tokens: tok, ms };
  }
  return { status: 'ok', value: (tok * 1000) / ms, tokens: tok, ms };
}
function outputSpeed(ev, mode = speedMode) {
  const m = measureSpeed(ev, mode);
  return m.status === 'ok' ? m.value : 0;
}
function weightedSpeedStats(events, mode = speedMode) {
  let validTok = 0, validMs = 0, validCount = 0, shortCount = 0;
  for (const ev of events) {
    const m = measureSpeed(ev, mode);
    if (m.status === 'ok') {
      validTok += m.tokens;
      validMs += m.ms;
      validCount += 1;
    } else if (m.status === 'short') {
      shortCount += 1;
    }
  }
  return {
    speed: validMs > 0 ? (validTok * 1000) / validMs : null,
    validCount,
    shortCount,
    totalCount: events.length,
  };
}

// Provider-measured prompt cache reuse classification (strictly separates unknown from 0%).
function cacheTier(prompt, cached) {
  const p = Number(prompt);
  if (!Number.isFinite(p) || p <= 0) return { tier: 'unknown', pct: null, label: 'Unknown' };
  const c = Math.min(Math.max(0, Number(cached) || 0), p);
  const pct = (c * 100) / p;
  if (pct >= 70) return { tier: 'warm', pct, label: 'Warm' };
  if (pct >= 10) return { tier: 'partial', pct, label: 'Partial' };
  return { tier: 'cold', pct, label: 'Cold' };
}

// Local 5-minute idle Prompt Cache TTL heuristic per account (with sleep/clock-jump guard).
const CACHE_TTL_WARN_SECS = 180;
const CACHE_TTL_EXPIRE_SECS = 300;
const accountLastUsedMs = new Map();
let lastTickWallMs = Date.now();
let clockJumpInvalidatedAt = 0;

function recordAccountActivity(accountKey, tsMs) {
  if (!accountKey || !Number.isFinite(tsMs) || tsMs <= 0) return;
  const prev = accountLastUsedMs.get(accountKey) || 0;
  if (tsMs > prev) accountLastUsedMs.set(accountKey, tsMs);
}
function cacheTtlState(acc, nowMs = Date.now()) {
  if (clockJumpInvalidatedAt > 0 && nowMs - clockJumpInvalidatedAt < 5000) {
    return { state: 'unknown', idleSecs: null, remainingSecs: null };
  }
  const byId = acc && acc.id ? (accountLastUsedMs.get(acc.id) || 0) : 0;
  const byName = acc && acc.name ? (accountLastUsedMs.get(acc.name) || 0) : 0;
  const fromDto = acc && Number(acc.last_used_at) > 0 ? Number(acc.last_used_at) * 1000 : 0;
  const lastMs = Math.max(byId, byName, fromDto);
  if (lastMs <= 0 || lastMs > nowMs + 60000) {
    return { state: 'unknown', idleSecs: null, remainingSecs: null };
  }
  const idleSecs = Math.max(0, Math.floor((nowMs - lastMs) / 1000));
  const remainingSecs = Math.max(0, CACHE_TTL_EXPIRE_SECS - idleSecs);
  if (idleSecs < CACHE_TTL_WARN_SECS) return { state: 'warm', idleSecs, remainingSecs };
  if (idleSecs < CACHE_TTL_EXPIRE_SECS) return { state: 'warn', idleSecs, remainingSecs };
  return { state: 'expired', idleSecs, remainingSecs: 0 };
}

// Shared model context window limits & scheduled list prices (USD per 1M tokens).
function contextLimitFor(model) {
  const m = String(model || '').toLowerCase();
  if (!m) return null;
  if (m.includes('claude')) return 200000;
  if (m.includes('gpt-')) return 128000;
  if (m.includes('gemini')) return 1000000;
  return null;
}

const MODEL_PRICES = {
  // Gemini 4 Series (Frontier)
  'gemini-4-carbon': [{ until: '2026-12-01', in: 2, out: 10, cache: 0.1 }, { in: 4, out: 20, cache: 0.2 }],
  'gemini-4-argon': [{ until: '2026-12-01', in: 2, out: 10, cache: 0.1 }, { in: 4, out: 20, cache: 0.2 }],
  'gemini-4-neon': [{ in: 3, out: 15, cache: 0.15 }],
  'gemini-4-hydrogen': [{ in: 1.5, out: 7.5, cache: 0.075 }],
  'gemini-carbon': [{ until: '2026-12-01', in: 2, out: 10, cache: 0.1 }, { in: 4, out: 20, cache: 0.2 }],
  'gemini-argon': [{ until: '2026-12-01', in: 2, out: 10, cache: 0.1 }, { in: 4, out: 20, cache: 0.2 }],
  'gemini-neon': [{ in: 3, out: 15, cache: 0.15 }],
  'gemini-hydrogen': [{ in: 1.5, out: 7.5, cache: 0.075 }],
  // Gemini 3.x Series
  'gemini-3.8-flash': [{ until: '2027-01-01', in: 0.75, out: 3.75, cache: 0.075 }, { in: 1.5, out: 7.5, cache: 0.15 }],
  'gemini-3.7-flash': [{ until: '2027-01-01', in: 0.75, out: 3.75, cache: 0.075 }, { in: 1.5, out: 7.5, cache: 0.15 }],
  'gemini-3.6-flash': [{ until: '2027-01-01', in: 0.75, out: 3.75, cache: 0.075 }, { in: 1.5, out: 7.5, cache: 0.15 }],
  'gemini-3.5-flash-lite': [{ in: 0.3, out: 2.5, cache: 0.03 }],
  'gemini-3.5-flash': [{ in: 0.5, out: 3, cache: 0.05 }],
  'gemini-3.1-flash-lite': [{ in: 0.25, out: 1.5, cache: 0.025 }],
  'gemini-3.1-flash-image': [{ in: 0.5, out: 3, cache: 0.05 }],
  'gemini-3.1-flash': [{ in: 0.5, out: 3, cache: 0.05 }],
  'gemini-3.1-pro': [{ in: 2, out: 12, cache: 0.2, long: { in: 4, out: 18, cache: 0.4 } }],
  'gemini-3-flash': [{ in: 0.5, out: 3, cache: 0.05 }],
  'gemini-3-pro': [{ in: 2, out: 12, cache: 0.2, long: { in: 4, out: 18, cache: 0.4 } }],
  // Gemini 2.5 Series
  'gemini-2.5-pro': [{ in: 1.25, out: 10, cache: 0.125, long: { in: 2.5, out: 15, cache: 0.25 } }],
  'gemini-2.5-flash': [{ in: 0.3, out: 2.5, cache: 0.03 }],
  'gemini-2.5-flash-lite': [{ in: 0.1, out: 0.4, cache: 0.01 }],
  // Gemini 2.0 & 1.x
  'gemini-2.0-flash-lite': [{ in: 0.075, out: 0.3, cache: 0.01875 }],
  'gemini-2.0-flash-thinking': [{ in: 0.1, out: 0.4, cache: 0.025 }],
  'gemini-2.0-flash': [{ in: 0.1, out: 0.4, cache: 0.025 }],
  'gemini-2.0-pro': [{ in: 1.25, out: 5, cache: 0.125 }],
  'gemini-2.0': [{ in: 0.1, out: 0.4, cache: 0.025 }],
  'gemini-1.5-flash-8b': [{ in: 0.0375, out: 0.15, cache: 0.009375, long: { in: 0.075, out: 0.3, cache: 0.01875 } }],
  'gemini-1.5-flash': [{ in: 0.075, out: 0.3, cache: 0.01875, long: { in: 0.15, out: 0.6, cache: 0.0375 } }],
  'gemini-1.5-pro': [{ in: 1.25, out: 5, cache: 0.3125, long: { in: 2.5, out: 10, cache: 0.625 } }],
  'gemini-1.0-pro': [{ in: 0.5, out: 1.5, cache: 0.125 }],
  'gemini-flash-lite': [{ in: 0.1, out: 0.4, cache: 0.01 }],
  'gemini-flash': [{ in: 0.3, out: 2.5, cache: 0.03 }],
  'gemini-pro': [{ in: 1.25, out: 5, cache: 0.125 }],
  'text-embedding-004': [{ in: 0.04, out: 0, cache: 0.01 }],
  'gemini-embedding': [{ in: 0.04, out: 0, cache: 0.01 }],
  // Anthropic Claude 5.x / 4.x / 3.x
  'claude-fable-5-2': [{ in: 8, out: 40, cache: 0.2 }],
  'claude-opus-5-5': [{ in: 4, out: 20, cache: 0.2 }],
  'claude-sonnet-5-5': [{ in: 2, out: 10, cache: 0.1 }],
  'claude-haiku-5-5': [{ in: 0.1, out: 0.5, cache: 0.01, long: { in: 0.5, out: 2.5, cache: 0.05 } }],
  'claude-opus-4-6': [{ in: 5, out: 25, cache: 0.5, long: { in: 10, out: 37.5, cache: 1 } }],
  'claude-sonnet-4-6': [{ in: 3, out: 15, cache: 0.3 }],
  'claude-opus-4-5': [{ in: 5, out: 25, cache: 0.5 }],
  'claude-sonnet-4-5': [{ in: 3, out: 15, cache: 0.3, long: { in: 6, out: 22.5, cache: 0.6 } }],
  'claude-haiku-4-5': [{ in: 1, out: 5, cache: 0.1 }],
  'claude-opus-4-1': [{ in: 15, out: 75, cache: 1.5 }],
  'claude-opus-4': [{ in: 15, out: 75, cache: 1.5 }],
  'claude-sonnet-4': [{ in: 3, out: 15, cache: 0.3, long: { in: 6, out: 22.5, cache: 0.6 } }],
  'claude-3-7-sonnet': [{ in: 3, out: 15, cache: 0.3 }],
  'claude-3-5-sonnet': [{ in: 3, out: 15, cache: 0.3 }],
  'claude-3-5-haiku': [{ in: 0.8, out: 4, cache: 0.08 }],
  'claude-3-opus': [{ in: 15, out: 75, cache: 1.5 }],
  'claude-3-sonnet': [{ in: 3, out: 15, cache: 0.3 }],
  'claude-3-haiku': [{ in: 0.25, out: 1.25, cache: 0.03 }],
  // OpenAI / Partner MaaS
  'gpt-oss-120b': [{ in: 0.09, out: 0.36, cache: 0.09 }],
};

function priceFor(model, timestamp, promptTokens) {
  let m = String(model || '').toLowerCase();
  if (m.startsWith('models/')) m = m.slice(7);
  const key = Object.keys(MODEL_PRICES).filter((k) => m.startsWith(k)).sort((a, b) => b.length - a.length)[0];
  if (!key) return null;
  const at = new Date(timestamp || Date.now());
  const day = (isNaN(at) ? new Date() : at).toISOString().slice(0, 10);
  const rate = MODEL_PRICES[key].find((r) => !r.until || day < r.until) || MODEL_PRICES[key][MODEL_PRICES[key].length - 1];
  return promptTokens > 200000 && rate.long ? rate.long : rate;
}
function costOf(ev) {
  const prompt = Number(ev.tokens) || 0;
  const cached = Math.min(Number(ev.cached_tokens) || 0, prompt);
  const rate = priceFor(ev.model, ev.timestamp, prompt);
  if (!rate) return null;
  return {
    rate,
    cost: ((prompt - cached) * rate.in + cached * rate.cache + outputTokens(ev) * rate.out) / 1e6,
    saved: (cached * (rate.in - rate.cache)) / 1e6,
  };
}
function priceUsage(data) {
  const accounts = new Map();
  const unknown = new Set();
  const total = { cost: 0, saved: 0 };
  let pricedTokens = 0;
  let trackedTokens = 0;
  for (const r of (data && data.by_model) || []) {
    const tokens = Number(r.total_tokens) || 0;
    trackedTokens += tokens;
    const prompt = Number(r.prompt_tokens) || 0;
    const rate = priceFor(r.model, r.day, r.long_context ? Infinity : 0);
    if (!rate) {
      if (tokens > 0) unknown.add(r.model || '(no model)');
      continue;
    }
    const cached = Math.min(Number(r.cached_tokens) || 0, prompt);
    const out = (Number(r.output_tokens) || 0) + (Number(r.thinking_tokens) || 0);
    const cost = ((prompt - cached) * rate.in + cached * rate.cache + out * rate.out) / 1e6;
    const saved = (cached * (rate.in - rate.cache)) / 1e6;
    const a = accounts.get(r.account_id) || { cost: 0, saved: 0 };
    a.cost += cost;
    a.saved += saved;
    accounts.set(r.account_id, a);
    total.cost += cost;
    total.saved += saved;
    pricedTokens += tokens;
  }
  const all = Number(((data && data.summary) || {}).total_tokens) || 0;
  return { accounts, total, unknown, untracked: Math.max(0, all - trackedTokens), unpricedKnown: trackedTokens - pricedTokens };
}

// Multi-currency with customizable FX rates.
const CURRENCIES = {
  USD: { symbol: '$', rate: 1, decimals: 2 },
  CNY: { symbol: '¥', rate: 7.24, decimals: 2 },
  EUR: { symbol: '€', rate: 0.92, decimals: 2 },
  JPY: { symbol: '¥', rate: 152, decimals: 0 },
  GBP: { symbol: '£', rate: 0.79, decimals: 2 },
  HKD: { symbol: 'HK$', rate: 7.78, decimals: 2 },
  TWD: { symbol: 'NT$', rate: 32.5, decimals: 0 },
  KRW: { symbol: '₩', rate: 1380, decimals: 0 },
  CAD: { symbol: 'C$', rate: 1.38, decimals: 2 },
  AUD: { symbol: 'A$', rate: 1.53, decimals: 2 },
};
let currency = 'USD';
let customFxRates = {};
try { const c = (localStorage.getItem('agy_currency') || '').toUpperCase(); if (CURRENCIES[c]) currency = c; } catch (_) {}
try { const fx = JSON.parse(localStorage.getItem('agy_custom_fx') || '{}'); if (fx && typeof fx === 'object') customFxRates = fx; } catch (_) {}

function fxRateFor(code = currency) {
  const c = String(code || 'USD').toUpperCase();
  if (c === 'USD') return 1;
  const custom = Number(customFxRates[c]);
  if (Number.isFinite(custom) && custom > 0) return custom;
  return (CURRENCIES[c] && CURRENCIES[c].rate) || 1;
}
function fmtMoney(usd, code = currency) {
  const n = Number(usd);
  if (!Number.isFinite(n)) return '—';
  const c = String(code || 'USD').toUpperCase();
  const meta = CURRENCIES[c] || CURRENCIES.USD;
  const v = n * fxRateFor(c);
  const dec = meta.decimals === 0 ? 0 : (v > 0 && v < 0.01 ? 4 : meta.decimals);
  return meta.symbol + v.toFixed(dec);
}
function setCurrency(code) {
  const c = String(code || 'USD').toUpperCase();
  if (!CURRENCIES[c]) return;
  currency = c;
  try { localStorage.setItem('agy_currency', currency); } catch (_) {}
  syncCurrencyUI();
  callHook('currency', currency);
}
function promptCustomFx() {
  if (currency === 'USD') {
    showToast(t('fx_usd_fixed'));
    return;
  }
  const curRate = fxRateFor(currency);
  const input = prompt(t('fx_prompt', { code: currency, rate: curRate }), String(curRate));
  if (input === null) return;
  const trimmed = input.trim();
  if (trimmed === '' || trimmed === '0') {
    delete customFxRates[currency];
  } else {
    const val = Number(trimmed);
    if (!Number.isFinite(val) || val <= 0) {
      showToast(t('fx_invalid'), true);
      return;
    }
    customFxRates[currency] = val;
  }
  try { localStorage.setItem('agy_custom_fx', JSON.stringify(customFxRates)); } catch (_) {}
  syncCurrencyUI();
  callHook('currency', currency);
}
function syncCurrencyUI() {
  document.querySelectorAll('select[data-currency-select]').forEach((sel) => {
    sel.value = currency;
    sel.title = currency === 'USD' ? 'USD (1.00)' : `1 USD = ${fxRateFor(currency)} ${currency}`;
  });
  document.querySelectorAll('button[data-currency]').forEach((b) => {
    const on = String(b.dataset.currency || '').toUpperCase() === currency;
    b.classList.toggle('active', on);
    b.setAttribute('aria-pressed', on ? 'true' : 'false');
  });
}

// Passive Est. API-Eqv Cap helper (costUsd / burnedFrac, confidence tiered at 1% and 5%).
function estimateQuotaCap(costUsd, burnedFrac) {
  if (!Number.isFinite(costUsd) || costUsd <= 0 || !Number.isFinite(burnedFrac) || burnedFrac < 0.01) {
    return { capUsd: null, confidence: 'none', burnedPct: Number.isFinite(burnedFrac) ? burnedFrac * 100 : 0 };
  }
  return {
    capUsd: costUsd / burnedFrac,
    confidence: burnedFrac >= 0.05 ? 'current' : 'preliminary',
    burnedPct: burnedFrac * 100,
  };
}

// Safe export helpers (formula-injection neutralization for CSV, cell escaping for Markdown).
function csvSafeCell(v) {
  if (v === null || v === undefined) return '';
  let s = String(v).replace(/\r\n/g, '\n').replace(/\r/g, '\n');
  const trimmed = s.replace(/^[\s]+/, '');
  if (trimmed && /^[=+\-@]/.test(trimmed)) {
    s = "'" + s;
  }
  if (/[",\n]/.test(s)) {
    return '"' + s.replace(/"/g, '""') + '"';
  }
  return s;
}
function mdSafeCell(v) {
  if (v === null || v === undefined) return '—';
  return String(v).replace(/\|/g, '\\|').replace(/\r?\n/g, ' ');
}
function downloadTextFile(filename, content, mime = 'text/plain;charset=utf-8') {
  const blob = new Blob([content], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

// Lightweight i18n (EN / 中文)
const I18N = {
  en: {
    nav_pool: 'Pool',
    nav_traffic: 'Traffic',
    config_health: 'Config & health',
    pool_gemini_title: 'Gemini quota pool',
    pool_3p_title: 'Claude & GPT (3P) quota pool',
    quota_5h: '5-Hour Quota',
    quota_weekly: 'Weekly Quota',
    routable_pool: 'Routable Account Pool',
    runway_title: 'Runway at Current Pace',
    throughput_title: 'Gateway Throughput',
    quota_hist_title: 'Quota burn history (Gemini)',
    show_full_emails: 'Show full emails',
    refresh_all: 'Refresh all quotas',
    clear_errors: 'Clear errors',
    clear_errors_title: 'Reset error count to 0',
    errors_cleared: 'Error counts cleared.',
    sort_default: 'Default order',
    sort_bottleneck: 'Bottleneck first',
    col_account: 'Account',
    col_state: 'State',
    col_5h: '5-hour quota',
    col_weekly: 'Weekly quota',
    col_requests: 'Requests',
    col_inflight: 'In flight',
    col_actions: 'Actions',
    est_cap_label: 'Est. API-Eqv Cap',
    est_cap_prelim: 'Preliminary (<5%)',
    est_cap_current: 'Current Cycle',
    est_cap_none: 'Need ≥1% burn',
    est_cap_gemini_only: 'Gemini only',
    est_cap_rem: 'Est. remaining',
    ttl_warm: 'Cache hot',
    ttl_warn: 'TTL expiring',
    ttl_expired: 'TTL cold',
    bottleneck_tag: 'Bottleneck',
    req_title: 'Requests',
    tab_recent: 'Recent',
    tab_by_model: 'By model',
    gen_only: 'Generations only',
    pause: 'Pause',
    resume: 'Resume',
    clear: 'Clear',
    tok_usage_title: 'Token usage',
    by_account: 'By account',
    by_model: 'By model',
    speed_decode: 'Decode',
    speed_e2e: 'E2E',
    short_sample: 'short',
    filter_all: 'All',
    filter_slow_ttft: 'Slow TTFT ≥5s',
    filter_cache_miss: 'Cache Miss',
    filter_high_ctx: 'High Context',
    filter_high_cost: 'High Cost ≥$0.25',
    roi_label: 'Plan ROI Ref',
    roi_off: 'Off',
    roi_custom: 'Custom…',
    roi_edit: 'Edit',
    roi_note: 'API-equivalent reference ratio, not actual billing.',
    fx_usd_fixed: 'USD is the base currency (1.0). Switch currency first to set a custom FX rate.',
    fx_prompt: 'Custom FX rate for {code} per 1 USD (current: {rate}; leave blank to reset):',
    fx_invalid: 'FX rate must be a positive number.',
    exported: 'Exported {name}',
  },
  zh: {
    nav_pool: '账号池',
    nav_traffic: '流量监控',
    config_health: '配置与健康',
    pool_gemini_title: 'Gemini 配额池',
    pool_3p_title: 'Claude & GPT (3P) 配额池',
    quota_5h: '5 小时配额',
    quota_weekly: '周配额',
    routable_pool: '可路由账号池',
    runway_title: '当前速率续航',
    throughput_title: '网关吞吐',
    quota_hist_title: '配额消耗曲线 (Gemini)',
    show_full_emails: '显示完整邮箱',
    refresh_all: '刷新全部配额',
    clear_errors: '清空报错',
    clear_errors_title: '将该账号报错计数清零',
    errors_cleared: '已清空报错计数。',
    sort_default: '默认顺序',
    sort_bottleneck: '瓶颈窗口优先',
    col_account: '账号',
    col_state: '状态',
    col_5h: '5 小时配额',
    col_weekly: '周配额',
    col_requests: '请求数',
    col_inflight: '进行中',
    col_actions: '操作',
    est_cap_label: '等效 API 上限',
    est_cap_prelim: '初步估算 (<5%)',
    est_cap_current: '当前周期',
    est_cap_none: '需 ≥1% 消耗',
    est_cap_gemini_only: '仅 Gemini',
    est_cap_rem: '剩余等效',
    ttl_warm: '缓存热窗',
    ttl_warn: '即将过期',
    ttl_expired: '缓存已冷',
    bottleneck_tag: '瓶颈',
    req_title: '请求流',
    tab_recent: '最近请求',
    tab_by_model: '按模型',
    gen_only: '仅生成请求',
    pause: '暂停',
    resume: '继续',
    clear: '清空',
    tok_usage_title: 'Token 用量与价值',
    by_account: '按账号',
    by_model: '按模型',
    speed_decode: 'Decode 解码',
    speed_e2e: 'E2E 端到端',
    short_sample: '短样本',
    filter_all: '全部',
    filter_slow_ttft: '慢首字 ≥5s',
    filter_cache_miss: '缓存未命中',
    filter_high_ctx: '高上下文',
    filter_high_cost: '高成本 ≥$0.25',
    roi_label: '订阅 ROI 参考',
    roi_off: '关闭',
    roi_custom: '自定义…',
    roi_edit: '修改',
    roi_note: '仅为 API 等效参考倍率，非实际账单。',
    fx_usd_fixed: 'USD 为基准币种 (1.0)，请先切换其他币种再自定义汇率。',
    fx_prompt: '设置 1 USD 对应 {code} 汇率（当前 {rate}，留空恢复默认）：',
    fx_invalid: '汇率必须为正数。',
    exported: '已导出 {name}',
  },
};

let uiLang = 'en';
let savedLang = null;
try { savedLang = localStorage.getItem('agy_lang'); } catch (_) {}
if (savedLang === 'zh' || savedLang === 'en') {
  uiLang = savedLang;
} else if (typeof navigator !== 'undefined' && /^zh/i.test(navigator.language || '')) {
  uiLang = 'zh';
}

function t(key, params) {
  const dict = I18N[uiLang] || I18N.en;
  let str = dict[key] !== undefined ? dict[key] : (I18N.en[key] || key);
  if (params) {
    for (const [k, v] of Object.entries(params)) {
      str = str.replace(new RegExp(`\\{${k}\\}`, 'g'), () => String(v));
    }
  }
  return str;
}
function applyI18n() {
  document.documentElement.lang = uiLang === 'zh' ? 'zh-CN' : 'en';
  document.querySelectorAll('[data-i18n]').forEach((el) => {
    const key = el.dataset.i18n;
    if (key) el.textContent = t(key);
  });
  const langBtn = $('lang-btn');
  if (langBtn) {
    langBtn.textContent = uiLang === 'zh' ? 'EN' : '中文';
    langBtn.title = uiLang === 'zh' ? 'Switch to English' : '切换为中文';
  }
}
const langBtnEl = $('lang-btn');
if (langBtnEl) {
  langBtnEl.addEventListener('click', () => {
    uiLang = uiLang === 'zh' ? 'en' : 'zh';
    try { localStorage.setItem('agy_lang', uiLang); } catch (_) {}
    applyI18n();
    renderPulse();
    callHook('lang', uiLang);
  });
}
applyI18n();

// Live pulse over the last 20 requests: weighted speed (ratio of sums) and prompt-cache hit rate.
function pulseStats() {
  const recent = eventList.slice(0, 20);
  const sp = weightedSpeedStats(recent, speedMode);
  let prompt = 0, cached = 0, thinking = 0, out = 0;
  for (const ev of recent) {
    const p = Number(ev.tokens) || 0;
    prompt += p;
    cached += Math.min(Number(ev.cached_tokens) || 0, p);
    thinking += Number(ev.thinking_tokens) || 0;
    out += Number(ev.output_tokens) || 0;
  }
  return {
    count: recent.length,
    speed: sp.speed,
    speedValid: sp.validCount,
    speedShort: sp.shortCount,
    cacheRate: prompt > 0 ? (cached * 100) / prompt : null,
    cached,
    thinkingShare: out + thinking > 0 ? (thinking * 100) / (out + thinking) : null,
  };
}
function renderPulse() {
  const p = pulseStats();
  const modeTag = speedMode === 'decode' ? 'D' : 'E';
  $('pulse-speed').textContent = p.speed === null ? '— tok/s' : `${p.speed.toFixed(1)} tok/s`;
  $('pulse-speed').title = speedMode === 'decode' ? 'Weighted Decode speed (excl. TTFT)' : 'Weighted E2E model-call speed';
  $('pulse-cache').textContent = p.cacheRate === null ? '— cache' : `${p.cacheRate.toFixed(1)}% cache`;
  const pool = poolSummary();
  $('pop-quota').textContent = pool.five === null ? '—' : `${pool.five.toFixed(1)}%`;
  $('pop-reset').textContent = pool.nextFiveMs === null ? '—' : formatDuration(secondsUntil(pool.nextFiveMs));
  $('pop-speed').textContent = p.speed === null
    ? (p.speedShort > 0 ? `${t('short_sample')} (${p.speedShort})` : '—')
    : `${p.speed.toFixed(1)} tok/s (${modeTag} · ${p.speedValid}/${p.count})`;
  $('pop-thinking').textContent = p.thinkingShare === null ? '—' : `${p.thinkingShare.toFixed(0)}%`;
  const lat = statusData && statusData.latency;
  $('pop-ttft').textContent = lat ? `${fmtMs(lat.ttfb_p50_ms)} / ${fmtMs(lat.ttfb_p95_ms)}` : '—';
  $('pop-total').textContent = lat ? `${fmtMs(lat.total_p50_ms)} / ${fmtMs(lat.total_p95_ms)}` : '—';
  $('pop-cache').textContent = p.cacheRate === null ? '—' : `${p.cacheRate.toFixed(1)}%`;
  $('pop-cached').textContent = fmtTokens(p.cached);
  const low = accountsData.filter(a => a.scheduler_state === 'active' && a.five_hour && a.five_hour.remaining_percent <= 15);
  const alertBox = $('pop-alert');
  alertBox.hidden = low.length === 0;
  alertBox.textContent = low.length === 1
    ? `${low[0].name} is below 15% of its 5-hour quota.`
    : `${low.length} accounts are below 15% of their 5-hour quota.`;
  $('pop-sample').textContent = p.count
    ? `${speedMode === 'decode' ? 'Decode' : 'E2E'} · ${p.speedValid}/${p.count} valid samples`
    : 'No requests yet.';
}

// Live event stream
const reconnectBanner = $('reconnect-banner');
const connDot = $('conn-dot');
function setConn(state, text) {
  connDot.className = `dot ${state}`;
  $('conn').title = text;
  $('conn-text').textContent = text;
}
function handleAuditEvent(data) {
  try {
    const ev = JSON.parse(data);
    const isDup = eventList.some(
      (item) => (ev.id && item.id === ev.id && item.timestamp === ev.timestamp)
        || (!ev.id && item.timestamp === ev.timestamp && item.account === ev.account && item.model === ev.model)
    );
    if (isDup) return;
    eventList.unshift(ev);
    if (eventList.length > EVENT_CAP) eventList.pop();
    if (ev.status < 400 && ev.account) {
      const tsMs = ev.timestamp ? Date.parse(ev.timestamp) : Date.now();
      recordAccountActivity(ev.account, Number.isFinite(tsMs) ? tsMs : Date.now());
    }
    renderPulse();
    callHook('audit', ev);
  } catch (err) {
    console.error('Failed to parse SSE audit event:', err);
  }
}
function handleStatsEvent(data) {
  try {
    const stats = JSON.parse(data);
    if (stats) callHook('stats', stats);
  } catch (err) {
    console.error('Failed to parse SSE stats event:', err);
  }
}
function scheduleReconnect() {
  setConn('down', 'Reconnecting');
  reconnectBanner.hidden = false;
  if (!reconnectTimer) {
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      connectSSE();
    }, 3000);
  }
}
// EventSource cannot send an Authorization header, so the event stream is read through fetch.
async function connectSSE() {
  if (!authOk) return;
  if (sseAbort) sseAbort.abort();
  const ctrl = new AbortController();
  sseAbort = ctrl;
  setConn('wait', 'Connecting');
  try {
    const res = await agyFetch('/api/v1/events', { signal: ctrl.signal });
    if (!res.ok || !res.body) throw new Error(`HTTP ${res.status}`);
    setConn('live', 'Live');
    reconnectBanner.hidden = true;
    if (reconnectTimer) { clearTimeout(reconnectTimer); reconnectTimer = null; }
    // The server replays recent events on connect; start from its copy.
    eventList = [];
    callHook('reset');
    const reader = res.body.getReader();
    const decoder = new TextDecoder();
    let buf = '';
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += decoder.decode(value, { stream: true });
      let idx;
      while ((idx = buf.indexOf('\n\n')) >= 0) {
        const block = buf.slice(0, idx);
        buf = buf.slice(idx + 2);
        let event = 'message';
        const data = [];
        for (const line of block.split('\n')) {
          if (line.startsWith('event:')) event = line.slice(6).trim();
          else if (line.startsWith('data:')) data.push(line.slice(5).replace(/^ /, ''));
        }
        if (event === 'audit') handleAuditEvent(data.join('\n'));
        else if (event === 'stats') handleStatsEvent(data.join('\n'));
      }
    }
  } catch (err) {
    if (!ctrl.signal.aborted) console.error('SSE stream error:', err);
  }
  // Stop when replaced, aborted, or waiting for a token; otherwise the stream dropped.
  if (ctrl.signal.aborted || sseAbort !== ctrl || !authOk) return;
  scheduleReconnect();
}

// Startup
$('token-form').addEventListener('submit', (e) => {
  e.preventDefault();
  saveToken($('token-input').value.trim());
  checkAuthAndStart();
});
let authTimer = null;
async function checkAuthAndStart() {
  if (authTimer) { clearTimeout(authTimer); authTimer = null; }
  let s;
  try {
    const res = await fetch('/api/v1/auth/status', { headers: authToken ? { Authorization: `Bearer ${authToken}` } : {} });
    if (res.status === 429) { showTokenCard('Too many wrong tokens. Wait a minute, then try again.', true); return; }
    if (res.status >= 500) throw new Error(`HTTP ${res.status}`);
    if (!res.ok) { showTokenCard(`The dashboard refused the request (HTTP ${res.status}).`); return; }
    s = await res.json();
  } catch (err) {
    console.error('Auth check failed:', err);
    authTimer = setTimeout(checkAuthAndStart, 3000);
    return;
  }
  if (!s.authenticated) {
    showTokenCard(authToken ? 'Token rejected.' : '');
    return;
  }
  $('token-card').hidden = true;
  $('token-input').value = '';
  authOk = true;
  controlEnabled = Boolean(s.control_enabled);
  strategySelect.hidden = !controlEnabled;
  $('config-btn').hidden = !controlEnabled;
  upgradeBtn.hidden = !controlEnabled;
  start();
}
function start() {
  Promise.all([fetchStatus(), fetchAccounts(), checkForUpdate()]).catch(console.error);
  callHook('start');
  connectSSE();
  if (started) return;
  started = true;
  let lastResumeFetch = 0;
  function refreshOnResume() {
    if (!authOk || document.hidden) return;
    const now = Date.now();
    if (now - lastResumeFetch < 2000) return;
    lastResumeFetch = now;
    fetchStatus();
    fetchAccounts();
    callHook('poll');
    if (connDot.classList.contains('down')) connectSSE();
  }
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) refreshOnResume();
  });
  window.addEventListener('pageshow', (e) => {
    if (e.persisted) refreshOnResume();
  });
  setInterval(() => {
    if (!authOk || document.hidden) return;
    fetchStatus();
    fetchAccounts();
    callHook('poll');
  }, 5000);
  // 1s local tick: countdowns and uptime move without refetching.
  setInterval(() => {
    const nowWall = Date.now();
    const gapMs = nowWall - lastTickWallMs;
    if (gapMs >= 90000 || gapMs < -5000) {
      clockJumpInvalidatedAt = nowWall;
    }
    lastTickWallMs = nowWall;
    if (statusData && statusData.uptime_secs !== undefined) {
      statusData.uptime_secs += 1;
      renderUptime();
    }
    $('pop-reset').textContent = (() => {
      const next = poolSummary().nextFiveMs;
      return next === null ? '—' : formatDuration(secondsUntil(next));
    })();
    callHook('tick');
  }, 1000);
  setInterval(() => {
    if (authOk) checkForUpdate();
  }, 15 * 60 * 1000);
}
function agyBoot() {
  checkAuthAndStart();
}
