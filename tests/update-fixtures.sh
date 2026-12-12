#!/usr/bin/env bash
# Builds what the update tests need, on the Mac, with throw-away minisign
# keys made in a temporary folder and deleted at the end: no secret key is
# ever kept, and none of these keys is trusted by a release build.
#
#   tests/update-fixtures.sh <dir>     the end-to-end driver's fixtures
#   tests/update-fixtures.sh vectors   the unit tests' vectors, in tests/data/update
#
# <dir> gets (copy it to the VM and give the driver `--fixtures <its path>`;
# the names and versions are the driver's, see tests/e2e/scenarios_update.rs):
#   wingspan.exe              the app under test: feature update-test-key,
#                             version 0.0.1, trusting the test key
#   newer.exe                 the same build at version 9.9.9
#   older.exe                 the same build at version 0.0.0
#   newest.exe                the same build at version 10.0.0
#   rc.exe                    the same build at version 0.1.0-rc.1, a release
#                             candidate newer than wingspan.exe (start at
#                             login's hand-over compares the two)
#   broken.exe                tests/fixtures/broken-updates, exits-at-handover:
#                             ends at once when started with --handover (a
#                             new version that cannot start)
#   crashes.exe               tests/fixtures/broken-updates, exits-once-it-runs:
#                             says it runs, then ends before it is ready (a
#                             new version that crashes in its own start)
#   slow-broken.exe           tests/fixtures/broken-updates, exits-later: ends
#                             5 s after it was started with --handover,
#                             never saying it runs
#   nodllflag.exe             wingspan.exe's build linked with
#                             /DEPENDENTLOADFLAG:0x0, so the loader looks for
#                             the DLLs it imports next to it first (the
#                             control of planted_dll_is_ignored)
#   newer.exe.minisig         newer.exe, test key, "wingspan v9.9.9 wingspan.exe x86_64-pc-windows-msvc"
#   newer.wrong-file.minisig  newer.exe, test key, "wingspan v9.9.9 other.exe x86_64-pc-windows-msvc"
#   newer.other-key.minisig   newer.exe, another key, the right comment
#   older.exe.minisig         older.exe, test key, "wingspan v0.0.0 wingspan.exe x86_64-pc-windows-msvc"
#   newest.exe.minisig        newest.exe, test key, "wingspan v10.0.0 wingspan.exe x86_64-pc-windows-msvc"
#   broken.exe.minisig        broken.exe, test key, "wingspan v9.9.9 wingspan.exe x86_64-pc-windows-msvc"
#   crashes.exe.minisig       crashes.exe, test key, "wingspan v9.9.9 wingspan.exe x86_64-pc-windows-msvc"
#   slow-broken.exe.minisig   slow-broken.exe, test key, "wingspan v9.9.9 wingspan.exe x86_64-pc-windows-msvc"
#
# tests/data/update gets the vectors src/update.rs tests with (public key,
# signatures and the signed text only):
#   key.pub                   the vectors' public key
#   payload.txt               stands in for wingspan.exe
#   other.txt                 another file
#   v9.9.9.minisig            payload.txt, "wingspan v9.9.9 wingspan.exe x86_64-pc-windows-msvc"
#   v0.9.0.minisig            payload.txt, "wingspan v0.9.0 wingspan.exe x86_64-pc-windows-msvc"
#   other-file.minisig        other.txt, the v9.9.9 comment
#   wrong-file.minisig        payload.txt, "wingspan v9.9.9 other.exe x86_64-pc-windows-msvc"
#   other-key.minisig         payload.txt, another key, the v9.9.9 comment
#   legacy.minisig            payload.txt, the v9.9.9 comment, legacy (not prehashed) format
#
# Needs minisign 2 (`brew install minisign`; `-E` makes Ed25519 keys, which
# wingspan verifies, instead of minisign 2's post-quantum default) and, for
# <dir>, cargo-xwin and llvm-readobj with the PATH from the builder rules. The builds use
# their own target folder, target/update-fixtures, so the normal release
# exe in target/x86_64-pc-windows-msvc is never a test build.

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

# Two throw-away Ed25519 key pairs without a password (-W).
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
# Arrays in cargo's configuration add up, and the linker takes the last
# /DEPENDENTLOADFLAG it is given: this one undoes .cargo/config.toml's.
build 0.0.1 nodllflag.exe "$build_dir/no-dll-flag" \
    --config 'target.x86_64-pc-windows-msvc.rustflags=["-C","link-arg=/DEPENDENTLOADFLAG:0x0"]'

# The new versions that fail to start: a package of its own (no wingspan
# code in it), each signed as wingspan v9.9.9.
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

# The wingspan builds must say what they are (a build that ignored the
# feature or the version would make every scenario meaningless).
for exe in wingspan.exe newer.exe older.exe newest.exe rc.exe nodllflag.exe; do
    grep -q -a -F 'TEST BUILD: trusts a test key' "$out/$exe" \
        || { echo "$exe does not announce itself as a test build" >&2; exit 1; }
    grep -q -a -F "$test_key" "$out/$exe" \
        || { echo "$exe does not hold the test key" >&2; exit 1; }
done
# The DLL search: System32 only for the builds an update installs, the
# exe's own folder first for the control.
for exe in wingspan.exe newer.exe newest.exe; do
    [[ $(dll_flag "$exe") == 0x800 ]] || { echo "$exe: DependentLoadFlags $(dll_flag "$exe"), want 0x800" >&2; exit 1; }
done
[[ $(dll_flag nodllflag.exe) == 0x0 ]] || { echo "nodllflag.exe: DependentLoadFlags $(dll_flag nodllflag.exe), want 0x0" >&2; exit 1; }
echo "fixtures written to $out"
