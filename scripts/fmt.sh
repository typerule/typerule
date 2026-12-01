#!/usr/bin/env bash
# rustfmt on the Rust files of the repository. `cargo fmt` would also open the tests kept in the
# private repository (CONTRIBUTING.md), which a clone of this one does not have.
#
#   scripts/fmt.sh           format them
#   scripts/fmt.sh --check   only say which ones are not formatted
set -euo pipefail
cd "$(dirname "$0")/.."
files=()
while IFS= read -r -d '' f; do [ -f "$f" ] && files+=("$f"); done < <(git ls-files -z --cached --others --exclude-standard '*.rs')
rustfmt --edition 2021 "$@" "${files[@]}"
