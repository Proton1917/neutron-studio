#!/bin/zsh
set -euo pipefail
rs="${0:A:h:h}"
export TMPDIR="${rs:h}/.context/tmp"
export TMP="$TMPDIR" TEMP="$TMPDIR"

fail() { print -ru2 -- "$1"; exit 1; }
[[ "${TMPDIR:A}" == "$TMPDIR" ]] || fail '临时目录不能指向其他位置。'
mkdir -p "$TMPDIR"

check_layout() {
  local app="$1" plist="$1/Contents/Info.plist" version unexpected
  [[ -d "$app" && "${app:A}" == "$app" ]] || fail '应用路径不存在或包含符号链接。'
  unexpected=$(find -P "$app" \( ! -type f ! -type d \) -o -name '*.dylib' -o -name '*.framework' \
    -o -name '*.node' -o -name node_modules -o \( -type f -perm +111 ! -name neutron-studio-rs \))
  [[ -z "$unexpected" ]] || fail '应用包中存在符号链接、特殊文件或额外运行库。'
  version=$(plutil -extract version raw "$rs/src-tauri/tauri.conf.json")
  local -A fields=(
    CFBundleIdentifier com.proton1917.neutronstudio.rs
    CFBundleName 'Neutron Studio RS'
    CFBundleDisplayName 'Neutron Studio RS'
    CFBundleExecutable neutron-studio-rs
    CFBundleIconFile icon.icns
    CFBundlePackageType APPL
    CFBundleShortVersionString "$version"
    CFBundleVersion "$version"
    LSMinimumSystemVersion 14.0
  )
  local key
  for key in ${(k)fields}; do
    [[ "$(plutil -extract "$key" raw -expect string "$plist")" == "$fields[$key]" ]] ||
      fail "Info.plist 中的 $key 与 RS 发布配置不符。"
  done
}

check_payload() {
  local contents="$1/Contents" binary="$1/Contents/MacOS/neutron-studio-rs"
  local resources="$contents/Resources" asset
  [[ -f "$binary" && -x "$binary" && "$(lipo -archs "$binary")" == arm64 ]] ||
    fail '应用主程序必须是可执行的 arm64 文件。'
  # RS 不随包分发动态库，也不应在本机其他目录中查找运行库。
  otool -hlv "$binary" | awk '
    $1 == "MH_MAGIC_64" && $5 == "EXECUTE" { executable = 1 }
    $1 == "cmd" { cmd = $2 }
    cmd == "LC_BUILD_VERSION" && $1 == "platform" && $2 == "MACOS" { macos = 1 }
    cmd == "LC_BUILD_VERSION" && $1 == "minos" && $2 + 0 > 14 { bad = 1 }
    cmd == "LC_RPATH" && $1 == "path" { bad = 1 }
    cmd ~ /^LC_.*DYLIB$/ && $1 == "name" {
      ++libs
      if ($2 !~ /^\/(System\/Library|usr\/lib)\// || /\/\.\.\//) bad = 1
    }
    END { exit (bad || !libs || !executable || !macos) }
  ' || fail '主程序不兼容 macOS 14 或含非系统动态库、运行库搜索路径。'
  [[ "$(plutil -extract CFBundleIconName raw "$contents/Info.plist")" == NeutronGlass ]] ||
    fail '分层图标名称不匹配。'
  sips -g format "$resources/icon.icns" | grep -q 'format: icns$' &&
    LC_ALL=C grep -aFq NeutronGlass "$resources/Assets.car" || fail '缺少有效的 Neutron 分层图标或兼容图标。'

  # Tauri 将资源键与压缩内容一起编入主程序，拖出构建目录后仍能检查这些键。
  for asset in /index.html /assets/index- /assets/KaTeX_Main-Regular- \
    /python/{pyodide.mjs,pyodide.asm.mjs,pyodide.asm.wasm,pyodide-lock.json,python_stdlib.zip,numpy-,matplotlib-,sympy-}; do
    LC_ALL=C grep -aFq "$asset" "$binary" || fail "主程序缺少内嵌资源路径 $asset"
  done
}

verify_signature() {
  local app="$1" identity="$2" authority
  codesign --verify --deep --strict --verbose=2 \
    -R='anchor apple generic and identifier "com.proton1917.neutronstudio.rs"' "$app"
  authority=$(codesign --display --verbose=3 "$app" 2>&1 | awk '
    /^CodeDirectory .*flags=0x[[:xdigit:]]+\(runtime\)/ { runtime = 1 }
    /^Authority=/ && !seen++ { sub(/^Authority=/, ""); print }
    END { exit !runtime }
  ') || fail '签名未启用强化运行时。'
  [[ "$authority" == 'Apple Development: '?* && ( -z "$identity" || "$authority" == "$identity" ) ]] ||
    fail '应用未使用预期的 Apple Development 证书签名。'
}

if [[ "$ZSH_EVAL_CONTEXT" == toplevel ]]; then
  (( $# <= 1 )) || fail '用法为 check-app.zsh [应用路径]'
  app="${1:-$rs/target/release/bundle/macos/Neutron Studio RS.app}"
  app="${app:a}"
  check_layout "$app"
  check_payload "$app"
  verify_signature "$app" "${APPLE_SIGNING_IDENTITY:-${CHERRY_MAC_SIGNING_IDENTITY:-}}"
  print -r -- "通过 Apple Silicon、资源与本机开发签名检查。应用路径为 $app"
fi
