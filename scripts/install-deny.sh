#!/bin/bash
set -euo pipefail
case "$(uname -m)" in
  x86_64) hash=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c ;;
  aarch64) hash=7058ed596d0c395c793f8b9da2a5f9c1701bcf80988bead0e3774b30fc15b68d ;;
  *) exit 1 ;;
esac
dir=$(mktemp -d)
gh release download 0.22.3 -R EmbarkStudios/cargo-deny -p "cargo-deny-0.22.3-$(uname -m)-unknown-linux-musl.tar.gz" -O "$dir/deny.tgz"
echo "$hash  $dir/deny.tgz" | sha256sum -c -
tar xzf "$dir/deny.tgz" -C "$dir" --strip-components=1 --wildcards '*/cargo-deny'
echo "$dir" >> "$GITHUB_PATH"
