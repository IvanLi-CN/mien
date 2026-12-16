#!/usr/bin/env bash
# Assemble and really sign the macOS bundle the release ships.
#
# The AdHoc signer (`macos-adhoc.sh`) is exercised by `selftest.sh` on a stubbed
# `codesign`; that pins the manifest rules but never proves the signer's parsing of
# real `codesign` output. This script builds a bundle from the actual release
# binary and runs the signer with the real tools, so the greps over
# `Signature=adhoc`, `flags=...runtime` and `codesign -d --entitlements` are
# checked against what codesign really prints.
#
# The nested payloads are fixtures. No kernel or engine asset is fetched here: the
# signing path needs their *paths and roles*, not their bytes. The app binary is
# the real one, and the `Info.plist` is generated from `src-tauri/tauri.conf.json`.
set -euo pipefail

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
REPO_ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/../.." && pwd)
SIGNER="$SCRIPT_DIR/macos-adhoc.sh"
CONFIG="$REPO_ROOT/src-tauri/tauri.conf.json"
PACKAGE="$REPO_ROOT/package.json"

BINARY=""
OUT=""
VERSION=""
NOTES=""
NESTED="fixtures"
DMG_NAME=""

usage() {
  cat <<'USAGE'
Usage: build-bundle.sh --binary PATH --out DIR [--version X.Y.Z] [--notes TEXT]
                       [--nested fixtures|none] [--dmg-name NAME]

  --binary   the release desktop binary (xtask desktop-build)
  --out      directory for the .app and the signing products
  --version  override the version from package.json
  --notes    extra sentence printed in the log, for environment facts
  --nested   fixtures (default) exercises every signing role on stand-in bytes;
             none ships the app without a nested kernel, which is how the host
             resolves one at runtime (kernels/<version>/<platform> under the data
             directory). A release build uses none.
  --dmg-name DMG filename override (default <product>-<version>-<arch suffix>.dmg)
USAGE
}

fail() { echo "build-bundle: FAIL $*" >&2; exit 1; }
blocked() { echo "build-bundle: BLOCKED $*" >&2; exit 2; }
pass() { echo "PASS $*"; }

while [ "$#" -gt 0 ]; do
  case "$1" in
    --binary) [ "$#" -ge 2 ] || fail "--binary needs a value"; BINARY=$2; shift 2 ;;
    --out) [ "$#" -ge 2 ] || fail "--out needs a value"; OUT=$2; shift 2 ;;
    --version) [ "$#" -ge 2 ] || fail "--version needs a value"; VERSION=$2; shift 2 ;;
    --notes) [ "$#" -ge 2 ] || fail "--notes needs a value"; NOTES=$2; shift 2 ;;
    --nested) [ "$#" -ge 2 ] || fail "--nested needs a value"; NESTED=$2; shift 2 ;;
    --dmg-name) [ "$#" -ge 2 ] || fail "--dmg-name needs a value"; DMG_NAME=$2; shift 2 ;;
    --help|-h) usage; exit 0 ;;
    *) fail "unknown argument: $1" ;;
  esac
done

[ "$(uname -s)" = "Darwin" ] || blocked "not_macos: the AdHoc signature is a macOS artefact"
for tool in codesign hdiutil plutil; do
  command -v "$tool" >/dev/null 2>&1 || blocked "missing_tool: $tool"
done
[ -n "$BINARY" ] || fail "--binary is required"
[ -f "$BINARY" ] || fail "binary does not exist: $BINARY"
[ -n "$OUT" ] || fail "--out is required"
[ -x "$SIGNER" ] || fail "signer is not executable: $SIGNER"
[ -f "$CONFIG" ] || fail "missing $CONFIG"

# Read the bundle metadata without jq or python: clean macOS runners have neither.
field() {
  sed -n "s/.*\"$1\": *\"\([^\"]*\)\".*/\1/p" "$2" | head -1
}
PRODUCT=$(field productName "$CONFIG")
IDENTIFIER=$(field identifier "$CONFIG")
MINIMUM=$(field minimumSystemVersion "$CONFIG")
if [ -z "$VERSION" ]; then
  VERSION=$(field version "$PACKAGE")
fi
[ -n "$PRODUCT" ] || fail "productName is missing from $CONFIG"
[ -n "$IDENTIFIER" ] || fail "identifier is missing from $CONFIG"
[ -n "$MINIMUM" ] || fail "bundle.macOS.minimumSystemVersion is missing from $CONFIG"
[ -n "$VERSION" ] || fail "version could not be read from $PACKAGE"

APP="$OUT/$PRODUCT.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$OUT/products"

cp "$BINARY" "$APP/Contents/MacOS/mien-desktop"
chmod +x "$APP/Contents/MacOS/mien-desktop"

# Nested payloads stand in for the kernel, its helpers and the engine. Their
# roles are what the signer classifies; the bytes are not shipped from here.
#
# They have to be real Mach-O executables: `codesign` only embeds entitlements in
# a Mach-O, so a shell-script stand-in signs clean but silently carries none, and
# the signer's "exactly the two JIT entitlements" check then fails. That is how
# this fixture was wrong the first time.
case "$NESTED" in
  fixtures|none) ;;
  *) fail "--nested must be fixtures or none, got: $NESTED" ;;
esac

TRUE_BIN=/usr/bin/true
[ -x "$TRUE_BIN" ] || fail "cannot find a Mach-O binary to stand in for the payloads"
fixture() {
  mkdir -p "$(dirname "$APP/$1")"
  cp "$TRUE_BIN" "$APP/$1"
  chmod +x "$APP/$1"
}
if [ "$NESTED" = "fixtures" ]; then
  fixture "Contents/Frameworks/Chromium"
  fixture "Contents/Frameworks/RendererHelper"
  fixture "Contents/Frameworks/OtherHelper"
  fixture "Contents/Resources/xray"
fi

# A framework is a bundle, not a directory holding one executable: `codesign`
# walks into any `*.framework` while sealing the app and refuses one that has no
# resources but claims to. Give it the real shape so the fixture signs the same
# way the shipped Chromium framework does.
FRAMEWORK="$APP/Contents/Frameworks/Chromium Framework.framework"
if [ "$NESTED" = "fixtures" ]; then
mkdir -p "$FRAMEWORK/Versions/A/Resources"
fixture "Contents/Frameworks/Chromium Framework.framework/Versions/A/Chromium Framework"
cat > "$FRAMEWORK/Versions/A/Resources/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Chromium Framework</string>
<key>CFBundleIdentifier</key><string>dev.mien.fixture.chromium-framework</string>
<key>CFBundlePackageType</key><string>FMWK</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
</dict></plist>
PLIST
ln -s A "$FRAMEWORK/Versions/Current"
ln -s "Versions/Current/Chromium Framework" "$FRAMEWORK/Chromium Framework"
ln -s "Versions/Current/Resources" "$FRAMEWORK/Resources"
fi

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>mien-desktop</string>
<key>CFBundleIdentifier</key><string>$IDENTIFIER</string>
<key>CFBundleName</key><string>$PRODUCT</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VERSION</string>
<key>CFBundleVersion</key><string>$VERSION</string>
<key>LSMinimumSystemVersion</key><string>$MINIMUM</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST

MANIFEST="$OUT/signing-manifest.tsv"
if [ "$NESTED" = "fixtures" ]; then
cat > "$MANIFEST" <<'TSV'
# role<TAB>path relative to .app<TAB>jit|none
app	.	jit
app-main	Contents/MacOS/mien-desktop	jit
chromium	Contents/Frameworks/Chromium	jit
renderer-helper	Contents/Frameworks/RendererHelper	jit
helper	Contents/Frameworks/OtherHelper	none
framework	Contents/Frameworks/Chromium Framework.framework/Versions/A/Chromium Framework	none
xray	Contents/Resources/xray	none
TSV
else
  # No nested payload to classify: the kernel and the engine are installed under
  # the data directory, so the bundle is the app binary and nothing else.
  cat > "$MANIFEST" <<'TSV'
# role<TAB>path relative to .app<TAB>jit|none
app	.	jit
app-main	Contents/MacOS/mien-desktop	jit
TSV
fi

# Name the artefact after the architecture that actually produced it. A release
# build for a different architecture must not inherit this suffix.
ARCH=$(uname -m)
case "$ARCH" in
  arm64) SUFFIX=macos-arm64 ;;
  x86_64) SUFFIX=macos-x86_64 ;;
  *) fail "unknown host architecture: $ARCH" ;;
esac
: "${DMG_NAME:=$PRODUCT-$VERSION-$SUFFIX.dmg}"
echo "build-bundle: host=$ARCH suffix=$SUFFIX bundle=$PRODUCT version=$VERSION nested=$NESTED dmg=$DMG_NAME${NOTES:+ notes=$NOTES}"

# 更新清单里的 `url` 必须是更新器真能下载、且签名真覆盖的那份字节：签名签在
# `$PRODUCT.app.tar.gz` 上，所以 URL 指向它，而不是 DMG。裸文件名无法下载，发布
# runner 上有仓库名，就用这个版本真正会发布的 Release 资产 URL；本地构建没有仓库
# 上下文，保留签名器的默认值并在产物里如实体现。
UPDATE_URL=""
if [ -n "${GITHUB_REPOSITORY:-}" ]; then
  UPDATE_URL="https://github.com/$GITHUB_REPOSITORY/releases/download/v$VERSION/$(basename "$APP").tar.gz"
fi
UPDATE_URL_ARGS=()
[ -n "$UPDATE_URL" ] && UPDATE_URL_ARGS=(--update-url "$UPDATE_URL")

"$SIGNER" \
  --app "$APP" \
  --manifest "$MANIFEST" \
  --output-dir "$OUT/products" \
  --version "$VERSION" \
  --dmg-name "$DMG_NAME" \
  ${UPDATE_URL_ARGS[@]+"${UPDATE_URL_ARGS[@]}"}

# 这里的 Info.plist 是本脚本从 tauri.conf.json 写出来的，再读回来只能证明它是
# 合法 plist，证明不了打包器会照做——写 LSMinimumSystemVersion 的是 `tauri build`，
# 而 CI 不产出真实 bundle。所以不打 PASS：PRD-FR-032 的证据仍是 host_bundle.rs
# 对声明的断言，不是"打包后真的生效"。
plutil -lint "$APP/Contents/Info.plist" >/dev/null \
  || fail "the generated Info.plist is not a valid plist"
echo "build-bundle: Info.plist LSMinimumSystemVersion=$MINIMUM (written here, not by the bundler)"

DMG="$OUT/products/$DMG_NAME"
[ -s "$DMG" ] || fail "the signer did not produce $DMG"
[ -s "$OUT/products/SHA256SUMS" ] || fail "the signer did not produce SHA256SUMS"
pass "真实 hdiutil 产出 DMG 与 SHA256SUMS"

# Run the structural verification again from the outside. The signer already does
# this per target; repeating it here means a silent change inside the signer
# cannot make this script report a pass it did not observe.
codesign --verify --deep --strict "$APP"
# grep the file rather than a pipe: under `set -o pipefail`, `printf | grep -q`
# can return 141 when grep exits early and the writer takes SIGPIPE, which would
# report a failure the signature does not have.
DETAILS=$(mktemp "${TMPDIR:-/tmp}/mien-bundle-details.XXXXXX")
trap 'rm -f "$DETAILS"' EXIT
codesign -dv --verbose=4 "$APP" >"$DETAILS" 2>&1
grep -q 'Signature=adhoc' "$DETAILS" \
  || fail "the signed app is not an AdHoc signature"
grep -Eq 'flags=0x[0-9a-fA-F]+\([^)]*runtime[^)]*\)' "$DETAILS" \
  || fail "the signed app is not using the hardened runtime"
pass "真实 codesign 逐个目标通过 AdHoc 与 hardened runtime 校验"

printf 'build-bundle: %s\n' "$DMG"
