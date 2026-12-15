#!/usr/bin/env bash
# Generate the Tauri updater signing key outside the repository.
set -euo pipefail

fail() {
  echo "updater-keygen: $*" >&2
  exit 1
}

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
REPO_ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/../.." && pwd -P)
KEY_PATH="${TAURI_KEY_PATH:-${HOME}/.config/mien/tauri-updater.key}"

# Pinned to the version release.yml signs with: a key pair is only useful while the
# signer that made it and the signer that uses it agree on the format.
TAURI_CLI_VERSION="2.11.0"

usage() {
  cat >&2 <<'EOF'
Usage: updater-keygen.sh [--key-path PATH]

The key path must be outside this repository. The signer prompts for the
private-key password on this terminal and does not echo it; keep it in a
password manager, never in Git.
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --key-path) [ "$#" -ge 2 ] || fail "--key-path needs a value"; KEY_PATH=$2; shift 2 ;;
    --help|-h) usage; exit 0 ;;
    *) fail "unknown argument: $1" ;;
  esac
done

case "$KEY_PATH" in
  /*) ;;
  *) KEY_PATH="$PWD/$KEY_PATH" ;;
esac
case "$KEY_PATH" in
  "$REPO_ROOT"|"$REPO_ROOT"/*) fail "private key path must be outside the repository: $KEY_PATH" ;;
esac

# The parent may not exist yet, so `cd` cannot resolve it. Walk up to the nearest
# existing ancestor, resolve that physically, and check the result: `cd`/`pwd` keep
# the logical path, so a symlink pointing into the repository would otherwise pass
# the check above and put the private key in Git.
name=$(basename -- "$KEY_PATH")
probe=$(dirname -- "$KEY_PATH")
rest=""
while [ ! -d "$probe" ]; do
  rest="$(basename -- "$probe")${rest:+/$rest}"
  probe=$(dirname -- "$probe")
done
physical=$(CDPATH= cd -- "$probe" && pwd -P)
case "$physical" in
  "$REPO_ROOT"|"$REPO_ROOT"/*) fail "private key path resolves inside the repository: $physical/${name}" ;;
esac
KEY_PATH="$physical${rest:+/$rest}/$name"

[ ! -e "$KEY_PATH" ] || fail "refusing to overwrite existing key: $KEY_PATH"
[ ! -e "${KEY_PATH}.pub" ] || fail "refusing to overwrite existing public key: ${KEY_PATH}.pub"

# The repository does not depend on the Tauri CLI (the desktop binary is built with
# cargo), so the pinned CLI is fetched on demand rather than requiring a global
# install. A `tauri` already on PATH is used as-is.
if command -v tauri >/dev/null 2>&1; then
  SIGNER=(tauri)
elif command -v bunx >/dev/null 2>&1; then
  SIGNER=(bunx --bun "@tauri-apps/cli@${TAURI_CLI_VERSION}")
else
  fail "needs the tauri CLI, or bunx (install Bun) to fetch @tauri-apps/cli@${TAURI_CLI_VERSION}"
fi

old_umask=$(umask)
umask 077
mkdir -p "$(dirname -- "$KEY_PATH")"
# No --password: an argument would be readable in `ps` for as long as the key is
# written. The signer prompts twice on this terminal, which is where it belongs.
if ! "${SIGNER[@]}" signer generate --write-keys "$KEY_PATH"; then
  umask "$old_umask"
  rm -f "$KEY_PATH" "${KEY_PATH}.pub"
  fail "tauri signer generate failed; no key was retained"
fi
umask "$old_umask"
[ -s "$KEY_PATH" ] || fail "Tauri did not create a private key at $KEY_PATH"
[ -s "${KEY_PATH}.pub" ] || fail "Tauri did not create a public key at ${KEY_PATH}.pub"
chmod 600 "$KEY_PATH"
chmod 644 "${KEY_PATH}.pub"

cat <<EOF
Updater key generated locally.
Private key: $KEY_PATH
Public key:  ${KEY_PATH}.pub

Next, three separate steps:
  1. Commit the public key:  cp "${KEY_PATH}.pub" deploy/updater.pubkey
  2. Add two repository secrets (Settings > Secrets and variables > Actions >
     New repository secret). This workflow has no protected release environment.
       TAURI_SIGNING_PRIVATE_KEY           the file content of $KEY_PATH
       TAURI_SIGNING_PRIVATE_KEY_PASSWORD  the password you just typed
  3. Keep $KEY_PATH out of the repository, out of CI logs, and in a password manager.

The private key content was not printed and was not written to the repository.
EOF
