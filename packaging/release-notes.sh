#!/bin/sh
# Prints the section of CHANGELOG.md for a version. Fails if there is none.
set -eu
notes=$(tr -d '\r' < CHANGELOG.md | awk -v v="$1" '/^## /{on = ($2 == v); next} on')
[ -n "$notes" ] || { echo "No section for $1 in CHANGELOG.md" >&2; exit 1; }
printf '%s\n' "$notes"
