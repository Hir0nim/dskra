#!/bin/sh
set -eu

REPO="Hir0nim/dskra"
ASSET="dskra-x86_64-unknown-linux-musl.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/latest/download"
INSTALL_DIR="${DSKRA_INSTALL_DIR:-/usr/local/bin}"

arch="$(uname -m)"
if [ "$(uname -s)" != "Linux" ] || [ "$arch" != "x86_64" ]; then
    echo "dskra: prebuilt binary is only available for Linux x86_64 (detected $(uname -s) ${arch})." >&2
    echo "Build from source instead: https://github.com/${REPO}#option-2-build-from-source" >&2
    exit 1
fi

tmpdir="$(mktemp -d)"
trap 'rm -rf "$tmpdir"' EXIT INT TERM

echo "Downloading ${ASSET}..."
curl -fsSL -o "${tmpdir}/${ASSET}" "${BASE_URL}/${ASSET}"
curl -fsSL -o "${tmpdir}/${ASSET}.sha256" "${BASE_URL}/${ASSET}.sha256"

echo "Verifying checksum..."
(cd "$tmpdir" && sha256sum -c "${ASSET}.sha256")

tar -xzf "${tmpdir}/${ASSET}" -C "$tmpdir" dskra

if [ "$(id -u)" -eq 0 ] || [ -w "$INSTALL_DIR" ]; then
    mkdir -p "$INSTALL_DIR"
    install -m 755 "${tmpdir}/dskra" "${INSTALL_DIR}/dskra"
else
    sudo mkdir -p "$INSTALL_DIR"
    sudo install -m 755 "${tmpdir}/dskra" "${INSTALL_DIR}/dskra"
fi

echo "Installed dskra to ${INSTALL_DIR}/dskra"
"${INSTALL_DIR}/dskra" --help | head -n 1
