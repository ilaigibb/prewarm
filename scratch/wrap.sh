#!/usr/bin/env bash
# RUSTC_WRAPPER: our crates run with the red causes on, each into CAUSES/<crate>[-test].
case " $* " in *" incremental="*|*"-Cincremental="*) ;; *) exec "$@" ;; esac
name=; test=; prev=
for a in "$@"; do [ "$prev" = --crate-name ] && name=$a; [ "$a" = --test ] && test=-test; prev=$a; done
out="$CAUSES/$name$test"
start=$(date +%s.%N)
RUSTC_BOOTSTRAP=1 "$@" -Zincremental-red-cause -Zincremental-push-dep-graph=no -Zincremental-item-checks=no -Zincremental-mono-items=no -Zincremental-patch-lines=no 2> "$out.err"
code=$?
grep -v '^RED-CAUSE ' "$out.err" >&2
grep '^RED-CAUSE ' "$out.err" > "$out.red"
echo "$name$test $(echo "$(date +%s.%N) - $start" | bc)" >> "$CAUSES/log"
exit $code
