#!/usr/bin/env bash
# The e2e driver's update fixtures (<dir>) or the unit tests' vectors, signed with throw-away keys.

set -euo pipefail

usage() {
    echo "usage: $0 <dir> | vectors" >&2
    exit 2
}

[[ $# -eq 1 ]] || usage
command -v minisign > /dev/null || { echo "minisign is missing: brew install minisign" >&2; exit 1; }

repo=$(cd "$(dirname "$0")/.." && pwd)
keys=$(mktemp -d)
trap 'rm -rf "$keys"' EXIT

target=x86_64-pc-windows-msvc
comment() { echo "wingspan v$1 $2 $target"; }

# Two throw-away key pairs, no password (-W); -E: Ed25519, not minisign 2's post-quantum default.
minisign -G -E -W -p "$keys/test.pub" -s "$keys/test.key" > /dev/null
minisign -G -E -W -p "$keys/other.pub" -s "$keys/other.key" > /dev/null

# sign <key name> <file> <signature file> <trusted comment> [-l]
sign() {
    minisign -S -s "$keys/$1.key" -m "$2" -x "$3" -t "$4" ${5:+"$5"} > /dev/null
}

if [[ $1 == vectors ]]; then
    out="$repo/tests/data/update"
    mkdir -p "$out"
    cp "$keys/test.pub" "$out/key.pub"
    printf 'wingspan update test vector: stands in for wingspan.exe\n' > "$out/payload.txt"
    printf 'wingspan update test vector: another file\n' > "$out/other.txt"
    sign test "$out/payload.txt" "$out/v9.9.9.minisig" "$(comment 9.9.9 wingspan.exe)"
    sign test "$out/payload.txt" "$out/v0.9.0.minisig" "$(comment 0.9.0 wingspan.exe)"
    sign test "$out/other.txt" "$out/other-file.minisig" "$(comment 9.9.9 wingspan.exe)"
    sign test "$out/payload.txt" "$out/wrong-file.minisig" "$(comment 9.9.9 other.exe)"
    sign other "$out/payload.txt" "$out/other-key.minisig" "$(comment 9.9.9 wingspan.exe)"
    sign test "$out/payload.txt" "$out/legacy.minisig" "$(comment 9.9.9 wingspan.exe)" -l
    echo "vectors written to $out"
    exit 0
fi

out=$1
mkdir -p "$out"
out=$(cd "$out" && pwd)
test_key=$(sed -n 2p "$keys/test.pub")
# Its own target folder, so the normal release exe is never a test build.
build_dir="$repo/target/update-fixtures"

command -v llvm-readobj > /dev/null || { echo "llvm-readobj is missing (see the builder rules' PATH)" >&2; exit 1; }

# build <version> <file name in $out> [<target folder> <cargo argument>...]
build() {
    local version=$1 name=$2 dir=${3:-$build_dir}
    shift $(($# < 3 ? $# : 3))
    (
        cd "$repo"
        CARGO_TARGET_DIR="$dir" WINGSPAN_TEST_PUBKEY="$test_key" WINGSPAN_TEST_VERSION="$version" \
            XWIN_ACCEPT_LICENSE=1 cargo xwin build --release --locked --target "$target" \
            --features update-test-key "$@"
    )
    cp "$dir/$target/release/wingspan.exe" "$out/$name"
}

# dll_flag <file in $out>: its DependentLoadFlags, as the linker wrote them.
dll_flag() {
    llvm-readobj --coff-load-config "$out/$1" | sed -n 's/^ *DependentLoadFlags: //p'
}

build 0.0.1 wingspan.exe
build 9.9.9 newer.exe
build 0.0.0 older.exe
build 10.0.0 newest.exe
build 0.1.0-rc.1 rc.exe
# The linker takes the last /DEPENDENTLOADFLAG: this one undoes .cargo/config.toml's.
build 0.0.1 nodllflag.exe "$build_dir/no-dll-flag" \
    --config 'target.x86_64-pc-windows-msvc.rustflags=["-C","link-arg=/DEPENDENTLOADFLAG:0x0"]'

# The new versions that fail to start: a package of their own, each signed as wingspan v9.9.9.
(
    cd "$repo/tests/fixtures/broken-updates"
    CARGO_TARGET_DIR="$build_dir/broken-updates" XWIN_ACCEPT_LICENSE=1 \
        cargo xwin build --release --locked --target "$target" --bins
)
cp "$build_dir/broken-updates/$target/release/exits-at-handover.exe" "$out/broken.exe"
cp "$build_dir/broken-updates/$target/release/exits-once-it-runs.exe" "$out/crashes.exe"
cp "$build_dir/broken-updates/$target/release/exits-later.exe" "$out/slow-broken.exe"

sign test "$out/newer.exe" "$out/newer.exe.minisig" "$(comment 9.9.9 wingspan.exe)"
sign test "$out/newer.exe" "$out/newer.wrong-file.minisig" "$(comment 9.9.9 other.exe)"
sign other "$out/newer.exe" "$out/newer.other-key.minisig" "$(comment 9.9.9 wingspan.exe)"
sign test "$out/older.exe" "$out/older.exe.minisig" "$(comment 0.0.0 wingspan.exe)"
sign test "$out/newest.exe" "$out/newest.exe.minisig" "$(comment 10.0.0 wingspan.exe)"
sign test "$out/broken.exe" "$out/broken.exe.minisig" "$(comment 9.9.9 wingspan.exe)"
sign test "$out/crashes.exe" "$out/crashes.exe.minisig" "$(comment 9.9.9 wingspan.exe)"
sign test "$out/slow-broken.exe" "$out/slow-broken.exe.minisig" "$(comment 9.9.9 wingspan.exe)"

# A build that ignored the feature or the version would make every scenario meaningless.
for exe in wingspan.exe newer.exe older.exe newest.exe rc.exe nodllflag.exe; do
    grep -q -a -F 'TEST BUILD: trusts a test key' "$out/$exe" \
        || { echo "$exe does not announce itself as a test build" >&2; exit 1; }
    grep -q -a -F "$test_key" "$out/$exe" \
        || { echo "$exe does not hold the test key" >&2; exit 1; }
done
# DLL search: System32 only for builds an update installs; the exe's folder first for the control.
for exe in wingspan.exe newer.exe newest.exe; do
    [[ $(dll_flag "$exe") == 0x800 ]] || { echo "$exe: DependentLoadFlags $(dll_flag "$exe"), want 0x800" >&2; exit 1; }
done
[[ $(dll_flag nodllflag.exe) == 0x0 ]] || { echo "nodllflag.exe: DependentLoadFlags $(dll_flag nodllflag.exe), want 0x0" >&2; exit 1; }
echo "fixtures written to $out"
