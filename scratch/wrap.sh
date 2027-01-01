#!/usr/bin/env bash
# RUSTC_WRAPPER: our crates run with the red causes on (MODE=causes) and a profile, each into CAUSES/<crate>[-test].
# STEADY=1 gives each of our crates an identity (-C metadata) that does not depend on its dependencies.
case " $* " in *" incremental="*|*"-Cincremental="*) ;; *) exec "$@" ;; esac
name=; test=; prev=; args=()
for a in "$@"; do [ "$prev" = --crate-name ] && name=$a; [ "$a" = --test ] && test=-test; prev=$a; done
metadata=; id=$(echo "$name$test" | sha256sum | cut -c1-16)
for a in "$@"; do case "$a" in metadata=*) metadata=${a#metadata=}; [ -n "$STEADY" ] && a="metadata=$id" ;; esac; args+=("$a"); done
out="$CAUSES/$name$test"; mkdir -p "$out.prof"
more=(-Zself-profile="$out.prof")
[ "$MODE" = causes ] && more+=(-Zincremental-red-cause -Zincremental-push-dep-graph=no -Zincremental-item-checks=no -Zincremental-mono-items=no -Zincremental-patch-lines=no)
start=$(date +%s.%N)
RUSTC_BOOTSTRAP=1 "${args[@]}" "${more[@]}" 2> "$out.err"
code=$?
grep -v '^RED-CAUSE ' "$out.err" >&2
grep '^RED-CAUSE ' "$out.err" > "$out.red"
echo "$name$test $(echo "$(date +%s.%N) - $start" | bc) $metadata" >> "$CAUSES/log"
exit $code
