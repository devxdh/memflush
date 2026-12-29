#!/usr/bin/env bash
set -euo pipefail

REPO="devxdh/memflush"
BIN_NAME="mfl"
VERSION="${MEMFLUSH_VERSION:-latest}"
INSTALL_DIR="${MEMFLUSH_INSTALL_DIR:-${HOME}/.local/bin}"

detect_target() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"

  case "$os" in
    Linux)
      case "$arch" in
        x86_64|amd64) echo "x86_64-unknown-linux-musl" ;;
        aarch64|arm64) echo "aarch64-unknown-linux-musl" ;;
        *) echo "Unsupported Linux architecture: $arch" >&2; exit 1 ;;
      esac
      ;;
    Darwin)
      case "$arch" in
        x86_64) echo "x86_64-apple-darwin" ;;
        arm64|aarch64) echo "aarch64-apple-darwin" ;;
        *) echo "Unsupported macOS architecture: $arch" >&2; exit 1 ;;
      esac
      ;;
    *)
      echo "Unsupported OS: $os (use install.ps1 on Windows)" >&2
      exit 1
      ;;
  esac
}

verify_sha256() {
  local file="$1"
  local sums_file="$2"
  local expected actual

  expected="$(awk -v f="$(basename "$file")" '$2 == f { print $1 }' "$sums_file")"
  if [ -z "$expected" ]; then
    echo "Checksum entry for $(basename "$file") not found in SHA256SUMS.txt" >&2
    exit 1
  fi

  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$file" | awk '{ print $1 }')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$file" | awk '{ print $1 }')"
  else
    echo "Neither sha256sum nor shasum found; cannot verify download integrity." >&2
    exit 1
  fi

  if [ "$expected" != "$actual" ]; then
    echo "SHA-256 mismatch! expected=$expected actual=$actual" >&2
    exit 1
  fi
}

main() {
  local target base_url archive_name
  target="$(detect_target)"
  archive_name="${BIN_NAME}-${target}.tar.gz"

  if [ "$VERSION" = "latest" ]; then
    base_url="https://github.com/${REPO}/releases/latest/download"
  else
    base_url="https://github.com/${REPO}/releases/download/${VERSION}"
  fi

  # Not `local`, because the EXIT trap runs after `main` returns.
  tmp_dir="$(mktemp -d)"
  trap 'rm -rf "$tmp_dir"' EXIT

  echo "Downloading ${archive_name}..."
  local extracted_bin="$BIN_NAME"
  if ! curl -fsSL "${base_url}/${archive_name}" -o "${tmp_dir}/${archive_name}"; then
    # Fallback for older releases (<= v0.2.0) published under the `memflush-*` binary name.
    archive_name="memflush-${target}.tar.gz"
    extracted_bin="memflush"
    echo "Falling back to ${archive_name}..."
    curl -fsSL "${base_url}/${archive_name}" -o "${tmp_dir}/${archive_name}"
  fi
  curl -fsSL "${base_url}/SHA256SUMS.txt" -o "${tmp_dir}/SHA256SUMS.txt"

  echo "Verifying SHA-256 checksum..."
  verify_sha256 "${tmp_dir}/${archive_name}" "${tmp_dir}/SHA256SUMS.txt"

  mkdir -p "$INSTALL_DIR"
  tar -xzf "${tmp_dir}/${archive_name}" -C "$tmp_dir"
  install -m 0755 "${tmp_dir}/${extracted_bin}" "${INSTALL_DIR}/${BIN_NAME}"

  echo "Installed ${BIN_NAME} to ${INSTALL_DIR}/${BIN_NAME}"
  if [ "${MEMFLUSH_SETUP:-0}" = "1" ]; then
    "${INSTALL_DIR}/${BIN_NAME}" setup --start --yes
  else
    echo "Next steps:"
    echo "  mfl setup --start   # start local proxy service and configure API-key agents"
    echo "  mfl smoke           # test local proxy and any exported API key"
    echo "  mfl doctor          # verify proxy, env vars, and harness wiring"
  fi
  case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *) echo "Add ${INSTALL_DIR} to your PATH: export PATH=\"${INSTALL_DIR}:\$PATH\"" ;;
  esac
}

main "$@"
