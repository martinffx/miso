#!/bin/sh
# Installs the latest Miso release:
#   curl -LsSf https://github.com/martinffx/miso/releases/latest/download/miso-installer.sh | sh
# Set MISO_INSTALL_DIR to choose where the binary goes (default ~/.local/bin).
set -eu

repo=martinffx/miso
dir=${MISO_INSTALL_DIR:-$HOME/.local/bin}

case $(uname -s) in
Darwin) os=apple-darwin ;;
Linux) os=unknown-linux-musl ;;
*) echo "miso: unsupported OS $(uname -s)" >&2; exit 1 ;;
esac
case $(uname -m) in
arm64 | aarch64) arch=aarch64 ;;
x86_64 | amd64) arch=x86_64 ;;
*) echo "miso: unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac

asset=miso-$arch-$os.tar.gz
url=https://github.com/$repo/releases/latest/download/$asset
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

echo "Downloading $asset"
curl -fLsS -o "$tmp/$asset" "$url"
curl -fLsS -o "$tmp/$asset.sha256" "$url.sha256"

expected=$(cut -d' ' -f1 <"$tmp/$asset.sha256")
if command -v sha256sum >/dev/null; then
	actual=$(sha256sum "$tmp/$asset" | cut -d' ' -f1)
else
	actual=$(shasum -a 256 "$tmp/$asset" | cut -d' ' -f1)
fi
if [ "$expected" != "$actual" ]; then
	echo "miso: checksum mismatch for $asset" >&2
	exit 1
fi

tar -xzf "$tmp/$asset" -C "$tmp"
mkdir -p "$dir"
mv -f "$tmp/miso" "$dir/miso"
chmod +x "$dir/miso"
echo "Installed $("$dir/miso" --version) to $dir/miso"

case :$PATH: in
*:"$dir":*) ;;
*) echo "Add $dir to your PATH to run miso." ;;
esac
