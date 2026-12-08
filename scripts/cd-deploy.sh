#!/usr/bin/env bash
set -euo pipefail

export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

FORCE=false
SKIP_PULL=false
BRANCH="main"
REMOTE="${TRIP_TRACKER_GIT_REMOTE:-origin}"
COMPOSE_FILE=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --force)
      FORCE=true
      shift
      ;;
    --skip-pull)
      SKIP_PULL=true
      shift
      ;;
    --branch)
      BRANCH="${2:-main}"
      shift 2
      ;;
    --remote)
      REMOTE="${2:-origin}"
      shift 2
      ;;
    --compose-file)
      COMPOSE_FILE="${2:-}"
      shift 2
      ;;
    -h|--help)
      cat <<'USAGE'
Usage: ./scripts/cd-deploy.sh [options]

Options:
  --force               Rebuild and restart even when HEAD matches remote
  --skip-pull           Skip git fetch/merge and deploy current working tree
  --branch <name>       Target branch to track (default: main)
  --remote <name>       Git remote name (default: $TRIP_TRACKER_GIT_REMOTE or origin)
  --compose-file <file> Explicit compose file (defaults to docker-compose.cutover.yml if trip-tracker_default exists)
USAGE
      exit 0
      ;;
    *)
      echo "[CD] Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

if command -v flock >/dev/null 2>&1; then
  exec 9>/tmp/trip-tracker-rust-cd.lock
  if ! flock -n 9; then
    echo "[CD] Another deploy is already running. Skipping."
    exit 0
  fi
fi

if [[ "$SKIP_PULL" != "true" ]]; then
  GIT_TERMINAL_PROMPT=0 git fetch "$REMOTE" "$BRANCH" --prune
  LOCAL_SHA="$(git rev-parse HEAD)"
  REMOTE_SHA="$(git rev-parse "${REMOTE}/${BRANCH}")"
  if [[ "$LOCAL_SHA" == "$REMOTE_SHA" && "$FORCE" != "true" ]]; then
    echo "[CD] Already up to date at ${LOCAL_SHA:0:7}."
    exit 0
  fi
  echo "[CD] Updating ${LOCAL_SHA:0:7} -> ${REMOTE_SHA:0:7}..."
  git merge --ff-only "${REMOTE}/${BRANCH}"
fi

if [[ ! -f .env ]]; then
  cp .env.example .env
fi

read_env() {
  local key="$1"
  if [[ -f .env ]]; then
    grep -E "^${key}=" .env | tail -n 1 | cut -d'=' -f2- || true
  fi
}

upsert_env() {
  local key="$1"
  local value="$2"
  python3 - "$key" "$value" <<'PYEOF'
import pathlib, sys
p = pathlib.Path(".env")
k, v = sys.argv[1], sys.argv[2]
lines = p.read_text(encoding="utf-8").splitlines()
out = []
found = False
for line in lines:
    if line.startswith(f"{k}="):
        out.append(f"{k}={v}")
        found = True
    else:
        out.append(line)
if not found:
    out.append(f"{k}={v}")
p.write_text("\n".join(out) + "\n", encoding="utf-8")
PYEOF
}

ensure_secret_env() {
  local key="$1"
  local current
  current="$(read_env "$key")"
  if [[ ${#current} -lt 32 ]]; then
    local generated
    if command -v openssl >/dev/null 2>&1; then
      generated="$(openssl rand -hex 32)"
    else
      generated="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
    fi
    upsert_env "$key" "$generated"
  fi
}

ensure_secret_env "AUTH_ENCRYPTION_KEY"
ensure_secret_env "MEDIA_SIGNING_SECRET"
upsert_env "DATABASE_DRIVER" "postgres"
upsert_env "ADMIN_DEPLOYMENT_MODE" "session-handoff"

if [[ -z "$COMPOSE_FILE" ]]; then
  if docker network inspect trip-tracker_default >/dev/null 2>&1; then
    COMPOSE_FILE="docker-compose.cutover.yml"
  else
    COMPOSE_FILE="docker-compose.yml"
  fi
fi

# Stop legacy TypeScript containers cleanly without touching Postgres or Mailpit
for legacy_c in \
  trip-tracker-app-1 \
  trip-tracker-admin-1 \
  trip-tracker-worker-1 \
  trip-tracker-cloudflared-1 \
  trip-tracker-cloudflared-quick-1 \
  trip-tracker-cloudflared-admin-quick-1; do
  if docker ps -q -f "name=^/${legacy_c}$" | grep -q .; then
    echo "[CD] Stopping legacy container ${legacy_c}..."
    docker stop "$legacy_c" || true
  fi
done

PROFILES=()
cf_token="$(read_env CLOUDFLARE_TUNNEL_TOKEN)"
if [[ -n "$cf_token" ]]; then
  PROFILES+=("--profile" "cloudflare")
else
  PROFILES+=("--profile" "cloudflare-quick")
fi

echo "[CD] Building and starting Docker services via ${COMPOSE_FILE} (${PROFILES[*]})..."
docker compose -f "$COMPOSE_FILE" "${PROFILES[@]}" up -d --build --remove-orphans

web_quick_url=""
admin_quick_url=""
if [[ -z "$cf_token" ]]; then
  echo "[CD] Resolving Cloudflare Quick Tunnel URLs..."
  for _ in $(seq 1 22); do
    web_quick_url="$(docker compose -f "$COMPOSE_FILE" "${PROFILES[@]}" logs --no-color cloudflared-quick 2>&1 | grep -oE 'https://[a-z0-9-]+\.trycloudflare\.com' | tail -n 1 || true)"
    admin_quick_url="$(docker compose -f "$COMPOSE_FILE" "${PROFILES[@]}" logs --no-color cloudflared-admin-quick 2>&1 | grep -oE 'https://[a-z0-9-]+\.trycloudflare\.com' | tail -n 1 || true)"
    if [[ -n "$web_quick_url" && -n "$admin_quick_url" ]]; then
      break
    fi
    sleep 2
  done

  env_changed=false
  if [[ -n "$web_quick_url" ]]; then
    if [[ "$(read_env WEB_APP_URL)" != "$web_quick_url" ]]; then
      upsert_env "WEB_APP_URL" "$web_quick_url"
      upsert_env "APP_URL" "$web_quick_url"
      env_changed=true
    fi
  fi
  if [[ -n "$admin_quick_url" ]]; then
    if [[ "$(read_env ADMIN_PUBLIC_URL)" != "$admin_quick_url" ]]; then
      upsert_env "ADMIN_PUBLIC_URL" "$admin_quick_url"
      env_changed=true
    fi
  fi
  if [[ "$env_changed" == "true" ]]; then
    echo "[CD] Syncing updated Cloudflare Quick Tunnel URLs into app & admin..."
    docker compose -f "$COMPOSE_FILE" up -d --no-deps app admin
  fi
fi

echo "[CD] Running local healthchecks..."
curl --noproxy '*' --retry 10 --retry-all-errors --retry-delay 2 -fsS http://127.0.0.1:3000/api/health/live >/dev/null
curl --noproxy '*' --retry 5 --retry-all-errors --retry-delay 1 -fsS http://127.0.0.1:3000/vendor/gsap/gsap.min.js >/dev/null
curl --noproxy '*' --retry 10 --retry-all-errors --retry-delay 2 -fsS http://127.0.0.1:3100/api/health >/dev/null

echo "[CD] Healthchecks passed."
if [[ -n "$web_quick_url" ]]; then
  echo "[CD] Web Quick Tunnel: ${web_quick_url}"
fi
if [[ -n "$admin_quick_url" ]]; then
  echo "[CD] Admin Quick Tunnel: ${admin_quick_url}"
fi
