#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

_ORIG_PORT="${PORT:-}"
_ORIG_ADMIN_PORT="${ADMIN_PORT:-}"
_ORIG_ADMIN_DEPLOYMENT_MODE="${ADMIN_DEPLOYMENT_MODE:-}"
_ORIG_DATABASE_DRIVER="${DATABASE_DRIVER:-}"
_ORIG_DATABASE_URL="${DATABASE_URL:-}"
_ORIG_PGLITE_DATA_DIR="${PGLITE_DATA_DIR:-}"
_ORIG_WEB_APP_URL="${WEB_APP_URL:-}"
_ORIG_PUBLIC_DIR="${PUBLIC_DIR:-}"

if [[ -f "${ROOT_DIR}/.env" ]]; then
  while IFS= read -r _line || [[ -n "${_line}" ]]; do
    _line="${_line%$'\r'}"
    [[ -z "${_line}" || "${_line}" =~ ^[[:space:]]*# ]] && continue
    [[ "${_line}" != *=* ]] && continue
    _key="${_line%%=*}"
    _val="${_line#*=}"
    _key="${_key#"${_key%%[![:space:]]*}"}"
    _key="${_key%"${_key##*[![:space:]]}"}"
    [[ "${_key}" == export\ * ]] && _key="${_key#export }"
    [[ ! "${_key}" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]] && continue
    if [[ ( "${_val}" == \"*\" && "${_val}" == *\" ) || ( "${_val}" == \'*\' && "${_val}" == *\' ) ]]; then
      _val="${_val:1:${#_val}-2}"
    fi
    export "${_key}=${_val}"
  done < "${ROOT_DIR}/.env"
fi

[[ -n "${_ORIG_PORT}" ]] && PORT="${_ORIG_PORT}"
[[ -n "${_ORIG_ADMIN_PORT}" ]] && ADMIN_PORT="${_ORIG_ADMIN_PORT}"
[[ -n "${_ORIG_ADMIN_DEPLOYMENT_MODE}" ]] && ADMIN_DEPLOYMENT_MODE="${_ORIG_ADMIN_DEPLOYMENT_MODE}"
[[ -n "${_ORIG_DATABASE_DRIVER}" ]] && DATABASE_DRIVER="${_ORIG_DATABASE_DRIVER}"
[[ -n "${_ORIG_DATABASE_URL}" ]] && DATABASE_URL="${_ORIG_DATABASE_URL}"
[[ -n "${_ORIG_WEB_APP_URL}" ]] && WEB_APP_URL="${_ORIG_WEB_APP_URL}"

BIN_PATH="${ROOT_DIR}/target/release/run-original-web"
WEB_PORT="${PORT:-3000}"
ADMIN_PORT_VAL="${ADMIN_PORT:-3100}"
ADMIN_MODE="${ADMIN_DEPLOYMENT_MODE:-loopback}"
DATA_DIR="${_ORIG_PGLITE_DATA_DIR:-${PGLITE_DATA_DIR:-${ROOT_DIR}/data/pglite-pg}}"

export DATABASE_DRIVER="${DATABASE_DRIVER:-pglite}"
export WEB_APP_URL="${WEB_APP_URL:-${APP_URL:-http://localhost:${WEB_PORT}}}"
export PUBLIC_DIR="${_ORIG_PUBLIC_DIR:-${PUBLIC_DIR:-${ROOT_DIR}/public}}"

usage() {
  cat <<USAGE
Usage: $(basename "$0") <command>

Commands:
  build       Build release binary (cargo build --release)
  migrate     Run database migrations + system seed
  start       Start serve-web (:${WEB_PORT}) and serve-admin (:${ADMIN_PORT_VAL})
  health      Verify live /api/health/live, SSR HTML, and admin /api/health
  stop        Stop background PIDs recorded in .run-pids
USAGE
}

ensure_binary() {
  if [[ ! -x "${BIN_PATH}" ]]; then
    echo "[run] Release binary not found; building..."
    cargo build --release --manifest-path "${ROOT_DIR}/Cargo.toml"
  fi
}

cmd_build() {
  cargo build --release --manifest-path "${ROOT_DIR}/Cargo.toml"
  echo "[run] Built ${BIN_PATH}"
}

cmd_migrate() {
  ensure_binary
  echo "[run] Running migrate --seed (DATABASE_DRIVER=${DATABASE_DRIVER})..."
  PGLITE_DATA_DIR="${DATA_DIR}" "${BIN_PATH}" migrate --seed
}

cmd_start() {
  ensure_binary
  local pid_file="${ROOT_DIR}/.run-pids"
  : > "${pid_file}"

  echo "[run] Starting serve-web on :${WEB_PORT} (DATABASE_DRIVER=${DATABASE_DRIVER})..."
  PORT="${WEB_PORT}" PGLITE_DATA_DIR="${DATA_DIR}" \
    "${BIN_PATH}" serve-web > "${ROOT_DIR}/.run-web.log" 2>&1 &
  echo "web=$!" >> "${pid_file}"

  echo "[run] Starting serve-admin on :${ADMIN_PORT_VAL} (${ADMIN_MODE}, DATABASE_DRIVER=${DATABASE_DRIVER})..."
  ADMIN_PORT="${ADMIN_PORT_VAL}" ADMIN_DEPLOYMENT_MODE="${ADMIN_MODE}" PGLITE_DATA_DIR="${DATA_DIR}" \
    "${BIN_PATH}" serve-admin > "${ROOT_DIR}/.run-admin.log" 2>&1 &
  echo "admin=$!" >> "${pid_file}"

  echo "[run] Started. Logs: .run-web.log, .run-admin.log"
}

cmd_health() {
  echo "[run] Checking Web API & SSR on http://127.0.0.1:${WEB_PORT}..."
  curl --noproxy '*' -fsS "http://127.0.0.1:${WEB_PORT}/api/health/live" >/dev/null
  local web_html
  web_html="$(curl --noproxy '*' -fsS "http://127.0.0.1:${WEB_PORT}/")"
  grep -q '<html lang="vi"' <<< "${web_html}"

  echo "[run] Checking Admin API & UI on http://127.0.0.1:${ADMIN_PORT_VAL}..."
  curl --noproxy '*' -fsS "http://127.0.0.1:${ADMIN_PORT_VAL}/api/health" >/dev/null
  local admin_html
  admin_html="$(curl --noproxy '*' -fsS "http://127.0.0.1:${ADMIN_PORT_VAL}/")"
  grep -q '<html lang="vi"' <<< "${admin_html}"

  echo "[run] All healthchecks passed."
}

cmd_stop() {
  local pid_file="${ROOT_DIR}/.run-pids"
  if [[ ! -f "${pid_file}" ]]; then
    echo "[run] No PID file found."
    return 0
  fi
  while IFS='=' read -r name pid; do
    if [[ -n "${pid:-}" ]] && kill -0 "${pid}" 2>/dev/null; then
      echo "[run] Stopping ${name} (PID ${pid})..."
      kill "${pid}" || true
      for _ in $(seq 1 25); do
        if ! kill -0 "${pid}" 2>/dev/null; then
          break
        fi
        sleep 0.2
      done
    fi
  done < "${pid_file}"
  rm -f "${pid_file}"
}

case "${1:-}" in
  build)   cmd_build ;;
  migrate) cmd_migrate ;;
  start)   cmd_start ;;
  health)  cmd_health ;;
  stop)    cmd_stop ;;
  *)       usage; exit 1 ;;
esac
