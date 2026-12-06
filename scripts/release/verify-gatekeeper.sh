#!/usr/bin/env bash
# `PKG-002`：证明 AdHoc 签名的 DMG 在被 Gatekeeper 打上 quarantine 后会被拒绝，
# 而且发布说明给出了校验和与手动放行步骤。
#
# 这条判据不需要 Apple 签名：未公证的 AdHoc 应用**必然**被拦，要验证的正是
# 「拦得住，且用户有据可依地放行」。因此它能在任何 macOS 上跑，不依赖凭据。
#
# 真实的双击启动会弹系统对话框，脚本无法在无人值守下点掉；所以判定用
# `spctl --assess`——那正是 Gatekeeper 在决定要不要弹框时调用的同一个评估器。
#
# 用法：scripts/release/verify-gatekeeper.sh [--keep]
# 退出码：0 通过；1 判据不成立；2 环境不具备（非 macOS、缺工具）。
set -euo pipefail

SCRIPT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
ROOT=$(CDPATH='' cd -- "$SCRIPT_DIR/../.." && pwd)

KEEP=0
[ "${1:-}" = "--keep" ] && KEEP=1

die() { echo "verify-gatekeeper: FAIL $*" >&2; exit 1; }
blocked() { echo "verify-gatekeeper: BLOCKED $*" >&2; exit 2; }
pass() { echo "PASS $*"; }

[ "$(uname -s)" = "Darwin" ] || blocked "not_macos: PKG-002 is defined for macOS"
for tool in hdiutil spctl codesign xattr xcrun; do
  command -v "$tool" >/dev/null 2>&1 || blocked "missing_tool: $tool"
done

WORK=$(mktemp -d "${TMPDIR:-/tmp}/mien-gatekeeper.XXXXXX")
cleanup() { [ "$KEEP" = 1 ] || rm -rf "$WORK"; }
trap cleanup EXIT

APP="$WORK/Mien.app"
mkdir -p "$APP/Contents/MacOS"
cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Mien</string>
<key>CFBundleIdentifier</key><string>dev.mien.gatekeeper-probe</string>
<key>CFBundleName</key><string>Mien</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.0.0</string>
<key>CFBundleVersion</key><string>0</string>
</dict></plist>
PLIST
printf '#!/bin/sh\nexit 0\n' > "$APP/Contents/MacOS/Mien"
chmod +x "$APP/Contents/MacOS/Mien"

# AdHoc + hardened runtime：与 `macos-adhoc.sh` 产出的签名形态一致。
codesign --force --sign - --options runtime --timestamp=none "$APP" >/dev/null 2>&1 \
  || die "could not ad-hoc sign the probe bundle"

DMG="$WORK/Mien-0.0.0-macos-arm64.dmg"
hdiutil create -volname "Mien 0.0.0" -srcfolder "$APP" -ov -format UDZO "$DMG" >/dev/null \
  || die "hdiutil could not create the DMG"

# 模拟「从浏览器下载」：quarantine 是那个属性，不是别的。
xattr -w com.apple.quarantine "0083;$(printf '%x' "$(date +%s)");Safari;" "$DMG"
q=$(xattr -p com.apple.quarantine "$DMG" 2>/dev/null || true)
[ -n "$q" ] || die "the quarantine attribute did not stick to the DMG"
# PRD-ACC-010
pass quarantine_attribute_present

# 挂载 DMG 并取回 .app；直接测 .app 才是 Gatekeeper 实际评估的对象。
MOUNT=$(mktemp -d "$WORK/mount.XXXXXX")
hdiutil attach "$DMG" -mountpoint "$MOUNT" -nobrowse -quiet >/dev/null 2>&1 \
  || die "could not mount the DMG"
detach() { hdiutil detach "$MOUNT" -quiet >/dev/null 2>&1 || true; }
MOUNTED_APP="$MOUNT/Mien.app"
[ -d "$MOUNTED_APP" ] || { detach; die "the DMG does not contain Mien.app"; }
pass dmg_contains_the_app

# 从 DMG 里取出的 .app 是用户实际会拖到 /Applications 的那一份。挂载卷只读，
# 复制到可写目录后再打 quarantine——这与「拖进应用程序文件夹后首次打开」同形。
INSTALLED="$WORK/Applications/Mien.app"
mkdir -p "$WORK/Applications"
cp -R "$MOUNTED_APP" "$INSTALLED"
detach

xattr -w com.apple.quarantine "0083;$(printf '%x' "$(date +%s)");Safari;" "$INSTALLED"
q_app=$(xattr -p com.apple.quarantine "$INSTALLED" 2>/dev/null || true)
[ -n "$q_app" ] || die "the quarantine attribute did not stick to the extracted app"

assess_status=0
spctl --assess --type execute --verbose=4 "$INSTALLED" >"$WORK/assess.log" 2>&1 || assess_status=$?

[ "$assess_status" -ne 0 ] \
  || die "Gatekeeper accepted an ad-hoc, unnotarised app; PKG-002 expects it to be refused"
grep -qiE "rejected|origin=|does not pass" "$WORK/assess.log" \
  || die "spctl failed but for an unexpected reason: $(tr '\n' ' ' < "$WORK/assess.log")"
pass gatekeeper_refuses_quarantined_adhoc_app

# 发布文档必须给出校验和与手动放行步骤；否则用户面对拦截无从下手。
RELEASE_DOC="$ROOT/docs/RELEASE.md"
[ -f "$RELEASE_DOC" ] || die "docs/RELEASE.md is missing"
grep -q "SHA256SUMS" "$RELEASE_DOC" \
  || die "the release notes procedure does not mention SHA256SUMS"
grep -q "xattr -dr com.apple.quarantine" "$RELEASE_DOC" \
  || die "the release notes procedure does not give the manual-release command"
grep -q "系统设置" "$RELEASE_DOC" \
  || die "the release notes procedure does not mention the Settings path"
pass release_notes_explain_checksum_and_manual_release

echo "verify-gatekeeper: all PKG-002 checks passed"
