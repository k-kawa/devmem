#!/bin/sh
# Installs the devmem binary from GitHub Releases.
#
#   curl -fsSL https://raw.githubusercontent.com/k-kawa/devmem/main/install.sh | sh
#
# Environment:
#   DEVMEM_VERSION      release tag to install, e.g. v0.1.0 (default: latest)
#   DEVMEM_INSTALL_DIR  where to put the binary (default: ~/.local/bin)
set -eu

repo="k-kawa/devmem"
version="${DEVMEM_VERSION:-latest}"
install_dir="${DEVMEM_INSTALL_DIR:-$HOME/.local/bin}"

say() { printf 'devmem: %s\n' "$*" >&2; }
fail() { say "$*"; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || fail "needs '$1'"; }

need uname
need tar
need mktemp

case "$(uname -s)" in
  Darwin) os=apple-darwin ;;
  Linux) os=unknown-linux-musl ;;
  *) fail "unsupported OS: $(uname -s) (macOS and Linux only)" ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  arm64 | aarch64) arch=aarch64 ;;
  *) fail "unsupported CPU: $(uname -m)" ;;
esac
# An x86_64 shell under Rosetta still runs on Apple silicon.
if [ "$os" = apple-darwin ] && [ "$arch" = x86_64 ] &&
  [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
  arch=aarch64
fi
target="$arch-$os"
asset="devmem-$target.tar.gz"

if [ "$version" = latest ]; then
  base="https://github.com/$repo/releases/latest/download"
else
  base="https://github.com/$repo/releases/download/$version"
fi

download() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --proto '=https' --tlsv1.2 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q --https-only -O "$2" "$1"
  else
    fail "needs 'curl' or 'wget'"
  fi
}

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM

say "downloading $asset ($version)"
download "$base/$asset" "$tmp/$asset" || fail "download failed: $base/$asset"
download "$base/$asset.sha256" "$tmp/$asset.sha256" || fail "download failed: $base/$asset.sha256"

expected="$(cut -d ' ' -f 1 <"$tmp/$asset.sha256")"
if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$tmp/$asset" | cut -d ' ' -f 1)"
elif command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "$tmp/$asset" | cut -d ' ' -f 1)"
else
  fail "needs 'sha256sum' or 'shasum' to verify the download"
fi
[ "$expected" = "$actual" ] || fail "checksum mismatch for $asset"

tar -xzf "$tmp/$asset" -C "$tmp"
mkdir -p "$install_dir"
# Replace through a rename so a running devmem is not overwritten in place.
cp "$tmp/devmem-$target/devmem" "$install_dir/.devmem.new"
chmod 755 "$install_dir/.devmem.new"
mv -f "$install_dir/.devmem.new" "$install_dir/devmem"

say "installed $("$install_dir/devmem" --version) to $install_dir/devmem"
case ":$PATH:" in
  *":$install_dir:"*) ;;
  *) say "add $install_dir to your PATH to run 'devmem'" ;;
esac
