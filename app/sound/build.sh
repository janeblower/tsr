#!/bin/sh
# Builds ac3.wasm and dts.wasm, which the server has in it: ./build.sh [DIRECTORY FOR THEM]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$here"
# Else the paths of this machine would be in it, and it would be another file on each.
home=${CARGO_HOME:-$HOME/.cargo}
export RUSTFLAGS="--remap-path-prefix=$home=/cargo --remap-path-prefix=$here=/sound"
for codec in ac3 dts; do
	cargo build --release --locked --target wasm32-unknown-unknown --features $codec
	install -m644 "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/tsr_sound.wasm" "${1:-.}/$codec.wasm"
done
