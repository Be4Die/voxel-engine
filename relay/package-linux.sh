#!/usr/bin/env bash
# Build, test and package the standalone relay without client or game binaries.
set -euo pipefail
umask 022
cd "$(dirname "$0")/.."
if [[ $(uname -s) != Linux || $(uname -m) != x86_64 ]]; then
    echo "This archive targets Linux x86_64" >&2
    exit 1
fi
target=${CARGO_TARGET_DIR:-"$PWD/target"}
out=${1:-"$target/release"}
mkdir -p "$target" "$out"
target=$(cd "$target" && pwd)
out=$(cd "$out" && pwd)
stage=$(mktemp -d "$target/relay-stage.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
name=engine-relay-linux-x86_64
mkdir -p "$stage/$name/deploy"
cargo build --locked --release -p engine-relay --bin engine-relay
install -m 755 "$target/release/engine-relay" "$stage/$name/engine-relay"
install -m 644 docs/relay.ru.md "$stage/$name/README.ru.md"
install -m 644 relay/deploy/{Caddyfile,engine-relay.service} "$stage/$name/deploy/"
ENGINE_RELAY_TEST_BINARY="$stage/$name/engine-relay" cargo test --locked -p engine-relay
(
    cd "$stage/$name"
    sha256sum engine-relay README.ru.md deploy/* > SHA256SUMS
)
tar --sort=name --format=gnu --owner=0 --group=0 --numeric-owner \
    --mtime="@${SOURCE_DATE_EPOCH:-0}" -C "$stage" -cf - "$name" \
    | gzip -n >"$stage/$name.tar.gz"
mv "$stage/$name.tar.gz" "$out/$name.tar.gz"
(
    cd "$out"
    sha256sum "$name.tar.gz" >"$name.tar.gz.sha256"
    sha256sum --check "$name.tar.gz.sha256"
)
printf '%s\n' "$out/$name.tar.gz"
