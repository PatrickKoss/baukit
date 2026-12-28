#!/usr/bin/env bash
# Sourced from the repository root. ensure_playwright_browsers installs the Chromium and WebKit of
# the Playwright version in typescript/packages/data-contracts-dexie when they are missing.
PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/ms-playwright}"
export PLAYWRIGHT_BROWSERS_PATH
unset DISPLAY WAYLAND_DISPLAY

playwright_browsers_present() {
    node -e '
const { existsSync } = require("node:fs");
const { createRequire } = require("node:module");
const { basename, dirname, join } = require("node:path");
const pkg = join(process.argv[1], "typescript/packages/data-contracts-dexie/package.json");
const pw = createRequire(pkg)("playwright");
const chromium = pw.chromium.executablePath();
const webkit = pw.webkit.executablePath();
let dir = dirname(chromium);
while (dir !== dirname(dir) && !basename(dir).startsWith("chromium-")) {
  dir = dirname(dir);
}
const headlessDir = basename(dir).startsWith("chromium-")
  ? join(dirname(dir), basename(dir).replace(/^chromium-/, "chromium_headless_shell-"))
  : null;
const present =
  existsSync(chromium) &&
  existsSync(webkit) &&
  (headlessDir === null || existsSync(headlessDir));
process.exit(present ? 0 : 1);
' "$PWD"
}

ensure_playwright_browsers() {
    if playwright_browsers_present; then
        return 0
    fi
    mkdir -p "$PLAYWRIGHT_BROWSERS_PATH"
    if command -v flock >/dev/null 2>&1; then
        (
            flock 9
            if ! playwright_browsers_present; then
                corepack pnpm --dir typescript --filter @baukit/data-contracts-dexie exec playwright install chromium webkit
            fi
        ) 9>"$PLAYWRIGHT_BROWSERS_PATH/.install.lock"
    else
        corepack pnpm --dir typescript --filter @baukit/data-contracts-dexie exec playwright install chromium webkit
    fi
}
