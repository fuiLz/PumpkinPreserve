const $ = (id) => document.getElementById(id);
const qv = (id) => ($(id).value || '').trim();
let msptHistory = [];
let curDir = '';
let curEditFile = '';
let ws = null;
let wsReconnectTimer = null;
let wsRetryDelay = 2000;
let wsStatusKey = 'status_running';
let metricsTimer = null;

const I18N = {
  en: {
    page_title: 'PumpkinPreserve Management Panel',
    login_title: 'PumpkinPreserve Panel',
    login_hint: 'Enter the access token from the startup logs or your custom password.',
    login_placeholder: 'Paste token or enter password',
    login_btn: 'Sign In',
    brand: 'PumpkinPreserve Panel',
    status_running: 'Running',
    status_err: 'Connection error, reconnecting...',
    status_disconnected: 'Disconnected, reconnecting...',
    logout_btn: 'Sign Out',
    subserver_banner: 'Proxy sub-server mode (networking.proxy.enabled = true) is active. Running the embedded panel on sub-servers is not recommended; you can disable it under Settings & Rules.',
    tab_dashboard: 'Dashboard',
    tab_console: 'Live Console',
    tab_players: 'Players & Access',
    tab_settings: 'Settings & Rules',
    tab_files: 'Files & Plugins',
    tab_backups: 'Backups & Tasks',
    metric_mspt: 'MSPT (Avg / P95 / P99)',
    metric_players: 'Online Players',
    metric_uptime: 'Uptime',
    chart_title: 'TPS / MSPT History',
    sys_actions_title: 'System Resources & Quick Actions',
    label_cpu: 'CPU',
    label_mem: 'Memory',
    label_disk: 'Disk',
    btn_save: 'Save World',
    btn_restart: 'Restart',
    btn_stop: 'Stop Server',
    console_placeholder: 'Enter a server command (e.g. say Hello or list) and press Enter',
    btn_send: 'Send',
    online_players_title: 'Online Players',
    btn_refresh: 'Refresh',
    quick_player_title: 'Whitelist / OP / Moderation',
    player_name_placeholder: 'Player name',
    btn_whitelist_add: 'Whitelist Add',
    btn_op: 'Op',
    btn_kick: 'Kick',
    btn_ban: 'Ban',
    lang_title: 'Panel Language',
    lang_zh_label: 'Chinese (Simplified)',
    common_settings_title: 'Common Settings (Restart Required)',
    lbl_motd: 'Server MOTD',
    lbl_max_players: 'Max Players',
    lbl_view_dist: 'View Distance (view_distance)',
    lbl_sim_dist: 'Simulation Distance (simulation_distance)',
    lbl_kb_reach: 'Entity Knockback Reach (4.0 default, 16.0+ for TNT cannons)',
    lbl_panel_addr: 'Panel Bind Address',
    chk_online: 'Online Mode (online_mode)',
    chk_bedrock: 'Enable Bedrock Edition (disabled by default)',
    chk_proxy: 'Proxy Sub-Server Mode (Velocity / Proxy)',
    chk_serial: 'Strict Vanilla Tick Order (strict_serial_tick_order)',
    chk_transfers: 'Accept Server Transfers (accepts_transfers)',
    chk_panel_en: 'Enable Embedded Management Panel',
    btn_save_settings: 'Save Settings',
    pass_title: 'Set Custom Login Password (Optional)',
    pass_placeholder: 'At least 8 characters',
    btn_save_pass: 'Save Password',
    raw_toml_title: 'Advanced: Edit pumpkin.toml Directly',
    btn_reload: 'Reload',
    btn_save_toml: 'Save pumpkin.toml',
    file_browser_title: 'File Browser',
    btn_up_dir: 'Parent Folder',
    btn_upload: 'Upload Here',
    editor_plugins_title: 'Text Editor / Plugins',
    editor_placeholder: 'Click a text file on the left to edit',
    btn_save_file: 'Save File',
    plugins_title: 'Installed Plugins (plugins/)',
    backups_title: 'World Backups',
    btn_create_backup: 'Create World Backup',
    tasks_title: 'Scheduled Tasks',
    lbl_task_name: 'Task Name',
    task_name_placeholder: 'e.g. Hourly Auto Backup',
    lbl_task_action: 'Action',
    act_save: 'Save World (save-all)',
    act_backup: 'Backup World (.zip)',
    act_broadcast: 'Broadcast (say)',
    act_command: 'Run Command',
    act_restart: 'Restart Server',
    lbl_task_interval: 'Interval Minutes (0 for daily time)',
    lbl_task_daily: 'Daily UTC Time (HH:MM)',
    task_daily_placeholder: 'e.g. 04:00',
    lbl_task_payload: 'Payload (message / command)',
    btn_add_task: 'Add Task',
    uptime_fmt: '{m}m {s}s',
    confirm_action: 'Are you sure you want to {action} the server?',
    action_done: 'Action executed',
    console_disconnected: 'Console disconnected; command not sent',
    cmd_sent: 'Command sent: {cmd}',
    enter_player_name: 'Please enter a player name first',
    no_players: 'No players online',
    field_empty: '{label} cannot be empty',
    field_invalid_num: '{label} must be a valid number',
    toml_saved: 'pumpkin.toml saved; restart to apply',
    pass_updated: 'Login password updated',
    btn_del: 'Delete',
    file_saved: 'File saved',
    upload_ok: 'Uploaded: {dest}',
    confirm_del_file: 'Are you sure you want to delete {path}?',
    no_plugins: 'No plugins found in plugins/',
    plugin_enabled: 'Enabled',
    plugin_disabled: 'Disabled',
    btn_disable: 'Disable',
    btn_enable: 'Enable',
    plugin_updated: 'Plugin state updated; restart to apply',
    no_backups: 'No backups yet',
    btn_restore: 'Restore',
    backup_creating: 'Creating world backup archive...',
    backup_created: 'Backup created',
    confirm_restore: 'Restoring {name} will restart the server and replace the current world (previous world is kept as .before_restore). Continue?',
    confirm_del_backup: 'Are you sure you want to delete backup {name}?',
    no_tasks: 'No scheduled tasks',
    sched_every: 'Every {n} min',
    sched_daily: 'Daily {t}',
    unnamed_task: 'Unnamed Task',
    task_added: 'Task added',
  },
  zh: {
    page_title: 'PumpkinPreserve \u7ba1\u7406\u9762\u677f',
    login_title: 'PumpkinPreserve \u9762\u677f',
    login_hint: '\u8bf7\u8f93\u5165\u542f\u52a8\u65e5\u5fd7\u4e2d\u7684\u8bbf\u95ee Token\uff0c\u6216\u60a8\u5df2\u8bbe\u7f6e\u7684\u767b\u5f55\u5bc6\u7801\u3002',
    login_placeholder: '\u7c98\u8d34 Token \u6216\u8f93\u5165\u5bc6\u7801',
    login_btn: '\u767b\u5f55',
    brand: 'PumpkinPreserve \u8f7b\u91cf\u7ba1\u7406\u9762\u677f',
    status_running: '\u8fd0\u884c\u4e2d',
    status_err: '\u8fde\u63a5\u5f02\u5e38\uff0c\u6b63\u5728\u91cd\u8fde...',
    status_disconnected: '\u8fde\u63a5\u65ad\u5f00\uff0c\u6b63\u5728\u91cd\u8fde...',
    logout_btn: '\u9000\u51fa\u767b\u5f55',
    subserver_banner: '\u68c0\u6d4b\u5230\u5f53\u524d\u670d\u52a1\u5668\u5f00\u542f\u4e86\u4ee3\u7406\u5b50\u670d\u6a21\u5f0f\uff08networking.proxy.enabled = true\uff09\u3002\u901a\u5e38\u4e0d\u63a8\u8350\u5728\u5b50\u670d\u957f\u671f\u5f00\u542f\u5185\u5d4c\u9762\u677f\uff0c\u53ef\u5728\u300c\u8bbe\u7f6e\u4e0e\u89c4\u5219\u300d\u4e2d\u5173\u95ed\u3002',
    tab_dashboard: '\u4eea\u8868\u76d8',
    tab_console: '\u5b9e\u65f6\u63a7\u5236\u53f0',
    tab_players: '\u73a9\u5bb6\u4e0e\u6743\u9650',
    tab_settings: '\u8bbe\u7f6e\u4e0e\u89c4\u5219',
    tab_files: '\u6587\u4ef6\u4e0e\u63d2\u4ef6',
    tab_backups: '\u5907\u4efd\u4e0e\u5b9a\u65f6\u4efb\u52a1',
    metric_mspt: 'MSPT (\u5747\u503c / P95 / P99)',
    metric_players: '\u5728\u7ebf\u73a9\u5bb6',
    metric_uptime: '\u8fd0\u884c\u65f6\u957f',
    chart_title: 'TPS / MSPT \u5b9e\u65f6\u66f2\u7ebf',
    sys_actions_title: '\u7cfb\u7edf\u8d44\u6e90\u4e0e\u5feb\u6377\u64cd\u4f5c',
    label_cpu: 'CPU',
    label_mem: '\u5185\u5b58',
    label_disk: '\u78c1\u76d8',
    btn_save: '\u7acb\u5373\u4fdd\u5b58',
    btn_restart: '\u5b89\u5168\u91cd\u542f',
    btn_stop: '\u5173\u95ed\u670d\u52a1\u5668',
    console_placeholder: '\u8f93\u5165\u670d\u52a1\u5668\u6307\u4ee4\uff08\u4f8b\u5982 say Hello \u6216 list\uff09\u56de\u8f66\u53d1\u9001',
    btn_send: '\u53d1\u9001',
    online_players_title: '\u5728\u7ebf\u73a9\u5bb6',
    btn_refresh: '\u5237\u65b0',
    quick_player_title: '\u767d\u540d\u5355 / OP / \u5c01\u7981\u5feb\u6377\u6307\u4ee4',
    player_name_placeholder: '\u73a9\u5bb6\u540d',
    btn_whitelist_add: '\u52a0\u767d\u540d\u5355',
    btn_op: '\u8bbe\u4e3a OP',
    btn_kick: '\u8e22\u51fa',
    btn_ban: '\u5c01\u7981',
    lang_title: '\u9762\u677f\u8bed\u8a00',
    lang_zh_label: '\u7b80\u4f53\u4e2d\u6587',
    common_settings_title: '\u5e38\u7528\u8bbe\u7f6e\uff08\u4fdd\u5b58\u540e\u9700\u91cd\u542f\u751f\u6548\uff09',
    lbl_motd: '\u670d\u52a1\u5668\u6807\u8bed (MOTD)',
    lbl_max_players: '\u6700\u5927\u73a9\u5bb6\u6570',
    lbl_view_dist: '\u89c6\u8ddd (view_distance)',
    lbl_sim_dist: '\u6a21\u62df\u8ddd\u79bb (simulation_distance)',
    lbl_kb_reach: '\u5b9e\u4f53\u51fb\u9000\u8303\u56f4 (knockback_reach\uff0c\u666e\u901a\u670d 4.0\uff0cTNT \u70ae\u5efa\u8bae 16.0+)',
    lbl_panel_addr: '\u9762\u677f\u76d1\u542c\u5730\u5740',
    chk_online: '\u6b63\u7248\u9a8c\u8bc1 (online_mode)',
    chk_bedrock: '\u5f00\u542f\u57fa\u5ca9\u7aef (\u9ed8\u8ba4\u5173\u95ed)',
    chk_proxy: '\u4ee3\u7406\u5b50\u670d\u6a21\u5f0f (Velocity / Proxy)',
    chk_serial: '\u4e25\u683c\u539f\u7248 Tick \u987a\u5e8f (strict_serial_tick_order\uff1a\u751f\u7535\u66f4\u7a33\uff0c\u5927\u670d\u53ef\u5173)',
    chk_transfers: '\u5141\u8bb8\u8de8\u670d\u4f20\u9001 (accepts_transfers\uff1a\u7fa4\u7ec4\u670d\u518d\u5f00)',
    chk_panel_en: '\u542f\u7528\u5185\u5d4c\u7ba1\u7406\u9762\u677f',
    btn_save_settings: '\u4fdd\u5b58\u5e38\u7528\u8bbe\u7f6e',
    pass_title: '\u8bbe\u7f6e\u81ea\u5b9a\u4e49\u767b\u5f55\u5bc6\u7801\uff08\u53ef\u9009\uff09',
    pass_placeholder: '\u8f93\u5165\u81f3\u5c11 8 \u4f4d\u65b0\u5bc6\u7801',
    btn_save_pass: '\u4fdd\u5b58\u5bc6\u7801',
    raw_toml_title: '\u9ad8\u7ea7\uff1a\u76f4\u63a5\u7f16\u8f91 pumpkin.toml',
    btn_reload: '\u91cd\u65b0\u8bfb\u53d6',
    btn_save_toml: '\u4fdd\u5b58 pumpkin.toml',
    file_browser_title: '\u6587\u4ef6\u6d4f\u89c8',
    btn_up_dir: '\u8fd4\u56de\u4e0a\u7ea7',
    btn_upload: '\u4e0a\u4f20\u5230\u5f53\u524d\u76ee\u5f55',
    editor_plugins_title: '\u6587\u672c\u7f16\u8f91 / \u63d2\u4ef6\u7ba1\u7406',
    editor_placeholder: '\u70b9\u51fb\u5de6\u4fa7\u6587\u672c\u6587\u4ef6\u8fdb\u884c\u7f16\u8f91',
    btn_save_file: '\u4fdd\u5b58\u6587\u4ef6',
    plugins_title: '\u5df2\u5b89\u88c5\u63d2\u4ef6 (plugins/)',
    backups_title: '\u4e16\u754c\u5907\u4efd',
    btn_create_backup: '\u7acb\u5373\u5907\u4efd\u4e16\u754c',
    tasks_title: '\u5b9a\u65f6\u4efb\u52a1',
    lbl_task_name: '\u4efb\u52a1\u540d\u79f0',
    task_name_placeholder: '\u4f8b\u5982\uff1a\u6bcf\u5c0f\u65f6\u81ea\u52a8\u5907\u4efd',
    lbl_task_action: '\u52a8\u4f5c',
    act_save: '\u4fdd\u5b58\u4e16\u754c (save-all)',
    act_backup: '\u5907\u4efd\u4e16\u754c (.zip)',
    act_broadcast: '\u5168\u670d\u516c\u544a (say)',
    act_command: '\u6267\u884c\u6307\u4ee4',
    act_restart: '\u91cd\u542f\u670d\u52a1\u5668',
    lbl_task_interval: '\u95f4\u9694\u5206\u949f\uff080 \u8868\u793a\u6309\u6bcf\u65e5\u65f6\u95f4\uff09',
    lbl_task_daily: '\u6bcf\u65e5 UTC \u65f6\u95f4 (HH:MM)',
    task_daily_placeholder: '\u4f8b\u5982 04:00',
    lbl_task_payload: '\u9644\u5e26\u5185\u5bb9\uff08\u516c\u544a/\u6307\u4ee4\uff09',
    btn_add_task: '\u6dfb\u52a0\u4efb\u52a1',
    uptime_fmt: '{m} \u5206 {s} \u79d2',
    confirm_action: '\u786e\u5b9a\u8981\u6267\u884c {action} \u5417\uff1f',
    action_done: '\u64cd\u4f5c\u5df2\u6267\u884c',
    console_disconnected: '\u63a7\u5236\u53f0\u672a\u8fde\u63a5\uff0c\u6307\u4ee4\u672a\u53d1\u9001',
    cmd_sent: '\u5df2\u53d1\u9001\u6307\u4ee4: {cmd}',
    enter_player_name: '\u8bf7\u5148\u8f93\u5165\u73a9\u5bb6\u540d',
    no_players: '\u5f53\u524d\u65e0\u5728\u7ebf\u73a9\u5bb6',
    field_empty: '{label}\u4e0d\u80fd\u4e3a\u7a7a',
    field_invalid_num: '{label}\u5fc5\u987b\u4e3a\u6709\u6548\u6570\u5b57',
    toml_saved: 'pumpkin.toml \u5df2\u4fdd\u5b58\uff0c\u91cd\u542f\u540e\u751f\u6548',
    pass_updated: '\u767b\u5f55\u5bc6\u7801\u5df2\u66f4\u65b0',
    btn_del: '\u5220',
    file_saved: '\u6587\u4ef6\u5df2\u4fdd\u5b58',
    upload_ok: '\u4e0a\u4f20\u6210\u529f: {dest}',
    confirm_del_file: '\u786e\u5b9a\u5220\u9664 {path} \u5417\uff1f',
    no_plugins: 'plugins/ \u76ee\u5f55\u4e0b\u6682\u65e0\u63d2\u4ef6',
    plugin_enabled: '\u5df2\u542f\u7528',
    plugin_disabled: '\u5df2\u7981\u7528',
    btn_disable: '\u7981\u7528',
    btn_enable: '\u542f\u7528',
    plugin_updated: '\u63d2\u4ef6\u72b6\u6001\u5df2\u66f4\u65b0\uff0c\u91cd\u542f\u540e\u751f\u6548',
    no_backups: '\u6682\u65e0\u5907\u4efd',
    btn_restore: '\u6062\u590d',
    backup_creating: '\u6b63\u5728\u6253\u5305\u5907\u4efd\u4e16\u754c...',
    backup_created: '\u5907\u4efd\u521b\u5efa\u6210\u529f',
    confirm_restore: '\u6062\u590d\u5907\u4efd {name} \u5c06\u91cd\u542f\u670d\u52a1\u5668\u5e76\u66ff\u6362\u5f53\u524d\u4e16\u754c\uff08\u65e7\u4e16\u754c\u4f1a\u4fdd\u7559\u4e3a .before_restore\uff09\uff0c\u7ee7\u7eed\u5417\uff1f',
    confirm_del_backup: '\u786e\u5b9a\u5220\u9664\u5907\u4efd {name} \u5417\uff1f',
    no_tasks: '\u6682\u65e0\u5b9a\u65f6\u4efb\u52a1',
    sched_every: '\u6bcf {n} \u5206',
    sched_daily: '\u6bcf\u65e5 {t}',
    unnamed_task: '\u672a\u547d\u540d\u4efb\u52a1',
    task_added: '\u4efb\u52a1\u5df2\u6dfb\u52a0',
  },
};

let curLang = 'en';
try {
  const saved = localStorage.getItem('panel_lang');
  if (saved === 'en' || saved === 'zh') curLang = saved;
} catch {}

function t(key, vars = {}) {
  const dict = I18N[curLang] || I18N.en;
  let s = dict[key] ?? I18N.en[key] ?? key;
  for (const [k, v] of Object.entries(vars)) {
    s = s.replace(`{${k}}`, String(v));
  }
  return s;
}

function applyLanguage(lang) {
  curLang = lang === 'zh' ? 'zh' : 'en';
  try { localStorage.setItem('panel_lang', curLang); } catch {}
  document.documentElement.lang = curLang === 'zh' ? 'zh-CN' : 'en';
  document.title = t('page_title');
  const sel = $('panel-lang');
  if (sel) sel.value = curLang;
  const zhOpt = $('opt-lang-zh');
  if (zhOpt) zhOpt.textContent = I18N.zh.lang_zh_label + ' (Chinese)';
  document.querySelectorAll('[data-i18n]').forEach((el) => {
    const key = el.getAttribute('data-i18n');
    if (key === 'editor_placeholder' && curEditFile) return;
    el.textContent = t(key);
  });
  document.querySelectorAll('[data-i18n-placeholder]').forEach((el) => {
    el.setAttribute('placeholder', t(el.getAttribute('data-i18n-placeholder')));
  });
  const pill = $('status-pill');
  if (pill) pill.textContent = t(wsStatusKey);
}

const langSel = $('panel-lang');
if (langSel) {
  langSel.addEventListener('change', () => {
    applyLanguage(langSel.value);
    if (!$('app-view').classList.contains('hidden')) {
      loadPlayers();
      loadFiles(curDir);
      loadPlugins();
      loadBackups();
      loadTasks();
    }
  });
}

function toast(msg) {
  const el = $('toast');
  el.textContent = msg;
  el.classList.remove('hidden');
  clearTimeout(el._t);
  el._t = setTimeout(() => el.classList.add('hidden'), 3200);
}

async function api(url, opts = {}) {
  const res = await fetch(url, {
    credentials: 'same-origin',
    headers: opts.body instanceof FormData || opts.raw ? (opts.headers || {}) : { 'Content-Type': 'application/json', ...(opts.headers || {}) },
    ...opts,
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
  return data;
}

async function boot() {
  applyLanguage(curLang);
  const status = await api('/api/auth/status');
  if (!status.authenticated) {
    $('login-view').classList.remove('hidden');
    $('app-view').classList.add('hidden');
    return;
  }
  $('login-view').classList.add('hidden');
  $('app-view').classList.remove('hidden');
  if (status.is_subserver) $('subserver-banner').classList.remove('hidden');
  connectConsole();
  pollMetrics();
  clearInterval(metricsTimer);
  metricsTimer = setInterval(pollMetrics, 2000);
  loadPlayers();
  loadConfig();
  loadFiles('');
  loadPlugins();
  loadBackups();
  loadTasks();
}

$('login-btn').onclick = async () => {
  $('login-err').textContent = '';
  try {
    await api('/api/auth/login', { method: 'POST', body: JSON.stringify({ secret: qv('login-secret') }) });
    boot();
  } catch (e) {
    $('login-err').textContent = e.message;
  }
};
$('login-secret').onkeydown = (e) => { if (e.key === 'Enter') $('login-btn').click(); };
$('logout-btn').onclick = async () => { await api('/api/auth/logout', { method: 'POST' }); location.reload(); };

document.querySelectorAll('.tab').forEach((btn) => {
  btn.onclick = () => {
    document.querySelectorAll('.tab').forEach((b) => b.classList.remove('active'));
    document.querySelectorAll('.panel').forEach((p) => p.classList.add('hidden'));
    btn.classList.add('active');
    $('tab-' + btn.dataset.tab).classList.remove('hidden');
  };
});

async function pollMetrics() {
  try {
    const m = await api('/api/metrics');
    $('m-tps').textContent = m.tps.toFixed(1);
    $('m-mspt').textContent = `${m.mspt_avg.toFixed(1)} / ${m.mspt_p95.toFixed(1)} / ${m.mspt_p99.toFixed(1)} ms`;
    $('m-players').textContent = `${m.online_players} / ${m.max_players}`;
    $('m-uptime').textContent = t('uptime_fmt', { m: Math.floor(m.uptime_secs / 60), s: m.uptime_secs % 60 });
    $('m-cpu').textContent = `${m.cpu_usage.toFixed(1)}%`;
    $('m-mem').textContent = `${m.memory_used_mb} / ${m.memory_total_mb} MiB`;
    $('m-disk').textContent = `${m.disk_used_gb.toFixed(1)} / ${m.disk_total_gb.toFixed(1)} GiB`;
    msptHistory.push(m.mspt_avg);
    if (msptHistory.length > 40) msptHistory.shift();
    renderSpark();
  } catch {}
}

function renderSpark() {
  const svg = $('sparkline');
  if (!msptHistory.length) return;
  const max = Math.max(50, ...msptHistory);
  const pts = msptHistory.map((v, i) => `${(i / Math.max(1, msptHistory.length - 1)) * 400},${95 - (v / max) * 85}`).join(' ');
  svg.innerHTML = `<polyline fill="none" stroke="#f59e0b" stroke-width="2" points="${pts}" />`;
}

async function serverAction(action) {
  if ((action === 'stop' || action === 'restart') && !confirm(t('confirm_action', { action }))) return;
  try {
    const r = await api('/api/server/action', { method: 'POST', body: JSON.stringify({ action }) });
    toast(r.message || t('action_done'));
  } catch (e) { toast(e.message); }
}

function connectConsole() {
  clearTimeout(wsReconnectTimer);
  wsReconnectTimer = null;
  if (ws) {
    ws.onopen = ws.onclose = ws.onerror = ws.onmessage = null;
    try { ws.close(); } catch {}
    ws = null;
  }
  const proto = location.protocol === 'https:' ? 'wss' : 'ws';
  const socket = new WebSocket(`${proto}://${location.host}/ws/console`);
  ws = socket;
  const box = $('console-output');
  socket.onopen = () => {
    if (ws !== socket) return;
    wsRetryDelay = 2000;
    wsStatusKey = 'status_running';
    $('status-pill').textContent = t(wsStatusKey);
  };
  socket.onmessage = (ev) => {
    if (ws !== socket) return;
    try {
      const msg = JSON.parse(ev.data);
      if (msg.type === 'history') box.textContent = msg.lines.join('\n') + '\n';
      else if (msg.type === 'log') box.textContent += msg.line + '\n';
      box.scrollTop = box.scrollHeight;
    } catch {}
  };
  socket.onerror = () => {
    if (ws !== socket) return;
    wsStatusKey = 'status_err';
    $('status-pill').textContent = t(wsStatusKey);
    try { socket.close(); } catch {}
  };
  socket.onclose = () => {
    if (ws !== socket) return;
    ws = null;
    wsStatusKey = 'status_disconnected';
    $('status-pill').textContent = t(wsStatusKey);
    const delay = wsRetryDelay;
    wsRetryDelay = Math.min(Math.round(wsRetryDelay * 1.5), 5000);
    clearTimeout(wsReconnectTimer);
    wsReconnectTimer = setTimeout(connectConsole, delay);
  };
}

function sendConsoleCmd(cmd) {
  if (!cmd || !ws || ws.readyState !== 1) return false;
  ws.send(JSON.stringify({ command: cmd }));
  return true;
}
$('console-send').onclick = () => {
  const cmd = qv('console-cmd');
  if (!cmd) return;
  if (!sendConsoleCmd(cmd)) {
    toast(t('console_disconnected'));
    return;
  }
  $('console-cmd').value = '';
};
$('console-cmd').onkeydown = (e) => { if (e.key === 'Enter') $('console-send').click(); };

function runCmd(cmd) {
  if (!cmd || !cmd.trim()) return;
  if (!ws || ws.readyState !== 1) {
    toast(t('console_disconnected'));
    return;
  }
  sendConsoleCmd(cmd);
  toast(t('cmd_sent', { cmd }));
}

function runQuickPlayerCmd(prefix) {
  const player = qv('quick-player');
  if (!player) {
    toast(t('enter_player_name'));
    return;
  }
  runCmd(`${prefix} ${player}`);
}

async function loadPlayers() {
  try {
    const r = await api('/api/rpc', { method: 'POST', body: JSON.stringify({ method: 'minecraft:players' }) });
    const players = r.result || [];
    const list = $('players-list');
    list.replaceChildren();
    if (!players.length) {
      const empty = document.createElement('p');
      empty.className = 'muted';
      empty.textContent = t('no_players');
      list.appendChild(empty);
      return;
    }
    for (const p of players) {
      const item = document.createElement('div');
      item.className = 'list-item';
      const span = document.createElement('span');
      span.textContent = p.name;
      const btn = document.createElement('button');
      btn.className = 'btn danger';
      btn.textContent = t('btn_kick');
      btn.addEventListener('click', () => runCmd('kick ' + p.name));
      item.append(span, btn);
      list.appendChild(item);
    }
  } catch {}
}

async function loadConfig() {
  try {
    const s = await api('/api/config/summary');
    $('cfg-motd').value = s.motd;
    $('cfg-max-players').value = s.max_players;
    $('cfg-view').value = s.view_distance;
    $('cfg-sim').value = s.simulation_distance;
    $('cfg-kb').value = s.knockback_reach;
    $('cfg-panel-addr').value = s.panel_address;
    $('cfg-online').checked = s.online_mode;
    $('cfg-bedrock').checked = s.bedrock_enabled;
    $('cfg-proxy').checked = s.proxy_enabled;
    $('cfg-serial').checked = s.strict_serial_tick_order;
    $('cfg-transfers').checked = s.accepts_transfers;
    $('cfg-panel-en').checked = s.panel_enabled;
    const raw = await api('/api/config/raw');
    $('raw-toml').value = raw.content;
  } catch (e) { toast(e.message); }
}

function parseFiniteNum(id, label) {
  const raw = qv(id);
  if (raw === '') throw new Error(t('field_empty', { label }));
  const num = Number(raw);
  if (!Number.isFinite(num)) throw new Error(t('field_invalid_num', { label }));
  return num;
}

async function saveSummary() {
  try {
    const max_players = parseFiniteNum('cfg-max-players', t('lbl_max_players'));
    const view_distance = parseFiniteNum('cfg-view', t('lbl_view_dist'));
    const simulation_distance = parseFiniteNum('cfg-sim', t('lbl_sim_dist'));
    const knockback_reach = parseFiniteNum('cfg-kb', t('lbl_kb_reach'));
    const r = await api('/api/config/summary', {
      method: 'POST',
      body: JSON.stringify({
        motd: $('cfg-motd').value,
        max_players,
        view_distance,
        simulation_distance,
        knockback_reach,
        panel_address: $('cfg-panel-addr').value,
        online_mode: $('cfg-online').checked,
        bedrock_enabled: $('cfg-bedrock').checked,
        proxy_enabled: $('cfg-proxy').checked,
        strict_serial_tick_order: $('cfg-serial').checked,
        accepts_transfers: $('cfg-transfers').checked,
        panel_enabled: $('cfg-panel-en').checked,
      }),
    });
    toast(r.message);
    loadConfig();
  } catch (e) { toast(e.message); }
}

async function saveRawToml() {
  try {
    await api('/api/config/raw', { method: 'PUT', body: JSON.stringify({ content: $('raw-toml').value }) });
    toast(t('toml_saved'));
  } catch (e) { toast(e.message); }
}

async function setPassword() {
  try {
    await api('/api/auth/password', { method: 'POST', body: JSON.stringify({ password: $('new-pass').value }) });
    $('new-pass').value = '';
    toast(t('pass_updated'));
  } catch (e) { toast(e.message); }
}

async function loadFiles(dir) {
  curDir = dir;
  $('cur-path').textContent = '/' + dir;
  try {
    const r = await api('/api/files/list?path=' + encodeURIComponent(dir));
    const list = $('files-list');
    list.replaceChildren();
    for (const e of r.entries) {
      const item = document.createElement('div');
      item.className = 'list-item';
      const span = document.createElement('span');
      span.style.cursor = 'pointer';
      span.textContent = `${e.is_dir ? '[DIR] ' : ''}${e.name}`;
      span.addEventListener('click', () => (e.is_dir ? loadFiles(e.path) : openFile(e.path)));
      const btn = document.createElement('button');
      btn.className = 'btn danger';
      btn.textContent = t('btn_del');
      btn.addEventListener('click', () => delFile(e.path));
      item.append(span, btn);
      list.appendChild(item);
    }
  } catch (e) { toast(e.message); }
}

function goUpDir() {
  if (!curDir) return;
  const parts = curDir.split('/').filter(Boolean);
  parts.pop();
  loadFiles(parts.join('/'));
}

async function openFile(path) {
  try {
    const r = await api('/api/files/read?path=' + encodeURIComponent(path));
    curEditFile = path;
    $('edit-file-path').textContent = path;
    $('file-editor').value = r.content;
  } catch (e) { toast(e.message); }
}

async function saveCurrentFile() {
  if (!curEditFile) return;
  try {
    await api('/api/files/write', { method: 'PUT', body: JSON.stringify({ path: curEditFile, content: $('file-editor').value }) });
    toast(t('file_saved'));
  } catch (e) { toast(e.message); }
}

async function uploadSelected() {
  const input = $('upload-file');
  if (!input.files.length) return;
  const f = input.files[0];
  const dest = curDir ? `${curDir}/${f.name}` : f.name;
  try {
    await api('/api/files/upload?path=' + encodeURIComponent(dest), { method: 'POST', body: await f.arrayBuffer(), raw: true });
    toast(t('upload_ok', { dest }));
    loadFiles(curDir);
    loadPlugins();
  } catch (e) { toast(e.message); }
}

async function delFile(path) {
  if (!confirm(t('confirm_del_file', { path }))) return;
  try {
    await api('/api/files/delete?path=' + encodeURIComponent(path), { method: 'DELETE' });
    loadFiles(curDir);
  } catch (e) { toast(e.message); }
}

async function loadPlugins() {
  try {
    const r = await api('/api/plugins');
    const list = $('plugins-list');
    list.replaceChildren();
    if (!r.plugins.length) {
      const empty = document.createElement('p');
      empty.className = 'muted';
      empty.textContent = t('no_plugins');
      list.appendChild(empty);
      return;
    }
    for (const p of r.plugins) {
      const item = document.createElement('div');
      item.className = 'list-item';
      const span = document.createElement('span');
      span.textContent = `${p.name} (${p.enabled ? t('plugin_enabled') : t('plugin_disabled')})`;
      const btn = document.createElement('button');
      btn.className = 'btn';
      btn.textContent = p.enabled ? t('btn_disable') : t('btn_enable');
      btn.addEventListener('click', () => togglePlugin(p.name, !p.enabled));
      item.append(span, btn);
      list.appendChild(item);
    }
  } catch (e) { toast(e.message); }
}

async function togglePlugin(name, enabled) {
  try {
    await api('/api/plugins/toggle', { method: 'POST', body: JSON.stringify({ name, enabled }) });
    toast(t('plugin_updated'));
    loadPlugins();
  } catch (e) { toast(e.message); }
}

async function loadBackups() {
  try {
    const r = await api('/api/backups');
    const list = $('backups-list');
    list.replaceChildren();
    if (!r.backups.length) {
      const empty = document.createElement('p');
      empty.className = 'muted';
      empty.textContent = t('no_backups');
      list.appendChild(empty);
      return;
    }
    for (const b of r.backups) {
      const item = document.createElement('div');
      item.className = 'list-item';
      const span = document.createElement('span');
      span.textContent = `${b.name} (${(b.size / 1048576).toFixed(2)} MiB)`;
      const row = document.createElement('div');
      row.className = 'btn-row';
      row.style.margin = '0';
      const restoreBtn = document.createElement('button');
      restoreBtn.className = 'btn warn';
      restoreBtn.textContent = t('btn_restore');
      restoreBtn.addEventListener('click', () => restoreBackup(b.name));
      const delBtn = document.createElement('button');
      delBtn.className = 'btn danger';
      delBtn.textContent = t('btn_del');
      delBtn.addEventListener('click', () => deleteBackup(b.name));
      row.append(restoreBtn, delBtn);
      item.append(span, row);
      list.appendChild(item);
    }
  } catch (e) { toast(e.message); }
}

async function createBackup() {
  toast(t('backup_creating'));
  try {
    await api('/api/backups', { method: 'POST' });
    toast(t('backup_created'));
    loadBackups();
  } catch (e) { toast(e.message); }
}

async function restoreBackup(name) {
  if (!confirm(t('confirm_restore', { name }))) return;
  try {
    const r = await api('/api/backups/restore', { method: 'POST', body: JSON.stringify({ name }) });
    toast(r.message);
  } catch (e) { toast(e.message); }
}

async function deleteBackup(name) {
  if (!confirm(t('confirm_del_backup', { name }))) return;
  try {
    await api('/api/backups/delete?name=' + encodeURIComponent(name), { method: 'DELETE' });
    loadBackups();
  } catch (e) { toast(e.message); }
}

async function loadTasks() {
  try {
    const r = await api('/api/tasks');
    const list = $('tasks-list');
    list.replaceChildren();
    if (!r.tasks.length) {
      const empty = document.createElement('p');
      empty.className = 'muted';
      empty.textContent = t('no_tasks');
      list.appendChild(empty);
      return;
    }
    for (const tsk of r.tasks) {
      const item = document.createElement('div');
      item.className = 'list-item';
      const span = document.createElement('span');
      const sched = tsk.interval_minutes > 0 ? t('sched_every', { n: tsk.interval_minutes }) : t('sched_daily', { t: tsk.daily_hhmm });
      span.textContent = `${tsk.name} [${tsk.action}] (${sched})`;
      const btn = document.createElement('button');
      btn.className = 'btn danger';
      btn.textContent = t('btn_del');
      btn.addEventListener('click', () => delTask(tsk.id));
      item.append(span, btn);
      list.appendChild(item);
    }
  } catch (e) { toast(e.message); }
}

async function addTask() {
  const task = {
    id: 'task-' + Date.now(),
    name: qv('t-name') || t('unnamed_task'),
    enabled: true,
    action: $('t-action').value,
    payload: qv('t-payload'),
    interval_minutes: Number($('t-interval').value) || 0,
    daily_hhmm: qv('t-daily'),
    last_run_unix: 0,
  };
  try {
    await api('/api/tasks', { method: 'POST', body: JSON.stringify(task) });
    toast(t('task_added'));
    loadTasks();
  } catch (e) { toast(e.message); }
}

async function delTask(id) {
  try {
    await api('/api/tasks/delete?id=' + encodeURIComponent(id), { method: 'DELETE' });
    loadTasks();
  } catch (e) { toast(e.message); }
}

boot();
