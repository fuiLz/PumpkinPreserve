const $ = (id) => document.getElementById(id);
const qv = (id) => ($(id).value || '').trim();

const MAX_CONSOLE_DOM_LINES = 1000;
const MAX_PENDING_LOG_QUEUE = 2000;
const MAX_SPARK_POINTS = 120;

let msptHistory = [];
let curDir = '';
let curDirEntries = [];
let curEditFile = '';
let ws = null;
let wsReconnectTimer = null;
let wsCountdownTimer = null;
let wsReconnectAt = 0;
let wsRetryDelay = 1000;
let wsState = 'connecting'; // 'connected' | 'connecting' | 'reconnecting' | 'disconnected'
let metricsTimer = null;
let metricsHadError = false;

// High-frequency log rendering batch queue
let pendingLogQueue = [];
let consoleRafId = null;
let consoleLineCount = 0;

// Active confirmation dialog resolver
let activeConfirmResolve = null;

const I18N = {
  en: {
    page_title: 'PumpkinPreserve Management Panel',
    login_title: 'PumpkinPreserve Panel',
    login_hint: 'Enter the access token from the startup logs or your custom password.',
    login_placeholder: 'Paste token or enter password',
    login_btn: 'Sign In',
    brand: 'PumpkinPreserve Panel',
    status_running: 'Running',
    status_connecting: 'Connecting...',
    status_err: 'Connection error, reconnecting...',
    status_disconnected: 'Disconnected, reconnecting...',
    status_reconnecting_in: 'Reconnecting in {s}s...',
    btn_reconnect: 'Reconnect',
    btn_reconnect_now: 'Reconnect Now',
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
    loading_metrics: 'Loading metrics...',
    sys_actions_title: 'System Resources & Quick Actions',
    label_cpu: 'CPU',
    label_mem: 'Memory',
    label_disk: 'Disk',
    btn_save: 'Save World',
    btn_restart: 'Restart',
    btn_stop: 'Stop Server',
    console_placeholder: 'Enter a server command (e.g. say Hello or list) and press Enter',
    console_autoscroll: 'Auto-scroll',
    console_jump_bottom: 'Jump to Bottom',
    console_clear: 'Clear',
    console_empty: 'Waiting for server logs...',
    console_lagged_line: '[Panel] Skipped {n} log lines due to high output rate.',
    btn_send: 'Send',
    online_players_title: 'Online Players',
    btn_refresh: 'Refresh',
    btn_retry: 'Retry',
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
    btn_cancel: 'Cancel',
    btn_confirm: 'Confirm',
    loading: 'Loading...',
    loading_players: 'Loading online players...',
    loading_files: 'Loading directory...',
    loading_plugins: 'Loading plugins...',
    loading_backups: 'Loading backups...',
    loading_tasks: 'Loading scheduled tasks...',
    load_failed: 'Failed to load: {err}',
    metrics_lost: 'Lost connection to metrics endpoint',
    uptime_fmt: '{m}m {s}s',
    confirm_title_restart: 'Restart Server',
    confirm_title_stop: 'Stop Server',
    confirm_action: 'Are you sure you want to {action} the server? Connected players will be disconnected.',
    action_done: 'Action executed',
    console_disconnected: 'Console disconnected; command not sent',
    cmd_sent: 'Command sent: {cmd}',
    enter_player_name: 'Please enter a player name first',
    confirm_player_action_title: 'Confirm Moderation Action',
    confirm_player_action: 'Are you sure you want to run "{cmd}"?',
    no_players: 'No players online',
    field_empty: '{label} cannot be empty',
    field_invalid_num: '{label} must be a valid number',
    confirm_overwrite_toml_title: 'Overwrite pumpkin.toml',
    confirm_overwrite_toml: 'Overwrite pumpkin.toml with the edited raw configuration? A backup will be saved to pumpkin.toml.bak.',
    toml_saved: 'pumpkin.toml saved; restart to apply',
    pass_updated: 'Login password updated',
    btn_del: 'Delete',
    empty_dir: 'This folder is empty',
    confirm_overwrite_file_title: 'Overwrite File',
    confirm_overwrite_file: 'Are you sure you want to overwrite "{path}"? Existing contents will be replaced.',
    file_saved: 'File saved',
    select_file_first: 'Please select a file to upload first',
    upload_ok: 'Uploaded: {dest}',
    confirm_del_file_title: 'Delete File',
    confirm_del_file: 'Are you sure you want to permanently delete "{path}"?',
    file_deleted: 'Deleted: {path}',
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
    confirm_restore_title: 'Restore World Backup',
    confirm_restore: 'Restoring "{name}" will restart the server and replace the current world (the previous world will be preserved as .before_restore). Continue?',
    confirm_del_backup_title: 'Delete Backup',
    confirm_del_backup: 'Are you sure you want to permanently delete backup "{name}"?',
    backup_deleted: 'Backup deleted: {name}',
    no_tasks: 'No scheduled tasks',
    sched_every: 'Every {n} min',
    sched_daily: 'Daily {t}',
    unnamed_task: 'Unnamed Task',
    task_added: 'Task added',
    confirm_del_task_title: 'Delete Scheduled Task',
    confirm_del_task: 'Are you sure you want to delete scheduled task "{name}"?',
    task_deleted: 'Scheduled task deleted',
  },
  zh: {
    page_title: 'PumpkinPreserve \u7ba1\u7406\u9762\u677f',
    login_title: 'PumpkinPreserve \u9762\u677f',
    login_hint: '\u8bf7\u8f93\u5165\u542f\u52a8\u65e5\u5fd7\u4e2d\u7684\u8bbf\u95ee Token\uff0c\u6216\u60a8\u5df2\u8bbe\u7f6e\u7684\u767b\u5f55\u5bc6\u7801\u3002',
    login_placeholder: '\u7c98\u8d34 Token \u6216\u8f93\u5165\u5bc6\u7801',
    login_btn: '\u767b\u5f55',
    brand: 'PumpkinPreserve \u8f7b\u91cf\u7ba1\u7406\u9762\u677f',
    status_running: '\u8fd0\u884c\u4e2d',
    status_connecting: '\u6b63\u5728\u8fde\u63a5...',
    status_err: '\u8fde\u63a5\u5f02\u5e38\uff0c\u6b63\u5728\u91cd\u8fde...',
    status_disconnected: '\u8fde\u63a5\u65ad\u5f00\uff0c\u6b63\u5728\u91cd\u8fde...',
    status_reconnecting_in: '{s} \u79d2\u540e\u91cd\u8fde...',
    btn_reconnect: '\u91cd\u8fde',
    btn_reconnect_now: '\u7acb\u5373\u91cd\u8fde',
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
    loading_metrics: '\u6b63\u5728\u52a0\u8f7d\u6027\u80fd\u6307\u6807...',
    sys_actions_title: '\u7cfb\u7edf\u8d44\u6e90\u4e0e\u5feb\u6377\u64cd\u4f5c',
    label_cpu: 'CPU',
    label_mem: '\u5185\u5b58',
    label_disk: '\u78c1\u76d8',
    btn_save: '\u7acb\u5373\u4fdd\u5b58',
    btn_restart: '\u5b89\u5168\u91cd\u542f',
    btn_stop: '\u5173\u95ed\u670d\u52a1\u5668',
    console_placeholder: '\u8f93\u5165\u670d\u52a1\u5668\u6307\u4ee4\uff08\u4f8b\u5982 say Hello \u6216 list\uff09\u56de\u8f66\u53d1\u9001',
    console_autoscroll: '\u81ea\u52a8\u6eda\u52a8',
    console_jump_bottom: '\u56de\u5230\u5e95\u90e8',
    console_clear: '\u6e05\u5c4f',
    console_empty: '\u7b49\u5f85\u670d\u52a1\u5668\u65e5\u5fd7\u8f93\u51fa...',
    console_lagged_line: '[\u9762\u677f] \u65e5\u5fd7\u8f93\u51fa\u8fc7\u5feb\uff0c\u5df2\u8df3\u8fc7 {n} \u884c\u65e5\u5fd7\u3002',
    btn_send: '\u53d1\u9001',
    online_players_title: '\u5728\u7ebf\u73a9\u5bb6',
    btn_refresh: '\u5237\u65b0',
    btn_retry: '\u91cd\u8bd5',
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
    btn_cancel: '\u53d6\u6d88',
    btn_confirm: '\u786e\u8ba4',
    loading: '\u52a0\u8f7d\u4e2d...',
    loading_players: '\u6b63\u5728\u52a0\u8f7d\u5728\u7ebf\u73a9\u5bb6...',
    loading_files: '\u6b63\u5728\u52a0\u8f7d\u76ee\u5f55...',
    loading_plugins: '\u6b63\u5728\u52a0\u8f7d\u63d2\u4ef6\u5217\u8868...',
    loading_backups: '\u6b63\u5728\u52a0\u8f7d\u5907\u4efd\u5217\u8868...',
    loading_tasks: '\u6b63\u5728\u52a0\u8f7d\u5b9a\u65f6\u4efb\u52a1...',
    load_failed: '\u52a0\u8f7d\u5931\u8d25: {err}',
    metrics_lost: '\u65e0\u6cd5\u83b7\u53d6\u670d\u52a1\u5668\u72b6\u6001\u6307\u6807',
    uptime_fmt: '{m} \u5206 {s} \u79d2',
    confirm_title_restart: '\u91cd\u542f\u670d\u52a1\u5668',
    confirm_title_stop: '\u5173\u95ed\u670d\u52a1\u5668',
    confirm_action: '\u786e\u5b9a\u8981\u6267\u884c {action} \u5417\uff1f\u5f53\u524d\u5728\u7ebf\u73a9\u5bb6\u5c06\u65ad\u5f00\u8fde\u63a5\u3002',
    action_done: '\u64cd\u4f5c\u5df2\u6267\u884c',
    console_disconnected: '\u63a7\u5236\u53f0\u672a\u8fde\u63a5\uff0c\u6307\u4ee4\u672a\u53d1\u9001',
    cmd_sent: '\u5df2\u53d1\u9001\u6307\u4ee4: {cmd}',
    enter_player_name: '\u8bf7\u5148\u8f93\u5165\u73a9\u5bb6\u540d',
    confirm_player_action_title: '\u786e\u8ba4\u7ba1\u7406\u64cd\u4f5c',
    confirm_player_action: '\u786e\u5b9a\u8981\u6267\u884c\u6307\u4ee4 "{cmd}" \u5417\uff1f',
    no_players: '\u5f53\u524d\u65e0\u5728\u7ebf\u73a9\u5bb6',
    field_empty: '{label}\u4e0d\u80fd\u4e3a\u7a7a',
    field_invalid_num: '{label}\u5fc5\u987b\u4e3a\u6709\u6548\u6570\u5b57',
    confirm_overwrite_toml_title: '\u8986\u76d6 pumpkin.toml',
    confirm_overwrite_toml: '\u786e\u5b9a\u8981\u8986\u76d6\u4fdd\u5b58 pumpkin.toml \u5417\uff1f\u65e7\u914d\u7f6e\u5c06\u5907\u4efd\u81f3 pumpkin.toml.bak\u3002',
    toml_saved: 'pumpkin.toml \u5df2\u4fdd\u5b58\uff0c\u91cd\u542f\u540e\u751f\u6548',
    pass_updated: '\u767b\u5f55\u5bc6\u7801\u5df2\u66f4\u65b0',
    btn_del: '\u5220\u9664',
    empty_dir: '\u5f53\u524d\u76ee\u5f55\u4e3a\u7a7a',
    confirm_overwrite_file_title: '\u8986\u76d6\u6587\u4ef6',
    confirm_overwrite_file: '\u786e\u5b9a\u8981\u8986\u76d6\u6587\u4ef6 "{path}" \u5417\uff1f\u539f\u5185\u5bb9\u5c06\u88ab\u66ff\u6362\u3002',
    file_saved: '\u6587\u4ef6\u5df2\u4fdd\u5b58',
    select_file_first: '\u8bf7\u5148\u9009\u62e9\u8981\u4e0a\u4f20\u7684\u6587\u4ef6',
    upload_ok: '\u4e0a\u4f20\u6210\u529f: {dest}',
    confirm_del_file_title: '\u5220\u9664\u6587\u4ef6',
    confirm_del_file: '\u786e\u5b9a\u8981\u6c38\u4e45\u5220\u9664 "{path}" \u5417\uff1f',
    file_deleted: '\u5df2\u5220\u9664: {path}',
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
    confirm_restore_title: '\u6062\u590d\u4e16\u754c\u5907\u4efd',
    confirm_restore: '\u6062\u590d\u5907\u4efd "{name}" \u5c06\u91cd\u542f\u670d\u52a1\u5668\u5e76\u66ff\u6362\u5f53\u524d\u4e16\u754c\uff08\u65e7\u4e16\u754c\u4f1a\u4fdd\u7559\u4e3a .before_restore\uff09\uff0c\u7ee7\u7eed\u5417\uff1f',
    confirm_del_backup_title: '\u5220\u9664\u5907\u4efd',
    confirm_del_backup: '\u786e\u5b9a\u8981\u6c38\u4e45\u5220\u9664\u5907\u4efd "{name}" \u5417\uff1f',
    backup_deleted: '\u5907\u4efd\u5df2\u5220\u9664: {name}',
    no_tasks: '\u6682\u65e0\u5b9a\u65f6\u4efb\u52a1',
    sched_every: '\u6bcf {n} \u5206',
    sched_daily: '\u6bcf\u65e5 {t}',
    unnamed_task: '\u672a\u547d\u540d\u4efb\u52a1',
    task_added: '\u4efb\u52a1\u5df2\u6dfb\u52a0',
    confirm_del_task_title: '\u5220\u9664\u5b9a\u65f6\u4efb\u52a1',
    confirm_del_task: '\u786e\u5b9a\u8981\u5220\u9664\u5b9a\u65f6\u4efb\u52a1 "{name}" \u5417\uff1f',
    task_deleted: '\u5b9a\u65f6\u4efb\u52a1\u5df2\u5220\u9664',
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
  updateWsStatusUi();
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

// --- Typed Toast Notifications ---
function toast(msg, kind = 'info') {
  const container = $('toast-container');
  if (!container) return;
  while (container.childElementCount >= 5) {
    container.firstElementChild.remove();
  }
  const item = document.createElement('div');
  item.className = `toast-item toast-${kind}`;
  item.setAttribute('role', kind === 'error' ? 'alert' : 'status');

  const text = document.createElement('span');
  text.textContent = String(msg || '');
  const closeBtn = document.createElement('button');
  closeBtn.className = 'toast-close';
  closeBtn.type = 'button';
  closeBtn.setAttribute('aria-label', 'Dismiss');
  closeBtn.textContent = '\u00d7';

  const remove = () => {
    clearTimeout(timer);
    item.remove();
  };
  closeBtn.addEventListener('click', remove);
  item.append(text, closeBtn);
  container.appendChild(item);

  const duration = kind === 'error' ? 5200 : 3400;
  const timer = setTimeout(remove, duration);
}

const toastError = (msg) => toast(msg, 'error');
const toastSuccess = (msg) => toast(msg, 'success');
const toastWarn = (msg) => toast(msg, 'warn');

// --- Accessible Confirmation Modal ---
function showConfirmDialog({ title, message, confirmText, variant = 'danger' }) {
  const modal = $('confirm-modal');
  const titleEl = $('confirm-title');
  const msgEl = $('confirm-message');
  const okBtn = $('confirm-ok-btn');
  const cancelBtn = $('confirm-cancel-btn');

  if (activeConfirmResolve) {
    activeConfirmResolve(false);
    activeConfirmResolve = null;
  }

  titleEl.textContent = title || t('btn_confirm');
  msgEl.textContent = message || '';
  okBtn.textContent = confirmText || t('btn_confirm');
  okBtn.className = `btn ${variant === 'warn' ? 'warn' : 'danger'}`;
  cancelBtn.textContent = t('btn_cancel');
  modal.classList.remove('hidden');

  return new Promise((resolve) => {
    activeConfirmResolve = resolve;
    okBtn.focus();
  });
}

function closeConfirmDialog(accepted) {
  const modal = $('confirm-modal');
  modal.classList.add('hidden');
  if (activeConfirmResolve) {
    const fn = activeConfirmResolve;
    activeConfirmResolve = null;
    fn(accepted);
  }
}

$('confirm-ok-btn').addEventListener('click', () => closeConfirmDialog(true));
$('confirm-cancel-btn').addEventListener('click', () => closeConfirmDialog(false));
$('confirm-modal').addEventListener('click', (e) => {
  if (e.target === $('confirm-modal')) closeConfirmDialog(false);
});
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && activeConfirmResolve) {
    e.preventDefault();
    closeConfirmDialog(false);
  }
});

// --- UI State Helpers (Loading / Empty / Error / Busy Buttons) ---
function renderLoadingState(container, msgKey = 'loading') {
  container.replaceChildren();
  const box = document.createElement('div');
  box.className = 'loading-state';
  const spinner = document.createElement('span');
  spinner.className = 'spinner';
  spinner.setAttribute('aria-hidden', 'true');
  const span = document.createElement('span');
  span.textContent = t(msgKey);
  box.append(spinner, span);
  container.appendChild(box);
}

function renderEmptyState(container, msgKey) {
  container.replaceChildren();
  const box = document.createElement('div');
  box.className = 'empty-state';
  box.textContent = t(msgKey);
  container.appendChild(box);
}

function renderErrorState(container, errMsg, onRetry) {
  container.replaceChildren();
  const box = document.createElement('div');
  box.className = 'error-state';
  const span = document.createElement('span');
  span.textContent = t('load_failed', { err: errMsg });
  box.appendChild(span);
  if (typeof onRetry === 'function') {
    const retryBtn = document.createElement('button');
    retryBtn.className = 'btn sm';
    retryBtn.textContent = t('btn_retry');
    retryBtn.addEventListener('click', onRetry);
    box.appendChild(retryBtn);
  }
  container.appendChild(box);
}

async function withBusyButton(btn, fn) {
  if (!btn) return fn();
  if (btn.disabled) return;
  const origDisabled = btn.disabled;
  btn.disabled = true;
  btn.setAttribute('aria-busy', 'true');
  try {
    return await fn();
  } finally {
    btn.disabled = origDisabled;
    btn.removeAttribute('aria-busy');
  }
}

async function api(url, opts = {}) {
  const res = await fetch(url, {
    credentials: 'same-origin',
    headers:
      opts.body instanceof FormData || opts.raw
        ? opts.headers || {}
        : { 'Content-Type': 'application/json', ...(opts.headers || {}) },
    ...opts,
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
  return data;
}

async function boot() {
  applyLanguage(curLang);
  try {
    const status = await api('/api/auth/status');
    if (!status.authenticated) {
      $('login-view').classList.remove('hidden');
      $('app-view').classList.add('hidden');
      return;
    }
    $('login-view').classList.add('hidden');
    $('app-view').classList.remove('hidden');
    if (status.is_subserver) $('subserver-banner').classList.remove('hidden');
    connectConsole(true);
    pollMetrics();
    clearInterval(metricsTimer);
    metricsTimer = setInterval(pollMetrics, 2000);
    loadPlayers();
    loadConfig();
    loadFiles('');
    loadPlugins();
    loadBackups();
    loadTasks();
  } catch (e) {
    toastError(e.message || 'Failed to initialize panel');
  }
}

$('login-btn').onclick = async () => {
  $('login-err').textContent = '';
  await withBusyButton($('login-btn'), async () => {
    try {
      await api('/api/auth/login', {
        method: 'POST',
        body: JSON.stringify({ secret: qv('login-secret') }),
      });
      $('login-secret').value = '';
      boot();
    } catch (e) {
      $('login-err').textContent = e.message;
      toastError(e.message);
    }
  });
};
$('login-secret').onkeydown = (e) => {
  if (e.key === 'Enter') $('login-btn').click();
};
$('logout-btn').onclick = async () => {
  try {
    await api('/api/auth/logout', { method: 'POST' });
  } finally {
    location.reload();
  }
};

document.querySelectorAll('.tab').forEach((btn) => {
  btn.onclick = () => {
    document.querySelectorAll('.tab').forEach((b) => {
      b.classList.remove('active');
      b.setAttribute('aria-selected', 'false');
    });
    document.querySelectorAll('.panel').forEach((p) => p.classList.add('hidden'));
    btn.classList.add('active');
    btn.setAttribute('aria-selected', 'true');
    $('tab-' + btn.dataset.tab).classList.remove('hidden');
  };
});

// --- Dashboard Metrics ---
async function pollMetrics() {
  try {
    const m = await api('/api/metrics');
    metricsHadError = false;
    $('m-tps').textContent = Number(m.tps).toFixed(1);
    $('m-mspt').textContent = `${Number(m.mspt_avg).toFixed(1)} / ${Number(m.mspt_p95).toFixed(1)} / ${Number(m.mspt_p99).toFixed(1)} ms`;
    $('m-players').textContent = `${m.online_players} / ${m.max_players}`;
    $('m-uptime').textContent = t('uptime_fmt', {
      m: Math.floor(m.uptime_secs / 60),
      s: m.uptime_secs % 60,
    });
    $('m-cpu').textContent = `${Number(m.cpu_usage).toFixed(1)}%`;
    $('m-mem').textContent = `${m.memory_used_mb} / ${m.memory_total_mb} MiB`;
    $('m-disk').textContent = `${Number(m.disk_used_gb).toFixed(1)} / ${Number(m.disk_total_gb).toFixed(1)} GiB`;

    if (Array.isArray(m.history) && m.history.length > 0) {
      msptHistory = m.history
        .slice(-MAX_SPARK_POINTS)
        .map((p) => Number(p.mspt_avg) || 0);
    } else {
      msptHistory.push(Number(m.mspt_avg) || 0);
      if (msptHistory.length > MAX_SPARK_POINTS) msptHistory.shift();
    }
    renderSpark();
  } catch (e) {
    if (!metricsHadError) {
      metricsHadError = true;
      toastWarn(e.message || t('metrics_lost'));
    }
  }
}

function renderSpark() {
  const svg = $('sparkline');
  const empty = $('spark-empty');
  if (!msptHistory.length) {
    svg.classList.add('hidden');
    empty.classList.remove('hidden');
    return;
  }
  empty.classList.add('hidden');
  svg.classList.remove('hidden');
  const max = Math.max(50, ...msptHistory);
  const pts = msptHistory
    .map((v, i) => `${(i / Math.max(1, msptHistory.length - 1)) * 400},${95 - (v / max) * 85}`)
    .join(' ');
  svg.innerHTML = `<polyline fill="none" stroke="#f59e0b" stroke-width="2" points="${pts}" />`;
}

async function serverAction(action, btn) {
  if (action === 'stop' || action === 'restart') {
    const ok = await showConfirmDialog({
      title: action === 'stop' ? t('confirm_title_stop') : t('confirm_title_restart'),
      message: t('confirm_action', { action: action === 'stop' ? t('btn_stop') : t('btn_restart') }),
      confirmText: action === 'stop' ? t('btn_stop') : t('btn_restart'),
      variant: action === 'stop' ? 'danger' : 'warn',
    });
    if (!ok) return;
  }
  await withBusyButton(btn, async () => {
    try {
      const r = await api('/api/server/action', {
        method: 'POST',
        body: JSON.stringify({ action }),
      });
      toastSuccess(r.message || t('action_done'));
    } catch (e) {
      toastError(e.message);
    }
  });
}

// --- High-Frequency Batched Console Rendering ---
function updateConsoleMeta() {
  const countEl = $('console-line-count');
  if (countEl) countEl.textContent = `${consoleLineCount} / ${MAX_CONSOLE_DOM_LINES}`;
  const emptyEl = $('console-empty');
  if (emptyEl) emptyEl.classList.toggle('hidden', consoleLineCount > 0);
}

function enqueueConsoleLines(entries, replaceAll = false) {
  if (replaceAll) {
    pendingLogQueue = [];
    const box = $('console-output');
    box.replaceChildren();
    consoleLineCount = 0;
  }
  for (const item of entries) {
    pendingLogQueue.push(item);
  }
  if (pendingLogQueue.length > MAX_PENDING_LOG_QUEUE) {
    pendingLogQueue = pendingLogQueue.slice(-MAX_PENDING_LOG_QUEUE);
  }
  if (consoleRafId === null) {
    consoleRafId = requestAnimationFrame(flushConsoleLogs);
  }
}

function flushConsoleLogs() {
  consoleRafId = null;
  if (!pendingLogQueue.length) {
    updateConsoleMeta();
    return;
  }
  const box = $('console-output');
  const autoScroll = $('console-autoscroll')?.checked ?? true;
  const atBottom = box.scrollHeight - box.scrollTop - box.clientHeight <= 40;

  const batch = pendingLogQueue;
  pendingLogQueue = [];

  const toRender =
    batch.length > MAX_CONSOLE_DOM_LINES ? batch.slice(-MAX_CONSOLE_DOM_LINES) : batch;
  const frag = document.createDocumentFragment();
  for (const entry of toRender) {
    const div = document.createElement('div');
    div.className =
      entry.kind === 'warn'
        ? 'log-line log-warn'
        : entry.kind === 'err'
          ? 'log-line log-err'
          : 'log-line';
    div.textContent = entry.text;
    frag.appendChild(div);
  }
  box.appendChild(frag);
  consoleLineCount = box.childElementCount;

  while (consoleLineCount > MAX_CONSOLE_DOM_LINES && box.firstElementChild) {
    box.firstElementChild.remove();
    consoleLineCount -= 1;
  }

  updateConsoleMeta();

  if (autoScroll && atBottom) {
    box.scrollTop = box.scrollHeight;
    $('console-jump-btn')?.classList.add('hidden');
  } else if (!atBottom) {
    $('console-jump-btn')?.classList.remove('hidden');
  }
}

$('console-output').addEventListener('scroll', () => {
  const box = $('console-output');
  const atBottom = box.scrollHeight - box.scrollTop - box.clientHeight <= 40;
  $('console-jump-btn')?.classList.toggle('hidden', atBottom);
});

$('console-jump-btn').addEventListener('click', () => {
  const box = $('console-output');
  box.scrollTop = box.scrollHeight;
  $('console-jump-btn').classList.add('hidden');
});

$('console-clear-btn').addEventListener('click', () => {
  pendingLogQueue = [];
  $('console-output').replaceChildren();
  consoleLineCount = 0;
  updateConsoleMeta();
});

// --- WebSocket Connection & Reconnect UX ---
function updateWsStatusUi() {
  const pill = $('status-pill');
  const pillText = $('status-pill-text');
  const topReconnect = $('ws-reconnect-btn');
  const banner = $('console-ws-banner');
  const bannerText = $('console-ws-banner-text');

  if (!pill || !pillText) return;
  pill.className = `pill status-${wsState}`;

  let label = t('status_running');
  if (wsState === 'connecting') {
    label = t('status_connecting');
  } else if (wsState === 'reconnecting') {
    const secs = Math.max(1, Math.ceil((wsReconnectAt - Date.now()) / 1000));
    label = t('status_reconnecting_in', { s: secs });
  } else if (wsState === 'disconnected') {
    label = t('status_disconnected');
  }

  pillText.textContent = label;
  const showReconnect = wsState === 'reconnecting' || wsState === 'disconnected';
  topReconnect?.classList.toggle('hidden', !showReconnect);
  banner?.classList.toggle('hidden', !showReconnect);
  if (bannerText) bannerText.textContent = label;
}

function setWsState(nextState) {
  wsState = nextState;
  updateWsStatusUi();
}

function scheduleWsReconnect() {
  clearTimeout(wsReconnectTimer);
  clearInterval(wsCountdownTimer);
  const delay = wsRetryDelay;
  wsRetryDelay = Math.min(Math.round(wsRetryDelay * 1.5), 8000);
  wsReconnectAt = Date.now() + delay;
  setWsState('reconnecting');

  wsCountdownTimer = setInterval(() => {
    if (wsState !== 'reconnecting') {
      clearInterval(wsCountdownTimer);
      return;
    }
    updateWsStatusUi();
  }, 500);

  wsReconnectTimer = setTimeout(() => {
    clearInterval(wsCountdownTimer);
    connectConsole(false);
  }, delay);
}

function connectConsole(manual = false) {
  clearTimeout(wsReconnectTimer);
  clearInterval(wsCountdownTimer);
  wsReconnectTimer = null;
  if (manual) wsRetryDelay = 1000;

  if (ws) {
    ws.onopen = ws.onclose = ws.onerror = ws.onmessage = null;
    try { ws.close(); } catch {}
    ws = null;
  }

  setWsState('connecting');
  const proto = location.protocol === 'https:' ? 'wss' : 'ws';
  const socket = new WebSocket(`${proto}://${location.host}/ws/console`);
  ws = socket;

  socket.onopen = () => {
    if (ws !== socket) return;
    wsRetryDelay = 1000;
    setWsState('connected');
  };

  socket.onmessage = (ev) => {
    if (ws !== socket) return;
    try {
      const msg = JSON.parse(ev.data);
      if (msg.type === 'history' && Array.isArray(msg.lines)) {
        const mapped = msg.lines.map((line) => ({ text: String(line), kind: 'log' }));
        enqueueConsoleLines(mapped, true);
      } else if (msg.type === 'log') {
        enqueueConsoleLines([{ text: String(msg.line ?? ''), kind: 'log' }], false);
      } else if (msg.type === 'lagged') {
        const n = Number(msg.skipped) || 0;
        const notice = t('console_lagged_line', { n });
        enqueueConsoleLines([{ text: notice, kind: 'warn' }], false);
      } else if (msg.type === 'error') {
        const errText = String(msg.message || 'Console error');
        enqueueConsoleLines([{ text: `[Error] ${errText}`, kind: 'err' }], false);
        toastError(errText);
      }
    } catch {}
  };

  socket.onerror = () => {
    if (ws !== socket) return;
    setWsState('disconnected');
    try { socket.close(); } catch {}
  };

  socket.onclose = () => {
    if (ws !== socket) return;
    ws = null;
    scheduleWsReconnect();
  };
}

$('ws-reconnect-btn').addEventListener('click', () => connectConsole(true));
$('console-reconnect-btn').addEventListener('click', () => connectConsole(true));
window.addEventListener('online', () => {
  if (!$('app-view').classList.contains('hidden') && wsState !== 'connected') {
    connectConsole(true);
  }
});

function sendConsoleCmd(cmd) {
  if (!cmd || !ws || ws.readyState !== 1) return false;
  ws.send(JSON.stringify({ command: cmd }));
  return true;
}

$('console-send').onclick = () => {
  const cmd = qv('console-cmd');
  if (!cmd) return;
  if (!sendConsoleCmd(cmd)) {
    toastError(t('console_disconnected'));
    return;
  }
  $('console-cmd').value = '';
};
$('console-cmd').onkeydown = (e) => {
  if (e.key === 'Enter') $('console-send').click();
};

function runCmd(cmd) {
  if (!cmd || !cmd.trim()) return;
  if (!ws || ws.readyState !== 1) {
    toastError(t('console_disconnected'));
    return;
  }
  sendConsoleCmd(cmd);
  toastSuccess(t('cmd_sent', { cmd }));
}

async function runQuickPlayerCmd(prefix) {
  const player = qv('quick-player');
  if (!player) {
    toastWarn(t('enter_player_name'));
    return;
  }
  const cmd = `${prefix} ${player}`;
  if (prefix === 'kick' || prefix === 'ban') {
    const ok = await showConfirmDialog({
      title: t('confirm_player_action_title'),
      message: t('confirm_player_action', { cmd }),
      confirmText: prefix === 'ban' ? t('btn_ban') : t('btn_kick'),
      variant: 'danger',
    });
    if (!ok) return;
  }
  runCmd(cmd);
}

// --- Players ---
async function loadPlayers() {
  const list = $('players-list');
  renderLoadingState(list, 'loading_players');
  try {
    const r = await api('/api/rpc', {
      method: 'POST',
      body: JSON.stringify({ method: 'minecraft:players' }),
    });
    if (r.error) {
      throw new Error(r.error.data || r.error.message || 'RPC error');
    }
    const players = Array.isArray(r.result) ? r.result : [];
    list.replaceChildren();
    if (!players.length) {
      renderEmptyState(list, 'no_players');
      return;
    }
    for (const p of players) {
      const item = document.createElement('div');
      item.className = 'list-item';
      const span = document.createElement('span');
      span.className = 'list-item-main';
      span.textContent = p.name;
      const btn = document.createElement('button');
      btn.className = 'btn sm danger';
      btn.textContent = t('btn_kick');
      btn.addEventListener('click', async () => {
        const cmd = 'kick ' + p.name;
        const ok = await showConfirmDialog({
          title: t('confirm_player_action_title'),
          message: t('confirm_player_action', { cmd }),
          confirmText: t('btn_kick'),
          variant: 'danger',
        });
        if (ok) runCmd(cmd);
      });
      item.append(span, btn);
      list.appendChild(item);
    }
  } catch (e) {
    renderErrorState(list, e.message, loadPlayers);
    toastError(e.message);
  }
}

// --- Settings & Raw Config ---
async function loadConfig() {
  const badge = $('config-loading-badge');
  badge?.classList.remove('hidden');
  try {
    const [s, raw] = await Promise.all([api('/api/config/summary'), api('/api/config/raw')]);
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
    $('raw-toml').value = raw.content;
  } catch (e) {
    toastError(e.message);
  } finally {
    badge?.classList.add('hidden');
  }
}

function parseFiniteNum(id, label) {
  const raw = qv(id);
  if (raw === '') throw new Error(t('field_empty', { label }));
  const num = Number(raw);
  if (!Number.isFinite(num)) throw new Error(t('field_invalid_num', { label }));
  return num;
}

async function saveSummary(btn) {
  await withBusyButton(btn, async () => {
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
      toastSuccess(r.message);
      loadConfig();
    } catch (e) {
      toastError(e.message);
    }
  });
}

async function saveRawToml(btn) {
  const ok = await showConfirmDialog({
    title: t('confirm_overwrite_toml_title'),
    message: t('confirm_overwrite_toml'),
    confirmText: t('btn_save_toml'),
    variant: 'warn',
  });
  if (!ok) return;
  await withBusyButton(btn, async () => {
    try {
      await api('/api/config/raw', {
        method: 'PUT',
        body: JSON.stringify({ content: $('raw-toml').value }),
      });
      toastSuccess(t('toml_saved'));
    } catch (e) {
      toastError(e.message);
    }
  });
}

async function setPassword(btn) {
  await withBusyButton(btn, async () => {
    try {
      await api('/api/auth/password', {
        method: 'POST',
        body: JSON.stringify({ password: $('new-pass').value }),
      });
      $('new-pass').value = '';
      toastSuccess(t('pass_updated'));
    } catch (e) {
      toastError(e.message);
    }
  });
}

// --- Files & Plugins ---
async function loadFiles(dir) {
  curDir = dir;
  $('cur-path').textContent = '/' + dir;
  const list = $('files-list');
  renderLoadingState(list, 'loading_files');
  try {
    const r = await api('/api/files/list?path=' + encodeURIComponent(dir));
    curDirEntries = Array.isArray(r.entries) ? r.entries : [];
    list.replaceChildren();
    if (!curDirEntries.length) {
      renderEmptyState(list, 'empty_dir');
      return;
    }
    for (const e of curDirEntries) {
      const item = document.createElement('div');
      item.className = 'list-item';
      const span = document.createElement('span');
      span.className = 'list-item-main list-item-clickable';
      span.textContent = `${e.is_dir ? '[DIR] ' : ''}${e.name}`;
      span.addEventListener('click', () => (e.is_dir ? loadFiles(e.path) : openFile(e.path)));
      const btn = document.createElement('button');
      btn.className = 'btn sm danger';
      btn.textContent = t('btn_del');
      btn.addEventListener('click', () => delFile(e.path));
      item.append(span, btn);
      list.appendChild(item);
    }
  } catch (e) {
    curDirEntries = [];
    renderErrorState(list, e.message, () => loadFiles(dir));
    toastError(e.message);
  }
}

function goUpDir() {
  if (!curDir) return;
  const parts = curDir.split('/').filter(Boolean);
  parts.pop();
  loadFiles(parts.join('/'));
}

async function openFile(path) {
  $('edit-file-path').textContent = `${path} (${t('loading')})`;
  try {
    const r = await api('/api/files/read?path=' + encodeURIComponent(path));
    curEditFile = path;
    $('edit-file-path').textContent = path;
    $('file-editor').value = r.content;
    $('btn-save-file').disabled = false;
  } catch (e) {
    if (!curEditFile) $('edit-file-path').textContent = t('editor_placeholder');
    else $('edit-file-path').textContent = curEditFile;
    toastError(e.message);
  }
}

async function saveCurrentFile(btn) {
  if (!curEditFile) return;
  const ok = await showConfirmDialog({
    title: t('confirm_overwrite_file_title'),
    message: t('confirm_overwrite_file', { path: curEditFile }),
    confirmText: t('btn_save_file'),
    variant: 'warn',
  });
  if (!ok) return;
  await withBusyButton(btn, async () => {
    try {
      await api('/api/files/write', {
        method: 'PUT',
        body: JSON.stringify({ path: curEditFile, content: $('file-editor').value }),
      });
      toastSuccess(t('file_saved'));
    } catch (e) {
      toastError(e.message);
    }
  });
}

async function uploadSelected(btn) {
  const input = $('upload-file');
  if (!input.files.length) {
    toastWarn(t('select_file_first'));
    return;
  }
  const f = input.files[0];
  const dest = curDir ? `${curDir}/${f.name}` : f.name;
  const alreadyExists = curDirEntries.some((e) => !e.is_dir && e.name === f.name);
  if (alreadyExists) {
    const ok = await showConfirmDialog({
      title: t('confirm_overwrite_file_title'),
      message: t('confirm_overwrite_file', { path: dest }),
      confirmText: t('btn_upload'),
      variant: 'warn',
    });
    if (!ok) return;
  }
  await withBusyButton(btn, async () => {
    try {
      const qs =
        'path=' + encodeURIComponent(dest) + (alreadyExists ? '&overwrite=true' : '');
      await api('/api/files/upload?' + qs, {
        method: 'POST',
        body: await f.arrayBuffer(),
        raw: true,
      });
      input.value = '';
      toastSuccess(t('upload_ok', { dest }));
      loadFiles(curDir);
      loadPlugins();
    } catch (e) {
      toastError(e.message);
    }
  });
}

async function delFile(path) {
  const ok = await showConfirmDialog({
    title: t('confirm_del_file_title'),
    message: t('confirm_del_file', { path }),
    confirmText: t('btn_del'),
    variant: 'danger',
  });
  if (!ok) return;
  try {
    await api('/api/files/delete?path=' + encodeURIComponent(path), { method: 'DELETE' });
    if (curEditFile === path) {
      curEditFile = '';
      $('edit-file-path').textContent = t('editor_placeholder');
      $('file-editor').value = '';
      $('btn-save-file').disabled = true;
    }
    toastSuccess(t('file_deleted', { path }));
    loadFiles(curDir);
  } catch (e) {
    toastError(e.message);
  }
}

async function loadPlugins() {
  const list = $('plugins-list');
  renderLoadingState(list, 'loading_plugins');
  try {
    const r = await api('/api/plugins');
    list.replaceChildren();
    if (!r.plugins.length) {
      renderEmptyState(list, 'no_plugins');
      return;
    }
    for (const p of r.plugins) {
      const item = document.createElement('div');
      item.className = 'list-item';
      const span = document.createElement('span');
      span.className = 'list-item-main';
      span.textContent = `${p.name} (${p.enabled ? t('plugin_enabled') : t('plugin_disabled')})`;
      const btn = document.createElement('button');
      btn.className = 'btn sm';
      btn.textContent = p.enabled ? t('btn_disable') : t('btn_enable');
      btn.addEventListener('click', () => togglePlugin(p.name, !p.enabled, btn));
      item.append(span, btn);
      list.appendChild(item);
    }
  } catch (e) {
    renderErrorState(list, e.message, loadPlugins);
    toastError(e.message);
  }
}

async function togglePlugin(name, enabled, btn) {
  await withBusyButton(btn, async () => {
    try {
      await api('/api/plugins/toggle', {
        method: 'POST',
        body: JSON.stringify({ name, enabled }),
      });
      toastSuccess(t('plugin_updated'));
      loadPlugins();
    } catch (e) {
      toastError(e.message);
    }
  });
}

// --- Backups & Tasks ---
async function loadBackups() {
  const list = $('backups-list');
  renderLoadingState(list, 'loading_backups');
  try {
    const r = await api('/api/backups');
    list.replaceChildren();
    if (!r.backups.length) {
      renderEmptyState(list, 'no_backups');
      return;
    }
    for (const b of r.backups) {
      const item = document.createElement('div');
      item.className = 'list-item';
      const span = document.createElement('span');
      span.className = 'list-item-main';
      span.textContent = `${b.name} (${(b.size / 1048576).toFixed(2)} MiB)`;
      const row = document.createElement('div');
      row.className = 'btn-row';
      row.style.margin = '0';
      const restoreBtn = document.createElement('button');
      restoreBtn.className = 'btn sm warn';
      restoreBtn.textContent = t('btn_restore');
      restoreBtn.addEventListener('click', () => restoreBackup(b.name, restoreBtn));
      const delBtn = document.createElement('button');
      delBtn.className = 'btn sm danger';
      delBtn.textContent = t('btn_del');
      delBtn.addEventListener('click', () => deleteBackup(b.name, delBtn));
      row.append(restoreBtn, delBtn);
      item.append(span, row);
      list.appendChild(item);
    }
  } catch (e) {
    renderErrorState(list, e.message, loadBackups);
    toastError(e.message);
  }
}

async function createBackup(btn) {
  await withBusyButton(btn, async () => {
    toast(t('backup_creating'), 'info');
    try {
      await api('/api/backups', { method: 'POST' });
      toastSuccess(t('backup_created'));
      loadBackups();
    } catch (e) {
      toastError(e.message);
    }
  });
}

async function restoreBackup(name, btn) {
  const ok = await showConfirmDialog({
    title: t('confirm_restore_title'),
    message: t('confirm_restore', { name }),
    confirmText: t('btn_restore'),
    variant: 'warn',
  });
  if (!ok) return;
  await withBusyButton(btn, async () => {
    try {
      const r = await api('/api/backups/restore', {
        method: 'POST',
        body: JSON.stringify({ name }),
      });
      toastSuccess(r.message);
    } catch (e) {
      toastError(e.message);
    }
  });
}

async function deleteBackup(name, btn) {
  const ok = await showConfirmDialog({
    title: t('confirm_del_backup_title'),
    message: t('confirm_del_backup', { name }),
    confirmText: t('btn_del'),
    variant: 'danger',
  });
  if (!ok) return;
  await withBusyButton(btn, async () => {
    try {
      await api('/api/backups/delete?name=' + encodeURIComponent(name), { method: 'DELETE' });
      toastSuccess(t('backup_deleted', { name }));
      loadBackups();
    } catch (e) {
      toastError(e.message);
    }
  });
}

async function loadTasks() {
  const list = $('tasks-list');
  renderLoadingState(list, 'loading_tasks');
  try {
    const r = await api('/api/tasks');
    list.replaceChildren();
    if (!r.tasks.length) {
      renderEmptyState(list, 'no_tasks');
      return;
    }
    for (const tsk of r.tasks) {
      const item = document.createElement('div');
      item.className = 'list-item';
      const span = document.createElement('span');
      span.className = 'list-item-main';
      const sched =
        tsk.interval_minutes > 0
          ? t('sched_every', { n: tsk.interval_minutes })
          : t('sched_daily', { t: tsk.daily_hhmm });
      span.textContent = `${tsk.name} [${tsk.action}] (${sched})`;
      const btn = document.createElement('button');
      btn.className = 'btn sm danger';
      btn.textContent = t('btn_del');
      btn.addEventListener('click', () => delTask(tsk.id, tsk.name, btn));
      item.append(span, btn);
      list.appendChild(item);
    }
  } catch (e) {
    renderErrorState(list, e.message, loadTasks);
    toastError(e.message);
  }
}

async function addTask(btn) {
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
  await withBusyButton(btn, async () => {
    try {
      await api('/api/tasks', { method: 'POST', body: JSON.stringify(task) });
      $('t-name').value = '';
      $('t-payload').value = '';
      toastSuccess(t('task_added'));
      loadTasks();
    } catch (e) {
      toastError(e.message);
    }
  });
}

async function delTask(id, name, btn) {
  const ok = await showConfirmDialog({
    title: t('confirm_del_task_title'),
    message: t('confirm_del_task', { name: name || id }),
    confirmText: t('btn_del'),
    variant: 'danger',
  });
  if (!ok) return;
  await withBusyButton(btn, async () => {
    try {
      await api('/api/tasks/delete?id=' + encodeURIComponent(id), { method: 'DELETE' });
      toastSuccess(t('task_deleted'));
      loadTasks();
    } catch (e) {
      toastError(e.message);
    }
  });
}

updateConsoleMeta();
boot();
