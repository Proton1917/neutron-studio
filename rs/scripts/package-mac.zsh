#!/bin/zsh
set -euo pipefail
cd "${0:A:h:h}"
source scripts/check-app.zsh

[[ $(uname -sm) == 'Darwin arm64' ]] || fail '请在 Apple Silicon Mac 上使用原生终端打包。'

requested="${APPLE_SIGNING_IDENTITY:-${CHERRY_MAC_SIGNING_IDENTITY:-}}"
[[ -z "$requested" || ( "$requested" == 'Apple Development: '?* && "$requested" != *$'\n'* ) ]] ||
  fail '请使用 Apple Development 证书的完整名称。'
unset APPLE_SIGNING_IDENTITY CHERRY_MAC_SIGNING_IDENTITY
identity=$(/usr/bin/security find-identity -v -p codesigning | RS_IDENTITY="$requested" awk -F'"' '
  $2 ~ /^Apple Development: .+/ && (!length(ENVIRON["RS_IDENTITY"]) || $2 == ENVIRON["RS_IDENTITY"]) { print $2 }
')
[[ -n "$identity" && "$identity" != *$'\n'* ]] ||
  fail '没有唯一的 Apple Development 证书，请用 APPLE_SIGNING_IDENTITY 指定有效证书的完整名称。'

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:A}"
app="$CARGO_TARGET_DIR/release/bundle/macos/Neutron Studio RS.app"
[[ ( "$app" == "$PWD/"* || "$app" == "${PWD:h}/.context/"* ) && "${app:A}" == "$app" ]] ||
  fail '构建产物必须留在本工作树内。'
staging=$(mktemp -d "$TMPDIR/rs-package.XXXXXXXX")
relocated="$staging/${app:t}"
cleanup() {
  local contents="$relocated/Contents" file dir
  for file in "$staging"/{Assets.car,NeutronGlass.icns,icons.plist} \
    "$contents"/{Info.plist,MacOS/neutron-studio-rs,Resources/Assets.car,Resources/icon.icns,_CodeSignature/CodeResources}; do
    [[ ! -f "$file" ]] || unlink "$file"
  done
  for dir in "$contents"/{_CodeSignature,Resources,MacOS} "$contents" "$relocated" "$staging"; do
    [[ ! -d "$dir" ]] || rmdir "$dir"
  done
}
trap cleanup EXIT
xcrun actool --compile "$staging" --platform macosx --minimum-deployment-target 14.0 \
  --app-icon NeutronGlass --output-partial-info-plist "$staging/icons.plist" "${PWD:h}/build/NeutronGlass.icon"

# 先加入分层图标，再对完整应用执行一次本地开发签名。
./node_modules/.bin/tauri build --bundles app --no-sign -- --locked
check_layout "$app"
cp "$staging/Assets.car" "$app/Contents/Resources/"
cp "$staging/NeutronGlass.icns" "$app/Contents/Resources/icon.icns"
plutil -replace CFBundleIconName -string NeutronGlass "$app/Contents/Info.plist"

check_payload "$app"
codesign --force --options runtime --timestamp=none --sign "$identity" "$app"
verify_signature "$app" "$identity"
ditto "$app" "$relocated"
APPLE_SIGNING_IDENTITY="$identity" /bin/zsh scripts/check-app.zsh "$relocated"
print -r -- "已验证 Apple Silicon 本机开发签名和异路径副本，未公证。交付路径为 $app"
