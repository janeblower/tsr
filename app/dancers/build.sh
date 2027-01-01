#!/bin/sh
# Makes app/ui/public/dancers out of the clips: this program draws them in large dots, pack.ts packs that.
# usage: [DANCERS_HEIGHT=140] [DANCERS_PER_BEAT=6] app/dancers/build.sh
set -e
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cargo run --release --locked -- "$work" "${DANCERS_HEIGHT:-140}" "${DANCERS_PER_BEAT:-6}"
node ../ui/src/features/dancers/pack.ts "$work" ../ui/public/dancers
