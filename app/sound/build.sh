#!/bin/sh
# Builds app/sound/ac3.wasm, which the server has in it: ./build.sh [DIRECTORY FOR IT]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$here"
# Else the paths of this machine would be in it, and it would be another file on each.
home=${CARGO_HOME:-$HOME/.cargo}
export RUSTFLAGS="--remap-path-prefix=$home=/cargo --remap-path-prefix=$here=/sound"
cargo build --release --locked --target wasm32-unknown-unknown
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/tsr_sound.wasm" "${1:-.}/ac3.wasm"
