#!/bin/bash
# RUSTC_WRAPPER: saves how Cargo calls rustc for `engine`.
a=" $* "
if [[ $a == *" --crate-name engine "* ]]; then
  k=lib; [[ $a == *" --test "* ]] && k=test
  { export -p; printf 'cd %q\nset --' "$PWD"; printf ' %q' "${@:2}"; echo; } > "$EXP_DIR/$k.sh"
fi
exec "$@"
