#!/bin/sh
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repository_root=$(CDPATH='' cd -- "$script_dir/.." && pwd)

uses_git_dependency=false
if grep -Eq '^source[[:space:]]*=[[:space:]]*"git"' "$repository_root/baukit.toml"; then
  uses_git_dependency=true
fi

if [ "${1:-}" = "--playwright" ]; then
  :
elif [ "${BAUKIT_PREBUILT_IMAGES:-false}" = "true" ]; then
  echo "preflight: prebuilt-image mode skips build-only SSH checks"
elif [ "$uses_git_dependency" = "true" ]; then
  if [ -z "${SSH_AUTH_SOCK:-}" ]; then
    echo "preflight: SSH_AUTH_SOCK is unset; start an agent with \`eval \"\$(ssh-agent -s)\"\`, then load a key with \`ssh-add ~/.ssh/<private-key>\`." >&2
    exit 1
  fi
  if [ ! -S "$SSH_AUTH_SOCK" ]; then
    echo "preflight: SSH_AUTH_SOCK does not point to a socket; restart the agent, then load a key with \`ssh-add ~/.ssh/<private-key>\`." >&2
    exit 1
  fi
  if ! command -v ssh-add >/dev/null 2>&1; then
    echo 'preflight: ssh-add is unavailable; install an OpenSSH client, start an agent, and load a key.' >&2
    exit 1
  fi
  set +e
  ssh-add -l >/dev/null 2>&1
  ssh_add_status=$?
  set -e
  case "$ssh_add_status" in
    0) ;;
    1)
      echo "preflight: the SSH agent has no loaded identities; add one with \`ssh-add ~/.ssh/<private-key>\`." >&2
      exit 1
      ;;
    2)
      echo "preflight: the SSH agent is unusable; restart it, then add a key with \`ssh-add ~/.ssh/<private-key>\`." >&2
      exit 1
      ;;
    *)
      echo 'preflight: could not query the SSH agent; restart it, then add a key.' >&2
      exit 1
      ;;
  esac
fi

only_playwright=false
if [ "${1:-}" = "--playwright" ]; then
  only_playwright=true
  shift
fi

has_playwright=false
if [ -f "$repository_root/web/package.json" ] && grep -Eq '"(@playwright/test|playwright)"' "$repository_root/web/package.json"; then
  has_playwright=true
fi

if [ "${BAUKIT_PREFLIGHT_PLAYWRIGHT:-1}" = 0 ]; then
  has_playwright=false
fi

if [ "$has_playwright" = "true" ]; then
  PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/ms-playwright}"
  case "$PLAYWRIGHT_BROWSERS_PATH" in
    /*) ;;
    *) PLAYWRIGHT_BROWSERS_PATH="$repository_root/$PLAYWRIGHT_BROWSERS_PATH" ;;
  esac
  export PLAYWRIGHT_BROWSERS_PATH
  if ! command -v corepack >/dev/null 2>&1; then
    echo 'preflight: Playwright requires current Node.js LTS with corepack.' >&2
    exit 1
  fi
  if [ ! -d "$repository_root/web/node_modules/@playwright/test" ]; then
    (
      cd "$repository_root/web"
      corepack pnpm install --frozen-lockfile
    )
  fi
  if [ ! -d "$repository_root/web/node_modules/@playwright/test" ]; then
    echo 'preflight: the installed web dependencies do not provide Playwright.' >&2
    exit 1
  fi

  install_playwright_browsers() {
    corepack pnpm exec playwright install "$@" chromium chromium-headless-shell webkit
  }

  check_playwright_browsers() (
    cd "$repository_root/web"
    locations=$(install_playwright_browsers --dry-run 2>/dev/null |
      sed -n 's/^ *Install location: *//p')
    [ -n "$locations" ] || exit 1
    printf '%s\n' "$locations" | while IFS= read -r location; do
      case "$location" in
        "$PLAYWRIGHT_BROWSERS_PATH"/*) ;;
        *) exit 1 ;;
      esac
      [ -f "$location/INSTALLATION_COMPLETE" ] || exit 1
    done
  )

  if ! check_playwright_browsers; then
    mkdir -p "$PLAYWRIGHT_BROWSERS_PATH"
    if command -v flock >/dev/null 2>&1; then
      (
        flock 9
        if ! check_playwright_browsers; then
          cd "$repository_root/web"
          install_playwright_browsers
        fi
      ) 9>"$PLAYWRIGHT_BROWSERS_PATH/.install.lock"
    else
      (
        cd "$repository_root/web"
        install_playwright_browsers
      )
    fi
    if ! check_playwright_browsers; then
      echo 'preflight: Playwright browser executables are missing from PLAYWRIGHT_BROWSERS_PATH.' >&2
      exit 1
    fi
  fi
fi

if [ "$only_playwright" = "true" ]; then
  exit 0
fi

echo "preflight: environment is ready"

if [ "${1:-}" = "--" ]; then
  shift
fi
if [ "$#" -gt 0 ]; then
  cd "$repository_root"
  exec "$@"
fi
