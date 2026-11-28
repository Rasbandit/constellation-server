#!/bin/sh
# The public crates (`[package.metadata.rando] public = true`) move to their own repo, so they
# may not reach a server crate: no path dependency (normal, dev or build) on a crate that is not
# public, and no `"../..."` path in their sources or manifests that lands inside a server
# crate's folder (fixtures, `include_str!`). Any folder under crates/ with no mark is a server
# crate, in the workspace or not.
# Usage: check.sh    ROOT=<dir> METADATA=<file> checks another tree (the tests do).
root="${ROOT:-$(cd "$(dirname "$0")/../.." && pwd)}"
meta="${METADATA:-}"
if [ -z "$meta" ]; then
  meta=$(mktemp) || exit 1
  trap 'rm -f "$meta"' EXIT
  (cd "$root" && cargo metadata --format-version 1 --no-deps) > "$meta" || exit 1
fi
fail=0
public=$(jq -r '.packages[] | select(.metadata.rando.public == true) | .name' "$meta")
[ -n "$public" ] || { echo "no crate is marked public"; exit 1; }
# Dependencies: every path dependency of a public crate must be public.
bad=$(jq -r '
  [.packages[] | select(.metadata.rando.public == true) | .name] as $pub
  | .packages[] | select(.metadata.rando.public == true) | . as $p
  | .dependencies[] | select(.path != null and .name != $p.name)
  | select(.name as $n | $pub | index($n) | not)
  | "\($p.name) -> \(.name) (\(.kind // "normal"))"' "$meta")
[ -z "$bad" ] || { echo "$bad" | sed 's/^/public crate depends on a server crate: /'; fail=1; }
# Every folder under crates/ that is not a public crate counts as a server crate, workspace
# member or not (`crates/e2e-ap` is outside the workspace). Each path a public crate names is
# resolved from its own file and from the crate folder: from each literal with `..`, it and
# the literals after it in the same statement (`.rs`, up to `;`) or line (`.toml`) are joined,
# one more at a time (`.join("..").join("e2e")` reads `..`, then `../e2e`).
public_dirs=$(jq -r '.packages[] | select(.metadata.rando.public == true) | .manifest_path' "$meta" \
  | xargs -r -n1 dirname)
server_dirs=$(for d in "$root"/crates/*/; do
  d=$(realpath -m "$d")
  echo "$public_dirs" | grep -qx "$d" || echo "$d"
done)
for dir in $public_dirs; do
  find "$dir" -type d -name target -prune -o -type f \( -name '*.rs' -o -name '*.toml' \) -print \
    | while IFS= read -r file; do
      perl -0777 -ne '
        my $end = $ARGV =~ /\.toml$/ ? qr/\n/ : qr/;/;
        for my $st (split $end, $_) {
          my @l = grep { $_ ne "CARGO_MANIFEST_DIR" } ($st =~ /"((?:[^"\\]|\\.)*)"/g);
          for my $i (grep { $l[$_] =~ /\.\./ } 0 .. $#l) {
            print join("/", @l[$i .. $_]), "\n" for $i .. $#l;
          }
        }' "$file" | sort -u | while IFS= read -r lit; do
        rel=${lit#/}
        for base in "$(dirname "$file")" "$dir"; do
          target=$(realpath -m "$base/$rel")
          for s in $server_dirs; do
            case "$target/" in "$s"/*) echo "public crate reads a server crate's files: $file: $lit" ;; esac
          done
        done
      done
    done
done > "${meta}.paths"
if [ -s "${meta}.paths" ]; then sort -u "${meta}.paths"; fail=1; fi
rm -f "${meta}.paths"
[ "$fail" -eq 0 ] && echo "public boundary ok: $(echo "$public" | wc -l) public crates"
exit "$fail"
