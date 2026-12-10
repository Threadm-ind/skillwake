#!/bin/sh
# Install prebuilt skillwake binary for Linux or macOS with SHA-256 verification.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/Threadm-ind/skillwake/master/install.sh | sh
# Optional env vars:
#   SKILLWAKE_INSTALL_DIR  Target directory (default: ~/.local/bin)
#   SKILLWAKE_VERSION      Release tag, e.g. v0.1.0 (default: latest)
#   SKILLWAKE_BASE_URL     Custom release download base URL (for mirrors/testing)

set -eu

REPO="Threadm-ind/skillwake"
INSTALL_DIR="${SKILLWAKE_INSTALL_DIR:-${HOME}/.local/bin}"
VERSION="${SKILLWAKE_VERSION:-}"

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        printf 'skillwake install: required command not found: %s\n' "$1" >&2
        exit 1
    fi
}

need_cmd curl
need_cmd tar
need_cmd awk

OS="$(uname -s)"
ARCH="$(uname -m)"

case "${OS}:${ARCH}" in
    Linux:x86_64|Linux:amd64)
        TARGET="x86_64-unknown-linux-musl"
        ;;
    Linux:aarch64|Linux:arm64)
        TARGET="aarch64-unknown-linux-musl"
        ;;
    Darwin:arm64|Darwin:aarch64)
        TARGET="aarch64-apple-darwin"
        ;;
    Darwin:x86_64)
        TARGET="x86_64-apple-darwin"
        ;;
    *)
        printf 'skillwake install: unsupported platform %s %s\n' "$OS" "$ARCH" >&2
        printf 'Download a binary from https://github.com/%s/releases or install with: cargo install --git https://github.com/%s\n' "$REPO" "$REPO" >&2
        exit 1
        ;;
esac

if [ -n "${SKILLWAKE_BASE_URL:-}" ]; then
    BASE_URL="${SKILLWAKE_BASE_URL%/}"
elif [ -n "$VERSION" ]; then
    case "$VERSION" in
        v*) ;;
        *) VERSION="v${VERSION}" ;;
    esac
    BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
else
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
fi

ASSET="skillwake-${TARGET}.tar.gz"
TMPDIR_INSTALL="$(mktemp -d)"
trap 'rm -rf "$TMPDIR_INSTALL"' EXIT INT TERM

printf 'Downloading %s...\n' "$ASSET"
curl -fsSL "${BASE_URL}/${ASSET}" -o "${TMPDIR_INSTALL}/${ASSET}"
curl -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "${TMPDIR_INSTALL}/SHA256SUMS.txt"

EXPECTED_SHA="$(awk -v asset="$ASSET" '$2 == asset { print $1; exit }' "${TMPDIR_INSTALL}/SHA256SUMS.txt")"
if [ -z "$EXPECTED_SHA" ]; then
    printf 'skillwake install: checksum entry for %s not found in SHA256SUMS.txt\n' "$ASSET" >&2
    exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL_SHA="$(sha256sum "${TMPDIR_INSTALL}/${ASSET}" | awk '{ print $1 }')"
elif command -v shasum >/dev/null 2>&1; then
    ACTUAL_SHA="$(shasum -a 256 "${TMPDIR_INSTALL}/${ASSET}" | awk '{ print $1 }')"
else
    printf 'skillwake install: neither sha256sum nor shasum found; cannot verify download\n' >&2
    exit 1
fi

if [ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]; then
    printf 'skillwake install: SHA-256 mismatch for %s\n  expected: %s\n  actual:   %s\n' \
        "$ASSET" "$EXPECTED_SHA" "$ACTUAL_SHA" >&2
    exit 1
fi

tar -xzf "${TMPDIR_INSTALL}/${ASSET}" -C "$TMPDIR_INSTALL" skillwake
mkdir -p "$INSTALL_DIR"
TMP_BIN="${INSTALL_DIR}/.skillwake.tmp.$$"
cp "${TMPDIR_INSTALL}/skillwake" "$TMP_BIN"
chmod 755 "$TMP_BIN"
mv -f "$TMP_BIN" "${INSTALL_DIR}/skillwake"

printf 'Installed %s\n' "${INSTALL_DIR}/skillwake"
"${INSTALL_DIR}/skillwake" --version

case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
        printf '\nNote: %s is not in your PATH. Add it with:\n  export PATH="%s:$PATH"\n' \
            "$INSTALL_DIR" "$INSTALL_DIR"
        ;;
esac
