#!/usr/bin/env bash
set -eu
src=${1:?evidence directory}
dst=${2:?scrubbed copy directory, must not exist}
[ ! -e "$dst" ] || { echo "$dst exists" >&2; exit 64; }
mkdir -p "$dst"
cp -R "$src/." "$dst/"
words=${RY03_SCRUB_WORDS:-}
find "$dst" -type f -print0 | while IFS= read -r -d '' file; do
  [ -z "$words" ] || for word in $words; do
    sed -i.bak "s|$word|SCRUBBED|g" "$file" && rm -f "$file.bak"
  done
  sed -i.bak -E 's/[0-9]{1,3}(\.[0-9]{1,3}){3}/0.0.0.0/g; s#/(Users|home)/[^/ ]+#/\1/USER#g' "$file" && rm -f "$file.bak"
done
printf 'scrubbed copy at %s: words list applied, IPv4 addresses and home directories replaced; read it before attaching\n' "$dst"
