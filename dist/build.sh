#!/bin/sh
# Builds the static binaries of a release and their checksums into target/dist.
# usage: dist/build.sh [x86_64|aarch64|armv7]...   all of them by default
set -e
cd "$(dirname "$0")/.."
target=${CARGO_TARGET_DIR:-target}
[ $# -gt 0 ] || set -- x86_64 aarch64 armv7
# Messages of panics hold the paths of sources: those of this machine are nobody's business.
RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=$PWD=tsr"
# Short relocations, and one copy of functions that are the same.
RUSTFLAGS="$RUSTFLAGS -C link-arg=--pack-dyn-relocs=relr -C link-arg=--icf=all"
export RUSTFLAGS
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
export CC_armv7_unknown_linux_musleabihf=clang
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_LINKER=rust-lld
mkdir -p "$target/dist"
files=
for arch; do
	triple=$arch-unknown-linux-musl
	if [ "$arch" = armv7 ]; then
		triple=${triple}eabihf
		rustup target add "$triple"
	fi
	cargo build --release --locked -p tsr --target "$triple"
	install -m 755 "$target/$triple/release/tsr" "$target/dist/tsr-linux-$arch"
	files="$files tsr-linux-$arch"
done
cd "$target/dist"
# shellcheck disable=SC2086 # a list of names
sha256sum $files | tee SHA256SUMS
