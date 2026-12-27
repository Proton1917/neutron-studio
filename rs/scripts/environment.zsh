#!/bin/zsh
export RS_ROOT="${0:A:h:h:h}"
export TMPDIR="$RS_ROOT/.context/tmp"
export TMP="$TMPDIR" TEMP="$TMPDIR" PYTHONDONTWRITEBYTECODE=1
export npm_config_cache="$RS_ROOT/.context/rs-npm" CARGO_HOME="$RS_ROOT/.context/rs-cargo"
export XDG_CACHE_HOME="$RS_ROOT/.context/cache" ELECTRON_SKIP_BINARY_DOWNLOAD=1 PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1
export pnpm_config_store_dir="$RS_ROOT/.context/pnpm-store" pnpm_config_cache_dir="$XDG_CACHE_HOME/pnpm"
export pnpm_config_state_dir="$RS_ROOT/.context/state/pnpm"
mkdir -p "$TMPDIR" "$RS_ROOT/.context/rs-notes"
