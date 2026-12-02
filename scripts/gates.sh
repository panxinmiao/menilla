#!/usr/bin/env bash
# The land gate chain: every gate in order, stopping at the first failure.
#
# engine-deps, fmt, clippy, reference, test, test-no-install, doc-links, message-catalog,
# web-runtime, player-clippy, player-tests, frame. A failed gate prints its log tail and exits nonzero.
# WOW_DATA picks the install (set and empty: none) and TMPDIR holds the scratch files; the script
# sets BENILLA_REQUIRE_DATA, BENILLA_ADDON_CORPUS, BENILLA_SKIP_LOG for
# its gates. BENILLA_RE names the benilla-re checkout the reference gate compares `reference/` with.
# `.github/workflows/ci.yml` runs the shared checks on every pull request and native tests
# when a trusted run has access to Myth.
#
#   scripts/gates.sh
set -uo pipefail

# Gate the checkout $PWD is in, not this file's: a caller in one worktree may run another's copy
# by absolute path. Outside a checkout of this repo, gate this file's own checkout.
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(git rev-parse --show-toplevel 2>/dev/null || true)"
[ -n "$root" ] && [ -f "$root/crates/menilla/Cargo.toml" ] || root="$here"
cd "$root" || exit 1
echo "gating: $root"

corpus=""
[ -d "$root/wow-addons-vanilla" ] && corpus="+corpus"
resolve_wow() { cargo run -q --locked -p benilla-formats --example where 2>/dev/null; }

log="$(mktemp "${TMPDIR:-/tmp}/benilla-gates.XXXXXX")"
skips="$(mktemp "${TMPDIR:-/tmp}/benilla-gates-skips.XXXXXX")"
trap 'rm -f "$log" "$skips"' EXIT

# libtest hides a passing test's output, so `install.rs`'s `skipped` also appends each data-gated
# skip to `$BENILLA_SKIP_LOG`; this prints them, grouped, after a test rung and empties the file.
report_skips() { # $1 = rung name
    [ -s "$skips" ] || return 0
    echo "  $1: $(wc -l <"$skips" | tr -d ' ') data-gated tests SKIPPED on this machine —"
    sort "$skips" | uniq -c | sort -rn | sed 's/^ *\([0-9]*\) \(.*\)/    \1 × \2/'
    echo "    (they run where the data is: docs/CONTRIBUTING.md, \"Setting up\")"
    : >"$skips"
}

# ── Timing ───────────────────────────────────────────────────────────────────────────────────────
# target/.gates-timing gets one tab-separated line per gate: UTC time, HEAD's short sha, gate,
# seconds, verdict. A skipped gate is logged at 0 s, the whole chain as `chain`.
timing="target/.gates-timing"
chain_t0=$SECONDS
tree_sha="$(git rev-parse --short HEAD 2>/dev/null || echo '-')"
note_timing() { # $1 = gate, $2 = seconds, $3 = verdict
    [ -d target ] || return 0
    printf '%s\t%s\t%s\t%s\t%s\n' "$(date -u +%FT%TZ)" "$tree_sha" "$1" "$2" "$3" >>"$timing" 2>/dev/null || true
}

run() {
    local name="$1"
    shift
    local t0=$SECONDS
    if ! "$@" >"$log" 2>&1; then
        echo "GATE FAILED: $name ($((SECONDS - t0)) s)"
        note_timing "$name" "$((SECONDS - t0))" "FAILED"
        # The failing test or error first: a test gate's tail is the doc-test noise after it.
        grep -E 'panicked at|^---- .* ----$|^test .* FAILED$|^ +(FAIL|SIGSEGV|SIGABRT|SIGKILL|TIMEOUT) \[|^error(\[E[0-9]+\])?:' "$log" | head -40
        tail -30 "$log"
        exit 1
    fi
    echo "gate ok: $name ($((SECONDS - t0)) s)"
    note_timing "$name" "$((SECONDS - t0))" "ok"
}

run engine-deps python3 scripts/check-engine-deps.py
run fmt cargo fmt --all -- --check
run clippy cargo clippy --workspace --all-targets -- -D warnings

# test: where the install resolves and the `wow-addons-vanilla` corpus link exists,
# BENILLA_REQUIRE_DATA=1 refuses a data-gated test that skips; with the install alone it would
# fail every corpus test. `$wow_data` is resolved once, for the shipping tests and capture gates.
wow_data="$(resolve_wow || true)"
require_data=""
if [ -n "$wow_data" ] && [ -n "$corpus" ]; then
    require_data=1
else
    echo "gates: NOTE — install or addon corpus not found here (install='${wow_data:-none}'," \
         "corpus=$([ -d "$root/wow-addons-vanilla" ] && echo yes || echo no)):" \
         "data-gated tests skip silently on this machine"
fi
# reference: `reference/` is byte for byte benilla-re's tables at `reference/PIN`. It needs a
# benilla-re checkout ($BENILLA_RE, else `../benilla-re` beside the repo, else beside the main
# checkout when this is a linked worktree) and skips with a line where there is none, unless data
# is required (BENILLA_REQUIRE_DATA, set above where the install and corpus are, or by the caller).
re_checkout=""
primary="$(cd "$(git rev-parse --git-common-dir 2>/dev/null)/.." 2>/dev/null && pwd || true)"
if [ -n "${BENILLA_RE:-}" ] && [ ! -d "$BENILLA_RE/tables" ]; then
    echo "GATE FAILED: reference (BENILLA_RE=$BENILLA_RE holds no benilla-re checkout)"
    exit 1
fi
for c in "${BENILLA_RE:-}" "$root/../benilla-re" "${primary:+$primary/../benilla-re}"; do
    if [ -n "$c" ] && [ -d "$c/tables" ]; then re_checkout="$c"; break; fi
done
if [ -n "$re_checkout" ]; then
    run reference scripts/sync-reference.py "$re_checkout" --check
elif [ -n "$require_data" ] || [ "${BENILLA_REQUIRE_DATA:-}" = "1" ]; then
    echo "GATE FAILED: reference (no benilla-re checkout: set BENILLA_RE, or clone it beside the repo)"
    exit 1
else
    echo "gate SKIPPED: reference (no benilla-re checkout found: BENILLA_RE, ../benilla-re)"
    note_timing reference 0 SKIPPED
fi

run test env ${require_data:+BENILLA_REQUIRE_DATA=1} BENILLA_SKIP_LOG="$skips" "$root/scripts/unit-tests.sh" --workspace
run doctest "$root/scripts/doc-tests.sh" --workspace
report_skips test

# test-no-install: refuses a test that reads the install without `wow_data_or_skip!`. `WOW_DATA=`
# (set, empty) is the resolver's "no install"; no build reads it, so the test binaries are reused.
run test-no-install env -u BENILLA_REQUIRE_DATA WOW_DATA= "$root/scripts/unit-tests.sh" --workspace

# doc-links: refuses a doc link to a `crate::`, `super::`, `self::` or `Self::` path whose leaf is
# declared nowhere in the workspace. Narrow on purpose: every other unresolved link is a convention.
run doc-links scripts/doc-links.py

# message-catalog: `crates/benilla-ui/src/messages/catalog.rs` is what the vendored messages table
# generates, byte for byte.
run message-catalog scripts/gen-message-catalog.py --check

run web-runtime node --test "$root"/web/runtime/*.test.mjs
run web-workers node scripts/Test-WebWorkers.mjs

# Exercise the shipping native-client feature graph independently from the dev workspace.
run player-clippy cargo clippy --locked -p menilla --no-default-features -- -D warnings
run player-tests env ${wow_data:+WOW_DATA="$wow_data"} \
    ${corpus:+BENILLA_ADDON_CORPUS="$root/wow-addons-vanilla"} \
    ${require_data:+BENILLA_REQUIRE_DATA=1} BENILLA_SKIP_LOG="$skips" \
    "$root/scripts/unit-tests.sh" --locked -p benilla-formats -p menilla-app \
    --no-default-features --features menilla-app/native-client --lib
report_skips player-tests

if [ -n "$wow_data" ]; then
    mkdir -p target/frame-gate || exit 1
    run world-frame cargo run --locked -p menilla-worldview -- --data "$wow_data" --silent \
        --capture "$root/target/frame-gate/world.png"
    run login-frame cargo run --locked -p menilla -- --data "$wow_data" --silent \
        --capture "$root/target/frame-gate/login.png"
elif [ "${BENILLA_REQUIRE_DATA:-}" = "1" ]; then
    echo "GATE FAILED: frame (no WoW install found, and data is required)"
    exit 1
else
    echo "gate SKIPPED: frame (set WOW_DATA to exercise the Myth viewer and login screen)"
    note_timing frame 0 SKIPPED
fi

echo "ALL GATES GREEN ($((SECONDS - chain_t0)) s; per-gate seconds in $timing)"
note_timing chain "$((SECONDS - chain_t0))" ok
