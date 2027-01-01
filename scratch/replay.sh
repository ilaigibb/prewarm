#!/bin/bash
# replay.sh <lib|test> <label> [flags]: runs a saved call again, alone, from nothing, with 4 job slots.
# RUSTC_BIN picks the compiler. Every line it prints gets the time in front.
out="$EXP_DIR/out/$1-$2"; bin="$RUSTC_BIN"; call="$EXP_DIR/$1.sh"; heap="$WANT_HEAP"; conf="$WANT_CONF"; load="$WANT_LOAD"; shift 2; more=("$@")
mkdir -p "$out"; rm -rf "$EXP_DIR/inc"; mkdir "$EXP_DIR/inc"
fifo="$EXP_DIR/jobs"; rm -f "$fifo"; mkfifo "$fifo"; exec 9<>"$fifo"; printf '+++' >&9
inc="$EXP_DIR/inc"
source "$call"
args=(); for x in "$@"; do [[ $x == incremental=* ]] && x="incremental=$inc"; args+=("$x"); done
unset MAKEFLAGS MFLAGS; export CARGO_MAKEFLAGS="-j4 --jobserver-auth=fifo:$fifo" RUSTC_BOOTSTRAP=1
[[ $heap ]] && export HEAP_DIR="$out" MALLOC_CONF="$conf"
[[ $load ]] && load="env LD_PRELOAD=$load"
/usr/bin/time -f '%e s, %U+%S s of CPU, peak RAM %M KB' -o "$out/time.txt" $load "$bin" "${args[@]}" "${more[@]}" > "$out/stdout.txt" 2> >(while IFS= read -r l; do printf '%s %s\n' "$(date +%s%3N)" "$l"; done > "$out/stderr.txt")
code=$?
echo "$(basename "$out"): exit $code, $(cat "$out/time.txt")"
[[ $code == 0 ]] || tail -c 3000 "$out/stderr.txt"
