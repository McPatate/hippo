#!/bin/sh
# Install or update hippo:
#   curl -fsSL https://github.com/McPatate/hippo/releases/latest/download/install.sh | sh
set -eu
URL=https://github.com/McPatate/hippo/releases/latest/download
DIR=${HIPPO_INSTALL_DIR:-$HOME/.local/bin}

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) T=aarch64-apple-darwin ;;
  Darwin-x86_64) T=x86_64-apple-darwin ;;
  Linux-x86_64) T=x86_64-unknown-linux-gnu ;;
  Linux-aarch64 | Linux-arm64) T=aarch64-unknown-linux-gnu ;;
  *) echo "hippo: no prebuilt binary for $(uname -sm); use: cargo install --git https://github.com/McPatate/hippo" >&2; exit 1 ;;
esac
A=hippo-$T.tar.gz
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

curl -fsSL -o "$TMP/$A" "$URL/$A"
curl -fsSL -o "$TMP/$A.sha256" "$URL/$A.sha256"
# sha256sum where there is one: shasum is perl, which complains about a locale the machine lacks.
if command -v sha256sum >/dev/null 2>&1; then SUM="sha256sum"; else SUM="shasum -a 256"; fi
(cd "$TMP" && LC_ALL=C $SUM -c "$A.sha256" >/dev/null) || { echo "hippo: checksum mismatch, aborting" >&2; exit 1; }
tar -xzf "$TMP/$A" -C "$TMP"
mkdir -p "$DIR"
mv "$TMP/hippo" "$DIR/hippo"
echo "🦛 $("$DIR/hippo" --version) installed to $DIR/hippo"
case ":$PATH:" in *":$DIR:"*) ;; *) echo "   add $DIR to your PATH" ;; esac
