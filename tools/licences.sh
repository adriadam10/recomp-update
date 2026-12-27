#!/usr/bin/env bash
# The licences of what the released programs carry, for a port to put in its package next to the program.
# Why: MIT, ISC and BSD ask for their text and copyright with every copy, and one program has some 50 crates inside.
#   tools/licences.sh > recomp-update-licences.txt
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fetch --locked
registry=${CARGO_HOME:-$HOME/.cargo}/registry/src
printf '==== recomp-update: MIT\n'
cat LICENSE
crates=$(for target in x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-pc-windows-msvc; do
    cargo tree --locked --target "$target" -e normal --prefix none -f '{p}|{l}'
done | sed 's/ ([^)]*)|/|/; s/ (\*)$//' | grep -v '^recomp-update ' | sort -u)
declare -A seen  # (most bring the same text of Apache-2.0)
while IFS='|' read -r crate licence; do
    source=$(echo "$registry"/*/"${crate/ v/-}")
    [ -d "$source" ] || { echo "$crate: no source in $registry" >&2; exit 1; }
    printf '\n==== %s: %s\n' "$crate" "$licence"
    found=
    while IFS= read -r file; do
        found=1 sum=$(sha256sum < "$file")
        if [ -n "${seen[$sum]:-}" ]; then
            printf '(%s: the same text as %s)\n' "${file##*/}" "${seen[$sum]}"
        else
            seen[$sum]="$crate, ${file##*/}"
            cat "$file"
        fi
    done < <(find "$source" -maxdepth 1 -type f \( -iname 'licen[cs]e*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \) | sort)
    [ -n "$found" ] || { echo "$crate: no licence file" >&2; exit 1; }
done <<< "$crates"
printf '\n==== Rust standard library: MIT OR Apache-2.0\nCopyright (c) The Rust Project Contributors: https://www.rust-lang.org/policies/licenses\n'
printf '\n==== musl (Linux): MIT\nCopyright (c) 2005-2020 Rich Felker, et al.: https://git.musl-libc.org/cgit/musl/tree/COPYRIGHT\n'
