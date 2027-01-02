#!/bin/bash
# fuzz.sh SECONDS [TARGET...]: fuzzes the targets, all by default, side by side, each in so many
# processes as JOBS says. Needs cargo-fuzz and a nightly, which FUZZ_TOOLCHAIN may name.
set -euo pipefail
cd "$(dirname "$0")/.."
shopt -s nullglob
cargo=(cargo "+${FUZZ_TOOLCHAIN:-nightly}" fuzz)
seconds=$1
shift
files=(*/fuzz/fuzz_targets/*.rs */*/fuzz/fuzz_targets/*.rs)
# Some targets write files, and wait for the disk to have them.
tmp=${TMPDIR:-/tmp}
[ ! -d /dev/shm ] || tmp=/dev/shm
pids=()
for target in "${@:-${files[@]}}"; do
	target=$(basename "$target" .rs)
	file=$(printf '%s\n' "${files[@]}" | grep "/$target\.rs$") || { echo "no target $target" >&2; exit 1; }
	crate=${file%/fuzz_targets/*}
	corpus=$crate/corpus/$target
	mkdir -p "$corpus"
	# The dependencies they share are of the versions the server is built with.
	cp Cargo.lock "$crate"
	"${cargo[@]}" build --fuzz-dir "$crate" "$target"
	TMPDIR=$tmp "${cargo[@]}" run --fuzz-dir "$crate" --jobs "${JOBS:-1}" "$target" "$corpus" "$crate/seeds/$target" -- \
		-max_total_time="$seconds" -max_len=4096 -timeout=10 \
		-ignore_crashes=0 -ignore_timeouts=0 -ignore_ooms=0 >"$corpus.log" 2>&1 &
	pids+=("$!:$corpus.log")
done
status=0
for pid in "${pids[@]}"; do
	log=${pid#*:}
	if wait "${pid%%:*}"; then
		echo "$(basename "$log" .log): $(tail -n 1 "$log")"
	else
		echo "$(basename "$log" .log): FAILED, see $log"
		tail -n 40 "$log"
		status=1
	fi
done
exit $status
