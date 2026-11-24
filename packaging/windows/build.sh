#!/usr/bin/env bash
# Construit l'installeur Windows de MCSM depuis Linux (CachyOS / Arch) ou Windows (Git Bash).
#
# Prérequis Arch / CachyOS :
#   sudo pacman -S mingw-w64-gcc nsis
#   rustup target add x86_64-pc-windows-gnu
# Résultat : target/windows/MCSM-<version>-setup.exe
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
target="${TARGET:-x86_64-pc-windows-gnu}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
out="$root/target/windows"
mkdir -p "$out"

# CARGO_EXTRA : options supplémentaires (ex. compilation de std sans composant rustup).
# shellcheck disable=SC2086
cargo build --release --target "$target" ${CARGO_EXTRA:-}

bindir="$root/target/$target/release"
makensis -V2 \
  -DVERSION="$version" \
  -DBINDIR="$bindir" \
  -DOUTFILE="$out/MCSM-$version-setup.exe" \
  packaging/windows/mcsm.nsi

sha256sum "$out/MCSM-$version-setup.exe" | tee "$out/MCSM-$version-setup.exe.sha256"
