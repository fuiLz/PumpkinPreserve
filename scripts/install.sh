#!/usr/bin/env bash
set -euo pipefail

# PumpkinPreserve Linux one-line installer & management script
# Repository: https://github.com/fuiLz/PumpkinPreserve

REPO="fuiLz/PumpkinPreserve"
SERVICE_NAME="pumpkin"
CTL_BIN="/usr/local/bin/pumpkin-ctl"
CTL_CONF="/etc/pumpkin-ctl.conf"
PUMPKIN_USER="pumpkin"

INSTALL_DIR="/opt/pumpkin"
MODE=""
VERSION="latest"
MIRROR="${GITHUB_MIRROR:-}"
SERVER_PORT="25565"
PANEL_PORT="25590"
ACTION="install"

# Wizard defaults
ENABLE_PANEL="true"
STRICT_SERIAL_TICK_ORDER="true"
ACCEPTS_TRANSFERS="false"
KNOCKBACK_REACH="4.0"
DRY_RUN="false"

TMP_DIR=""

cleanup() {
  if [[ -n "${TMP_DIR}" && -d "${TMP_DIR}" ]]; then
    rm -rf "${TMP_DIR}"
  fi
}

log_info() {
  printf '[INFO] %s\n' "$*"
}

log_warn() {
  printf '[WARN] %s\n' "$*" >&2
}

log_err() {
  printf '[ERROR] %s\n' "$*" >&2
}

die() {
  log_err "$*"
  exit 1
}

usage() {
  cat <<'EOF'
PumpkinPreserve Linux One-Line Installer & Management Script

Usage:
  install.sh [options]

Options:
  --dir <path>              Installation directory (default: /opt/pumpkin)
  --mode <standalone|subserver>
                            Server mode: standalone or proxy subserver
  --version <tag|latest>    Release tag to install, e.g. v0.1.0 (default: latest)
  --mirror <url-prefix>     GitHub download mirror prefix (also supports GITHUB_MIRROR env var)
  --port <port>             Minecraft Java listen port (default: 25565)
  --panel-port <port>       Built-in Web Panel localhost port (default: 25590)
  --dry-run                 Validate arguments and print the resolved configuration without modifying the system
  --action <action>         Action to perform:
                            install | start | stop | restart | status |
                            update | logs | panel-info | uninstall
                            (default: install)
  -h, --help                Show this help message
EOF
}

has_tty() {
  [[ -z "${PUMPKIN_NONINTERACTIVE:-}" && -r /dev/tty && -w /dev/tty ]]
}

prompt_read() {
  local prompt_msg="$1"
  local default_val="$2"
  local reply=""

  if has_tty; then
    printf '%s' "${prompt_msg}" > /dev/tty
    if IFS= read -r reply < /dev/tty; then
      reply="${reply#"${reply%%[![:space:]]*}"}"
      reply="${reply%"${reply##*[![:space:]]}"}"
      if [[ -n "${reply}" ]]; then
        printf '%s' "${reply}"
        return 0
      fi
    fi
  fi
  printf '%s' "${default_val}"
}

require_linux() {
  if [[ "$(uname -s)" != "Linux" ]]; then
    die "This script only supports Linux. On Windows, download pumpkin-X64-Windows.exe from GitHub Releases and double-click it."
  fi
}

require_root() {
  if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
    die "This operation requires root privileges. Please re-run with sudo."
  fi
}

require_cmd() {
  local cmd="$1"
  command -v "${cmd}" >/dev/null 2>&1 || die "Missing required command: ${cmd}. Please install it and retry."
}

validate_port() {
  local port="$1"
  local label="$2"
  if [[ ! "${port}" =~ ^[0-9]+$ ]] || (( port < 1 || port > 65535 )); then
    die "${label} must be an integer between 1 and 65535 (got: ${port})"
  fi
}

normalize_mirror() {
  local m="$1"
  m="${m%/}"
  printf '%s' "${m}"
}

build_download_url() {
  local raw_url="$1"
  local m
  m="$(normalize_mirror "${MIRROR}")"
  if [[ -n "${m}" ]]; then
    printf '%s/%s' "${m}" "${raw_url}"
  else
    printf '%s' "${raw_url}"
  fi
}

detect_binary_name() {
  local arch
  arch="$(uname -m)"
  case "${arch}" in
    x86_64|amd64)
      # Detect x86-64-v3 core ISA extensions (AVX2 / BMI1 / BMI2 / FMA / MOVBE)
      if [[ -r /proc/cpuinfo ]] \
        && grep -m1 -qE '^flags[[:space:]]*:.*\bavx2\b' /proc/cpuinfo \
        && grep -m1 -qE '^flags[[:space:]]*:.*\bbmi1\b' /proc/cpuinfo \
        && grep -m1 -qE '^flags[[:space:]]*:.*\bbmi2\b' /proc/cpuinfo \
        && grep -m1 -qE '^flags[[:space:]]*:.*\bfma\b' /proc/cpuinfo \
        && grep -m1 -qE '^flags[[:space:]]*:.*\bmovbe\b' /proc/cpuinfo; then
        printf 'pumpkin-X64-v3-Linux'
      else
        printf 'pumpkin-X64-Linux'
      fi
      ;;
    aarch64|arm64)
      printf 'pumpkin-ARM64-Linux'
      ;;
    *)
      die "Unsupported CPU architecture: ${arch} (only x86_64 and aarch64/arm64 are supported)."
      ;;
  esac
}

detect_server_ip() {
  local ip=""
  if command -v hostname >/dev/null 2>&1; then
    ip="$(hostname -I 2>/dev/null | awk '{print $1}' || true)"
  fi
  if [[ -z "${ip}" ]] && command -v ip >/dev/null 2>&1; then
    ip="$(ip route get 1.1.1.1 2>/dev/null | awk '/src/ {for(i=1;i<=NF;i++) if($i=="src") {print $(i+1); exit}}' || true)"
  fi
  if [[ -z "${ip}" ]]; then
    ip="<server-ip>"
  fi
  printf '%s' "${ip}"
}

generate_token() {
  if command -v openssl >/dev/null 2>&1; then
    openssl rand -hex 24
  elif [[ -r /dev/urandom ]]; then
    od -An -tx1 -N 24 /dev/urandom | tr -d ' \n'
  else
    date +%s%N | sha256sum | cut -c1-48
  fi
}

download_file() {
  local url="$1"
  local dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 --connect-timeout 15 -o "${dest}" "${url}"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "${dest}" "${url}"
  else
    die "Neither curl nor wget was found; cannot download files."
  fi
}

verify_sha256() {
  local file_path="$1"
  local checksums_path="$2"
  local file_name="$3"

  local expected
  expected="$(awk -v name="${file_name}" '{
    f=$2; sub(/^\*/, "", f); sub(/^.*\//, "", f);
    if (f == name) { print tolower($1); exit }
  }' "${checksums_path}")"

  if [[ -z "${expected}" ]]; then
    die "No checksum entry found for ${file_name} in checksums.sha256; aborting installation."
  fi

  local actual=""
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "${file_path}" | awk '{print tolower($1)}')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "${file_path}" | awk '{print tolower($1)}')"
  else
    die "Neither sha256sum nor shasum was found; cannot verify download integrity."
  fi

  if [[ "${actual}" != "${expected}" ]]; then
    die "SHA256 verification failed! Expected ${expected}, got ${actual}."
  fi
  log_info "SHA256 verified: ${file_name}"
}

download_and_install_binary() {
  local bin_name
  bin_name="$(detect_binary_name)"
  log_info "Detected architecture; downloading binary: ${bin_name}"

  local base_url
  if [[ "${VERSION}" == "latest" ]]; then
    base_url="https://github.com/${REPO}/releases/latest/download"
  else
    base_url="https://github.com/${REPO}/releases/download/${VERSION}"
  fi

  local bin_url sum_url
  bin_url="$(build_download_url "${base_url}/${bin_name}")"
  sum_url="$(build_download_url "${base_url}/checksums.sha256")"

  TMP_DIR="$(mktemp -d)"
  trap cleanup EXIT

  log_info "Downloading ${bin_name}..."
  download_file "${bin_url}" "${TMP_DIR}/${bin_name}" || die "Failed to download ${bin_url}. If GitHub access is slow or restricted, pass --mirror."

  log_info "Downloading checksums.sha256..."
  download_file "${sum_url}" "${TMP_DIR}/checksums.sha256" || die "Failed to download ${sum_url}."

  verify_sha256 "${TMP_DIR}/${bin_name}" "${TMP_DIR}/checksums.sha256" "${bin_name}"

  mkdir -p "${INSTALL_DIR}"
  install -m 0755 "${TMP_DIR}/${bin_name}" "${INSTALL_DIR}/pumpkin.new"
  mv -f "${INSTALL_DIR}/pumpkin.new" "${INSTALL_DIR}/pumpkin"
  log_info "Binary atomically installed to ${INSTALL_DIR}/pumpkin"
}

ensure_pumpkin_user() {
  if ! id -u "${PUMPKIN_USER}" >/dev/null 2>&1; then
    local nologin_shell="/usr/sbin/nologin"
    if [[ ! -x "${nologin_shell}" ]]; then
      nologin_shell="/sbin/nologin"
    fi
    if [[ ! -x "${nologin_shell}" ]]; then
      nologin_shell="/bin/false"
    fi
    useradd --system --no-create-home --shell "${nologin_shell}" "${PUMPKIN_USER}"
    log_info "Created dedicated low-privilege system user: ${PUMPKIN_USER}"
  fi
  chown -R "${PUMPKIN_USER}:${PUMPKIN_USER}" "${INSTALL_DIR}"
}

run_as_pumpkin() {
  local cmd_str="$1"
  if command -v runuser >/dev/null 2>&1; then
    runuser -u "${PUMPKIN_USER}" -- sh -c "${cmd_str}"
  elif command -v su >/dev/null 2>&1; then
    su -s /bin/sh "${PUMPKIN_USER}" -c "${cmd_str}"
  else
    sh -c "${cmd_str}"
  fi
}

# Set a root-level key in pumpkin.toml (before the first [section])
toml_set_root_key() {
  local file="$1"
  local key="$2"
  local val="$3"
  local tmp="${file}.tmp"

  awk -v k="${key}" -v v="${val}" '
    BEGIN { done = 0; in_section = 0 }
    /^[[:space:]]*\[/ {
      if (!in_section && !done) {
        print k " = " v
        done = 1
      }
      in_section = 1
    }
    {
      if (!in_section && $0 ~ "^[[:space:]]*" k "[[:space:]]*=") {
        print k " = " v
        done = 1
      } else {
        print $0
      }
    }
    END {
      if (!done) {
        print k " = " v
      }
    }
  ' "${file}" > "${tmp}"
  mv -f "${tmp}" "${file}"
}

# Set a key inside [section]; append the section if it does not exist
toml_set_section_key() {
  local file="$1"
  local section="$2"
  local key="$3"
  local val="$4"
  local tmp="${file}.tmp"

  awk -v sec="${section}" -v k="${key}" -v v="${val}" '
    BEGIN { in_sec = 0; found_sec = 0; done = 0 }
    /^[[:space:]]*\[/ {
      if (in_sec && !done) {
        print k " = " v
        done = 1
      }
      line_trim = $0
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", line_trim)
      if (line_trim == "[" sec "]") {
        in_sec = 1
        found_sec = 1
      } else {
        in_sec = 0
      }
      print $0
      next
    }
    {
      if (in_sec && $0 ~ "^[[:space:]]*" k "[[:space:]]*=") {
        print k " = " v
        done = 1
      } else {
        print $0
      }
    }
    END {
      if (in_sec && !done) {
        print k " = " v
        done = 1
      }
      if (!found_sec) {
        print ""
        print "[" sec "]"
        print k " = " v
      }
    }
  ' "${file}" > "${tmp}"
  mv -f "${tmp}" "${file}"
}

# Read a key value from [section] (stripping surrounding quotes and whitespace)
toml_get_section_key() {
  local file="$1"
  local section="$2"
  local key="$3"

  [[ -f "${file}" ]] || return 0
  awk -v sec="${section}" -v k="${key}" '
    BEGIN { in_sec = 0 }
    /^[[:space:]]*\[/ {
      line_trim = $0
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", line_trim)
      in_sec = (line_trim == "[" sec "]")
      next
    }
    in_sec && $0 ~ "^[[:space:]]*" k "[[:space:]]*=" {
      val = $0
      sub(/^[^=]*=[[:space:]]*/, "", val)
      sub(/[[:space:]]*#.*$/, "", val)
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", val)
      gsub(/^"|"$/, "", val)
      print val
      exit
    }
  ' "${file}"
}

toml_section_has_key() {
  local file="$1"
  local section="$2"
  local key="$3"

  [[ -f "${file}" ]] || return 1
  awk -v sec="${section}" -v k="${key}" '
    BEGIN { in_sec = 0; found = 0 }
    /^[[:space:]]*\[/ {
      line_trim = $0
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", line_trim)
      in_sec = (line_trim == "[" sec "]")
      next
    }
    in_sec && $0 ~ "^[[:space:]]*" k "[[:space:]]*=" {
      found = 1
      exit
    }
    END { exit (found ? 0 : 1) }
  ' "${file}"
}

run_wizard() {
  if ! has_tty; then
    if [[ -z "${MODE}" ]]; then
      MODE="standalone"
    fi
    if [[ "${MODE}" == "subserver" ]]; then
      ENABLE_PANEL="false"
    else
      ENABLE_PANEL="true"
    fi
    log_info "Running in non-interactive mode with safe defaults (mode=${MODE}, panel=${ENABLE_PANEL}, strict_serial_tick_order=${STRICT_SERIAL_TICK_ORDER}, accepts_transfers=${ACCEPTS_TRANSFERS}, knockback_reach=${KNOCKBACK_REACH})."
    return 0
  fi

  cat > /dev/tty <<'EOF'

============================================================
        PumpkinPreserve Interactive Setup Wizard
  (Press Enter to accept the recommended default for any step)
============================================================
EOF

  # 1. Server mode
  if [[ -z "${MODE}" ]]; then
    cat > /dev/tty <<'EOF'

[1/4] Choose server mode:
  1) Standalone server (default, recommended for beginners) -- enables the built-in Web Panel (localhost-only, secure)
  2) Proxy sub-server (Velocity / BungeeCord backend) -- disables the built-in Web Panel and enables proxy forwarding
EOF
    local mode_choice
    mode_choice="$(prompt_read "Enter choice [1-2] (default 1): " "1")"
    case "${mode_choice}" in
      2|subserver)
        MODE="subserver"
        ;;
      *)
        MODE="standalone"
        ;;
    esac
  fi

  if [[ "${MODE}" == "subserver" ]]; then
    ENABLE_PANEL="false"
    cat > /dev/tty <<'EOF'
  -> Selected [Proxy Sub-Server]: setting networking.proxy.enabled = true and disabling the built-in Web Panel by default.
     (Note: Running the embedded panel on backend sub-servers is not recommended; you can still enable it later under [panel] in pumpkin.toml.)
EOF
  else
    ENABLE_PANEL="true"
    printf '  -> Selected [Standalone Server]: enabling the built-in Web Panel on 127.0.0.1:%s.\n' "${PANEL_PORT}" > /dev/tty
  fi

  # 2. Tick execution order
  cat > /dev/tty <<'EOF'

[2/4] Choose world tick execution order (parity.strict_serial_tick_order):
  1) Strict serial order (true, default) -- closest to vanilla redstone/technical behavior; may use more single-core CPU on huge farm servers
  2) Parallel across cores (false) -- higher throughput on large servers; extremely order-sensitive contraptions may occasionally vary
EOF
  local tick_choice
  tick_choice="$(prompt_read "Enter choice [1-2] (default 1): " "1")"
  case "${tick_choice}" in
    2|false)
      STRICT_SERIAL_TICK_ORDER="false"
      ;;
    *)
      STRICT_SERIAL_TICK_ORDER="true"
      ;;
  esac

  # 3. Cross-server transfers
  cat > /dev/tty <<'EOF'

[3/4] Allow direct cross-server player transfers (accepts_transfers):
  1) Disabled (false, default) -- safer for standard standalone servers
  2) Enabled (true) -- allow other Minecraft servers to transfer players directly here (for multi-server networks/lobbies)
EOF
  local transfer_choice
  transfer_choice="$(prompt_read "Enter choice [1-2] (default 1): " "1")"
  case "${transfer_choice}" in
    2|true)
      ACCEPTS_TRANSFERS="true"
      ;;
    *)
      ACCEPTS_TRANSFERS="false"
      ;;
  esac

  # 4. Entity knockback safety radius
  cat > /dev/tty <<'EOF'

[4/4] Set entity knockback safety radius (world.entity_islands.knockback_reach):
  Note: Block radius used to group entities into the same parallel simulation island. Too small a value can cause ordering glitches on TNT cannons.
  1) 4.0 (default, lightweight for standard survival)
  2) 16.0 (recommended for TNT cannons and long-range knockback contraptions)
  3) Custom number (e.g. 24.0)
EOF
  local kb_choice
  kb_choice="$(prompt_read "Enter choice [1-3] (default 1): " "1")"
  case "${kb_choice}" in
    2)
      KNOCKBACK_REACH="16.0"
      ;;
    3)
      local custom_kb
      custom_kb="$(prompt_read "Enter a non-negative number (e.g. 16.0, press Enter for 16.0): " "16.0")"
      if [[ "${custom_kb}" =~ ^[0-9]+(\.[0-9]+)?$ ]]; then
        if [[ "${custom_kb}" != *.* ]]; then
          custom_kb="${custom_kb}.0"
        fi
        KNOCKBACK_REACH="${custom_kb}"
      else
        log_warn "Invalid number format; falling back to 16.0."
        KNOCKBACK_REACH="16.0"
      fi
      ;;
    *)
      KNOCKBACK_REACH="4.0"
      ;;
  esac
}

init_and_patch_config() {
  local config_file="${INSTALL_DIR}/pumpkin.toml"

  if [[ ! -f "${config_file}" ]]; then
    log_info "Generating default configuration at ${config_file}..."
    run_as_pumpkin "cd '${INSTALL_DIR}' && ./pumpkin --init-settings" || die "Failed to run ./pumpkin --init-settings."
  else
    log_info "Existing configuration found at ${config_file}; preserving existing settings and updating selected options."
  fi

  [[ -f "${config_file}" ]] || touch "${config_file}"

  # 1. Root config: accepts_transfers
  toml_set_root_key "${config_file}" "accepts_transfers" "${ACCEPTS_TRANSFERS}"

  # 2. [parity] strict_serial_tick_order
  toml_set_section_key "${config_file}" "parity" "strict_serial_tick_order" "${STRICT_SERIAL_TICK_ORDER}"

  # 3. [world.entity_islands] knockback_reach
  toml_set_section_key "${config_file}" "world.entity_islands" "knockback_reach" "${KNOCKBACK_REACH}"

  # 4. [networking.java] address
  toml_set_section_key "${config_file}" "networking.java" "address" "\"0.0.0.0:${SERVER_PORT}\""

  # 5. [networking.proxy] (only enabled in subserver mode)
  if [[ "${MODE}" == "subserver" ]]; then
    toml_set_section_key "${config_file}" "networking.proxy" "enabled" "true"
  fi

  # 6. [panel] enabled, prompted, address, and token
  toml_set_section_key "${config_file}" "panel" "enabled" "${ENABLE_PANEL}"
  toml_set_section_key "${config_file}" "panel" "prompted" "true"
  if toml_section_has_key "${config_file}" "panel" "bind_address"; then
    toml_set_section_key "${config_file}" "panel" "bind_address" "\"127.0.0.1:${PANEL_PORT}\""
  elif toml_section_has_key "${config_file}" "panel" "bind"; then
    toml_set_section_key "${config_file}" "panel" "bind" "\"127.0.0.1:${PANEL_PORT}\""
  elif toml_section_has_key "${config_file}" "panel" "port"; then
    toml_set_section_key "${config_file}" "panel" "port" "${PANEL_PORT}"
  else
    toml_set_section_key "${config_file}" "panel" "address" "\"127.0.0.1:${PANEL_PORT}\""
  fi

  if [[ "${ENABLE_PANEL}" == "true" ]]; then
    local existing_token=""
    existing_token="$(toml_get_section_key "${config_file}" "panel" "token")"
    if [[ -z "${existing_token}" ]]; then
      existing_token="$(generate_token)"
      toml_set_section_key "${config_file}" "panel" "token" "\"${existing_token}\""
    fi
  fi

  # 7. [updater] defaults
  if ! toml_section_has_key "${config_file}" "updater" "check_on_startup"; then
    toml_set_section_key "${config_file}" "updater" "check_on_startup" "true"
  fi
  if ! toml_section_has_key "${config_file}" "updater" "auto_apply_on_restart"; then
    toml_set_section_key "${config_file}" "updater" "auto_apply_on_restart" "true"
  fi

  chown "${PUMPKIN_USER}:${PUMPKIN_USER}" "${config_file}"
  chmod 0640 "${config_file}"
  log_info "Wrote configuration file: ${config_file}"
}

write_systemd_service() {
  local unit_file="/etc/systemd/system/${SERVICE_NAME}.service"
  cat > "${unit_file}" <<EOF
[Unit]
Description=PumpkinPreserve Minecraft Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=${PUMPKIN_USER}
Group=${PUMPKIN_USER}
WorkingDirectory=${INSTALL_DIR}
ExecStart=${INSTALL_DIR}/pumpkin
KillSignal=SIGTERM
TimeoutStopSec=60
Restart=on-failure
RestartSec=5
RestartForceExitStatus=75
LimitNOFILE=65535
NoNewPrivileges=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
EOF

  if command -v systemctl >/dev/null 2>&1 && [[ -d /run/systemd/system ]]; then
    systemctl daemon-reload
    if systemctl is-active --quiet "${SERVICE_NAME}.service"; then
      systemctl enable "${SERVICE_NAME}.service"
      systemctl restart "${SERVICE_NAME}.service"
      log_info "systemd service ${SERVICE_NAME}.service enabled and restarted to apply updated configuration."
    else
      systemctl enable --now "${SERVICE_NAME}.service"
      log_info "systemd service ${SERVICE_NAME}.service enabled and started."
    fi
  else
    log_warn "systemd is not running in this environment; wrote ${unit_file} without starting it. You can run manually: cd ${INSTALL_DIR} && ./pumpkin"
  fi
}

write_ctl_helper() {
  cat > "${CTL_CONF}" <<EOF
INSTALL_DIR="${INSTALL_DIR}"
SERVICE_NAME="${SERVICE_NAME}"
REPO="${REPO}"
MIRROR="$(normalize_mirror "${MIRROR}")"
EOF
  chmod 0644 "${CTL_CONF}"

  cat > "${CTL_BIN}" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

CTL_CONF="/etc/pumpkin-ctl.conf"
INSTALL_DIR="/opt/pumpkin"
SERVICE_NAME="pumpkin"
REPO="fuiLz/PumpkinPreserve"
MIRROR="${GITHUB_MIRROR:-}"

if [[ -f "${CTL_CONF}" ]]; then
  # shellcheck disable=SC1090
  source "${CTL_CONF}"
fi

if [[ -n "${GITHUB_MIRROR:-}" ]]; then
  MIRROR="${GITHUB_MIRROR}"
fi

usage() {
  cat <<'USAGE'
PumpkinPreserve Management CLI (pumpkin-ctl)

Usage:
  pumpkin-ctl <command> [args]

Commands:
  start          Start the server
  stop           Gracefully stop the server
  restart        Restart the server
  status         Check service status
  logs           Stream live server logs (Ctrl+C to exit)
  panel-info     Show Web Panel URL, token, and SSH tunnel command
  update         Update to the latest release (supports --version <tag> --mirror <url>)
  uninstall      Uninstall the service (with an option to keep worlds and config)
USAGE
}

require_root() {
  if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
    echo "[ERROR] This command requires root privileges. Run: sudo pumpkin-ctl $*" >&2
    exit 1
  fi
}

toml_get_section_key() {
  local file="$1"
  local section="$2"
  local key="$3"
  [[ -f "${file}" ]] || return 0
  awk -v sec="${section}" -v k="${key}" '
    BEGIN { in_sec = 0 }
    /^[[:space:]]*\[/ {
      line_trim = $0
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", line_trim)
      in_sec = (line_trim == "[" sec "]")
      next
    }
    in_sec && $0 ~ "^[[:space:]]*" k "[[:space:]]*=" {
      val = $0
      sub(/^[^=]*=[[:space:]]*/, "", val)
      sub(/[[:space:]]*#.*$/, "", val)
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", val)
      gsub(/^"|"$/, "", val)
      print val
      exit
    }
  ' "${file}"
}

detect_server_ip() {
  local ip=""
  if command -v hostname >/dev/null 2>&1; then
    ip="$(hostname -I 2>/dev/null | awk '{print $1}' || true)"
  fi
  if [[ -z "${ip}" ]]; then
    ip="<server-ip>"
  fi
  printf '%s' "${ip}"
}

show_panel_info() {
  local config_file="${INSTALL_DIR}/pumpkin.toml"
  if [[ ! -f "${config_file}" ]]; then
    echo "[ERROR] Configuration file not found: ${config_file}" >&2
    exit 1
  fi
  local enabled addr port token ip
  enabled="$(toml_get_section_key "${config_file}" "panel" "enabled")"
  addr="$(toml_get_section_key "${config_file}" "panel" "address")"
  if [[ -z "${addr}" ]]; then
    addr="$(toml_get_section_key "${config_file}" "panel" "bind_address")"
  fi
  if [[ -z "${addr}" ]]; then
    addr="$(toml_get_section_key "${config_file}" "panel" "bind")"
  fi
  port="$(toml_get_section_key "${config_file}" "panel" "port")"
  if [[ -z "${port}" && "${addr}" == *:* ]]; then
    port="${addr##*:}"
  fi
  port="${port:-25590}"
  token="$(toml_get_section_key "${config_file}" "panel" "token")"
  ip="$(detect_server_ip)"

  echo "============================================================"
  echo "  PumpkinPreserve Web Panel Info"
  echo "============================================================"
  if [[ "${enabled}" != "true" ]]; then
    echo "  Status: Disabled (to enable, set enabled = true under [panel] in ${config_file} and restart)"
    echo "============================================================"
    return 0
  fi
  echo "  Local Panel URL : http://127.0.0.1:${port}"
  if [[ -n "${token}" ]]; then
    echo "  Panel Token     : ${token}"
  else
    echo "  Panel Token     : (Not generated yet; start the server and check ${config_file} or logs)"
  fi
  echo "  SSH Tunnel      : ssh -L ${port}:127.0.0.1:${port} <your-username>@${ip}"
  echo "  How to Connect  : Run the SSH command above on your local computer, keep the"
  echo "                    terminal open, then open http://127.0.0.1:${port} and paste the token."
  echo "============================================================"
}

do_update() {
  require_root update
  local version="latest"
  local mirror="${MIRROR}"
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --version)
        if [[ $# -lt 2 ]]; then
          echo "[ERROR] --version requires a release tag or latest" >&2
          exit 1
        fi
        version="$2"
        shift 2
        ;;
      --mirror)
        if [[ $# -lt 2 ]]; then
          echo "[ERROR] --mirror requires a mirror URL prefix" >&2
          exit 1
        fi
        mirror="$2"
        shift 2
        ;;
      *) echo "[ERROR] Unknown argument: $1" >&2; exit 1 ;;
    esac
  done

  local raw_script="https://raw.githubusercontent.com/${REPO}/master/scripts/install.sh"
  local script_url="${raw_script}"
  mirror="${mirror%/}"
  if [[ -n "${mirror}" ]]; then
    script_url="${mirror}/${raw_script}"
  fi

  local tmp_script
  tmp_script="$(mktemp)"
  trap 'rm -f "${tmp_script}"' EXIT
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 --connect-timeout 15 -o "${tmp_script}" "${script_url}"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "${tmp_script}" "${script_url}"
  else
    echo "[ERROR] Neither curl nor wget was found; cannot download update script." >&2
    exit 1
  fi
  bash "${tmp_script}" --action update --dir "${INSTALL_DIR}" --version "${version}" --mirror "${mirror}"
}

do_uninstall() {
  require_root uninstall
  if command -v systemctl >/dev/null 2>&1 && [[ -d /run/systemd/system ]]; then
    systemctl disable --now "${SERVICE_NAME}.service" 2>/dev/null || true
    rm -f "/etc/systemd/system/${SERVICE_NAME}.service"
    systemctl daemon-reload
  fi
  rm -f "/usr/local/bin/pumpkin-ctl" "${CTL_CONF}"

  local remove_data="n"
  if [[ -r /dev/tty && -w /dev/tty ]]; then
    printf 'Also delete server directory %s (including worlds and config)? [y/N]: ' "${INSTALL_DIR}" > /dev/tty
    IFS= read -r remove_data < /dev/tty || true
  fi
  if [[ "${remove_data}" =~ ^[Yy]$ ]]; then
    rm -rf "${INSTALL_DIR}"
    echo "[INFO] Deleted ${INSTALL_DIR} and all service files."
  else
    echo "[INFO] Removed the system service and pumpkin-ctl. Your worlds and config remain safely in ${INSTALL_DIR}."
  fi
}

cmd="${1:-}"
shift || true

case "${cmd}" in
  start|stop|restart)
    require_root "${cmd}"
    systemctl "${cmd}" "${SERVICE_NAME}.service"
    ;;
  status)
    systemctl status "${SERVICE_NAME}.service" --no-pager
    ;;
  logs)
    journalctl -u "${SERVICE_NAME}.service" -f -n 100
    ;;
  panel-info)
    show_panel_info
    ;;
  update)
    do_update "$@"
    ;;
  uninstall)
    do_uninstall
    ;;
  -h|--help|"")
    usage
    ;;
  *)
    echo "[ERROR] Unknown command: ${cmd}" >&2
    usage
    exit 1
    ;;
esac
EOF

  chmod 0755 "${CTL_BIN}"
  log_info "Installed management CLI: ${CTL_BIN}"
}

print_install_summary() {
  local config_file="${INSTALL_DIR}/pumpkin.toml"
  local server_ip token
  server_ip="$(detect_server_ip)"
  token="$(toml_get_section_key "${config_file}" "panel" "token")"

  cat <<EOF

============================================================
  PumpkinPreserve Installation Complete!
============================================================
  Server Address   : ${server_ip}:${SERVER_PORT}
  Install Dir      : ${INSTALL_DIR}
  Config File      : ${config_file}
EOF

  if [[ "${ENABLE_PANEL}" == "true" ]]; then
    cat <<EOF

  [Web Management Panel (localhost-only for security)]
  Local Panel URL  : http://127.0.0.1:${PANEL_PORT}
  Panel Token      : ${token:-(check pumpkin.toml or run pumpkin-ctl panel-info)}
  SSH Tunnel       : ssh -L ${PANEL_PORT}:127.0.0.1:${PANEL_PORT} <your-username>@${server_ip}
  Remote Access    : Run the SSH command above in your local terminal (keep it open),
                     then open http://127.0.0.1:${PANEL_PORT} in your browser and paste the token.
EOF
  else
    cat <<EOF

  [Proxy Sub-Server Mode Notes]
  Enabled networking.proxy.enabled = true and disabled the built-in Web Panel by default.
  Edit ${config_file} to configure your proxy secret and offline-mode settings (e.g. Velocity / BungeeCord).
EOF
  fi

  cat <<'EOF'

  [Common Management Commands]
  pumpkin-ctl status      # Check service status
  pumpkin-ctl logs        # Stream live logs
  pumpkin-ctl restart     # Restart the server
  pumpkin-ctl update      # Update to the latest release
  pumpkin-ctl panel-info  # Show Web Panel URL and token again
  pumpkin-ctl uninstall   # Uninstall the service
============================================================
EOF
}

action_install() {
  validate_port "${SERVER_PORT}" "Minecraft server port"
  validate_port "${PANEL_PORT}" "Web Panel port"

  if [[ "${DRY_RUN}" == "true" ]]; then
    if [[ "${NON_INTERACTIVE}" != "true" && -r /dev/tty && -w /dev/tty ]]; then
      run_wizard
    else
      if [[ "${MODE}" == "subserver" ]]; then
        ENABLE_PANEL="false"
      else
        ENABLE_PANEL="true"
      fi
    fi
    log_info "Dry run summary: dir=${INSTALL_DIR}, mode=${MODE}, port=${SERVER_PORT}, panel=${ENABLE_PANEL}, panel_port=${PANEL_PORT}, version=${VERSION}"
    return 0
  fi

  require_root
  run_wizard
  download_and_install_binary
  ensure_pumpkin_user
  init_and_patch_config
  write_systemd_service
  write_ctl_helper
  print_install_summary
}

action_update() {
  require_root
  [[ -d "${INSTALL_DIR}" ]] || die "Install directory not found: ${INSTALL_DIR}. Please run installation first."

  local was_active="false"
  if command -v systemctl >/dev/null 2>&1 && [[ -d /run/systemd/system ]]; then
    if systemctl is-active --quiet "${SERVICE_NAME}.service"; then
      was_active="true"
      log_info "Gracefully stopping ${SERVICE_NAME}.service..."
      systemctl stop "${SERVICE_NAME}.service"
    fi
  fi

  download_and_install_binary
  ensure_pumpkin_user

  if [[ "${was_active}" == "true" ]]; then
    log_info "Restarting ${SERVICE_NAME}.service..."
    systemctl start "${SERVICE_NAME}.service"
  fi
  log_info "Update complete!"
}

action_panel_info() {
  local config_file="${INSTALL_DIR}/pumpkin.toml"
  [[ -f "${config_file}" ]] || die "Configuration file not found: ${config_file}"
  local enabled addr port token ip
  enabled="$(toml_get_section_key "${config_file}" "panel" "enabled")"
  addr="$(toml_get_section_key "${config_file}" "panel" "address")"
  [[ -z "${addr}" ]] && addr="$(toml_get_section_key "${config_file}" "panel" "bind_address")"
  [[ -z "${addr}" ]] && addr="$(toml_get_section_key "${config_file}" "panel" "bind")"
  port="$(toml_get_section_key "${config_file}" "panel" "port")"
  if [[ -z "${port}" && "${addr}" == *:* ]]; then
    port="${addr##*:}"
  fi
  port="${port:-${PANEL_PORT}}"
  token="$(toml_get_section_key "${config_file}" "panel" "token")"
  ip="$(detect_server_ip)"

  printf '============================================================\n'
  printf '  PumpkinPreserve Web Panel Info\n'
  printf '============================================================\n'
  if [[ "${enabled}" != "true" ]]; then
    printf '  Status: Disabled (enable under [panel] in %s)\n' "${config_file}"
  else
    printf '  Local Panel URL : http://127.0.0.1:%s\n' "${port}"
    printf '  Panel Token     : %s\n' "${token:-(not generated yet)}"
    printf '  SSH Tunnel      : ssh -L %s:127.0.0.1:%s <your-username>@%s\n' "${port}" "${port}" "${ip}"
  fi
  printf '============================================================\n'
}

action_uninstall() {
  require_root
  if command -v systemctl >/dev/null 2>&1 && [[ -d /run/systemd/system ]]; then
    systemctl disable --now "${SERVICE_NAME}.service" 2>/dev/null || true
    rm -f "/etc/systemd/system/${SERVICE_NAME}.service"
    systemctl daemon-reload
  fi
  rm -f "${CTL_BIN}" "${CTL_CONF}"

  local remove_data="n"
  remove_data="$(prompt_read "Also delete server directory ${INSTALL_DIR} (including worlds and config)? [y/N]: " "n")"
  if [[ "${remove_data}" =~ ^[Yy]$ ]]; then
    rm -rf "${INSTALL_DIR}"
    log_info "Deleted ${INSTALL_DIR} and all service files."
  else
    log_info "Removed the system service and pumpkin-ctl. Your worlds and config remain safely in ${INSTALL_DIR}."
  fi
}

parse_args() {
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --dir)
        [[ $# -ge 2 ]] || die "--dir requires a directory path"
        INSTALL_DIR="$2"
        shift 2
        ;;
      --mode)
        [[ $# -ge 2 ]] || die "--mode requires standalone or subserver"
        case "$2" in
          standalone|subserver) MODE="$2" ;;
          *) die "--mode only supports standalone or subserver (got: $2)" ;;
        esac
        shift 2
        ;;
      --version)
        [[ $# -ge 2 ]] || die "--version requires a release tag or latest"
        VERSION="$2"
        shift 2
        ;;
      --mirror)
        [[ $# -ge 2 ]] || die "--mirror requires a mirror URL prefix"
        MIRROR="$2"
        shift 2
        ;;
      --port)
        [[ $# -ge 2 ]] || die "--port requires a port number"
        SERVER_PORT="$2"
        shift 2
        ;;
      --panel-port)
        [[ $# -ge 2 ]] || die "--panel-port requires a port number"
        PANEL_PORT="$2"
        shift 2
        ;;
      --dry-run)
        DRY_RUN="true"
        shift
        ;;
      --action)
        [[ $# -ge 2 ]] || die "--action requires an action name"
        ACTION="$2"
        shift 2
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        die "Unknown argument: $1 (use --help for usage)"
        ;;
    esac
  done
}

main() {
  require_linux
  parse_args "$@"

  case "${ACTION}" in
    install)
      action_install
      ;;
    start|stop|restart)
      require_root
      systemctl "${ACTION}" "${SERVICE_NAME}.service"
      ;;
    status)
      systemctl status "${SERVICE_NAME}.service" --no-pager
      ;;
    logs)
      journalctl -u "${SERVICE_NAME}.service" -f -n 100
      ;;
    update)
      action_update
      ;;
    panel-info)
      action_panel_info
      ;;
    uninstall)
      action_uninstall
      ;;
    *)
      die "Unsupported --action: ${ACTION}"
      ;;
  esac
}

main "$@"
