#!/bin/sh
# hdr-pattern against tessel-wc's wlroots HDR test server (a private headless
# compositor with one synthetic HDR output, never a real display). The server
# checks the pattern's image description and the pixel under test when the
# window maps, and turns stdin bytes into keys: a = Enter, + = Right, h = H,
# anything else = Escape; m = the output leaves HDR, d = the output goes away.
# Its pixel check is 400 nits in PQ, so every HDR case shows 400 nits (black,
# limited to 19, is covered by the unit tests of src/pattern.rs).
#
#   WLR_BUILD=<wlroots build dir with test-hdr-pattern-server> PATTERN=<hdr-pattern> run_pattern_server.sh
#
# Build the server: meson setup <dir> components/wc/subprojects/wlroots -Dbackground-blur-tests=true
#                   ninja -C <dir> test-hdr-pattern-server
set -u
SERVER=${WLR_BUILD:?set WLR_BUILD}/test-hdr-pattern-server
PATTERN=${PATTERN:?set PATTERN}
R=$(mktemp -d "${TMPDIR:-/var/tmp}/hdr-pattern-test.XXXXXX")
mkdir -m 700 "$R/rt"
failures=0

# case NAME SERVER_ARG FIELD NITS KEYS EXPECTED_EXIT EXPECTED_OUTPUT [CONNECTOR]
case_() {
    name=$1 server_arg=$2 field=$3 nits=$4 keys=$5 want_exit=$6 want=$7 connector=${8:-HEADLESS-1}
    rm -f "$R/in" "$R/server.out"; mkfifo "$R/in"
    XDG_RUNTIME_DIR=$R/rt timeout 30 "$SERVER" $server_arg < "$R/in" > "$R/server.out" 2> "$R/server.err" &
    server=$!
    exec 3> "$R/in"
    for _ in $(seq 100); do [ -s "$R/server.out" ] && break; sleep 0.1; done
    socket=$(head -n1 "$R/server.out")
    XDG_RUNTIME_DIR=$R/rt WAYLAND_DISPLAY=$socket timeout 20 "$PATTERN" "$connector" "$field" "$nits" > "$R/out" 2> "$R/err" &
    client=$!
    if [ -n "$keys" ]; then
        for _ in $(seq 100); do grep -q MAPPED "$R/server.out" && break; sleep 0.1; done
        printf '%s' "$keys" >&3
    fi
    wait "$client"; code=$?
    printf q >&3; exec 3>&-
    wait "$server" 2>/dev/null; server_code=$?
    got="$(cat "$R/out" "$R/err")"
    mapped=$(grep MAPPED "$R/server.out" || true)
    if [ "$code" = "$want_exit" ] && { [ -z "$want" ] || printf "%s" "$got" | grep -qF -- "$want"; } && [ "$server_code" = 0 ]; then
        echo "ok   $name (exit $code; $mapped)"
    else
        echo "FAIL $name: exit $code (want $want_exit), server exit $server_code; output: $got; server: $(cat "$R/server.out" "$R/server.err")"
        failures=$((failures + 1))
    fi
}

case_ "peak accepted"        ""         peak      400 a   0 '{"encoding":"BT2020-PQ-10","nits":400.0}'
case_ "peak raised once"     ""         peak      400 +a  0 '"nits":410.0'
case_ "help hidden, then ok" ""         white     400 ha  0 '"nits":400.0'
case_ "cancelled"            ""         fullFrame 400 x   2 ''
case_ "sRGB reference"       sdr-srgb   sdr-srgb  203 a   0 '{"encoding":"SRGB-10","nits":203.0}'
case_ "Rec.709 reference"    sdr-709    sdr-709   203 a   0 '{"encoding":"BT709-BT1886-10","nits":203.0}'
case_ "HDR turned off"       ""         peak      400 m   1 'HDR was turned off'
case_ "monitor removed"      ""         peak      400 d   1 'was disconnected'
case_ "HDR off at the start" sdr        peak      400 ''  1 'HDR'
case_ "unknown monitor"      ""         peak      400 ''  1 'is not connected' DP-9
rm -rf "$R"
[ "$failures" = 0 ] && echo "all hdr-pattern cases passed"
exit "$failures"
