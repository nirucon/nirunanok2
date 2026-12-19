#!/usr/bin/env bash
# The service against a simulated nanoKONTROL2 (an ALSA sequencer client that
# answers like the box), with stand-ins for wpctl, niructl, pw-dump,
# notify-send and nirudictate that only log their calls.
#
#   tests/sim.sh [BINDIR]     default BINDIR: target/debug
#
# Needs /dev/snd/seq (the snd-seq module). Touches nothing outside a
# temporary directory: settings, runtime files and the box's "memory" live
# there.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=$(cd "${1:-$ROOT/target/debug}" && pwd)
[ -w /dev/snd/seq ] || { echo "sim: no /dev/snd/seq; skipped"; exit 0; }
T=$(mktemp -d)
PIDS=()
cleanup() {
  for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null || :; done
  exec 3>&- 2>/dev/null || :
  wait 2>/dev/null || :
  rm -rf "$T"
}
trap cleanup EXIT
fail() { echo "sim: FAIL: $*"; echo "--- calls"; cat "$T/calls" 2>/dev/null; echo "--- service"; cat "$T/d.log"; echo "--- box"; cat "$T/simout"; echo "--- monitor"; cat "$T/mon" 2>/dev/null; exit 1; }

mkdir -p "$T/run" "$T/cfg" "$T/home" "$T/fake"
chmod 700 "$T/run"
export XDG_RUNTIME_DIR=$T/run XDG_CONFIG_HOME=$T/cfg HOME=$T/home
: > "$T/calls"
for p in wpctl notify-send nirudictate pw-dump niructl; do
  cat > "$T/fake/$p" <<FAKE
#!/bin/sh
echo "\$(basename "\$0") \$*" >> "$T/calls"
case "\$(basename "\$0") \$1 \$2" in
  "wpctl get-volume"*) echo "Volume: 0.40" ;;
  "pw-dump "*) echo "[]" ;;
  "niructl subscribe"*) printf '%s\n' "{\"event\":\"hello\",\"state\":{\"focused\":\"0x1\",\"windows\":[{\"id\":\"0x1\",\"class\":\"NIRUTERM\"}]}}"; exec sleep 600 ;;
  "niructl dnd status") echo "dnd off" ;;
esac
exit 0
FAKE
  chmod +x "$T/fake/$p"
done
export PATH="$T/fake:$PATH"

mkfifo "$T/simin"
"$BIN/nirunanok2" simulate --scene "$T/scene" < "$T/simin" > "$T/simout" 2>&1 &
PIDS+=($!)
exec 3>"$T/simin"
box() { echo "$*" >&3; sleep 0.15; }
"$BIN/nirunanok2d" > "$T/d.log" 2>&1 &
PIDS+=($!)

st() { "$BIN/nirunanok2" status --json 2>/dev/null || echo '{}'; }
wait_for() { # PATTERN [SECONDS]: until the status matches
  for _ in $(seq 1 $((${2:-5} * 10))); do st | grep -q "$1" && return 0; sleep 0.1; done
  fail "status never matched $1: $(st)"
}
wait_for '"scene":true'
st | grep -q '"buttons":"toggle"' || fail "buttons not toggle: $(st)"
st | grep -q '"leds":"internal"' || fail "LEDs not internal"

# Soft takeover: wpctl says 0.40 (CC 51). A fader at 30 waits, at 51 it takes over.
box move fader1 30
grep -q 'set-volume @DEFAULT_AUDIO_SINK@' "$T/calls" && fail "the volume jumped before pickup"
grep -q 'get-volume @DEFAULT_AUDIO_SINK@' "$T/calls" || fail "the volume was not read"
box move fader1 51
box move fader1 60
grep -q 'set-volume @DEFAULT_AUDIO_SINK@ 0.402' "$T/calls" || fail "no volume at pickup"
grep -q 'set-volume @DEFAULT_AUDIO_SINK@ 0.472' "$T/calls" || fail "no volume after pickup"

# Toggle-mode buttons: both halves of the toggle are presses.
box press m1; box press m1
[ "$(grep -c 'set-mute @DEFAULT_AUDIO_SINK@ toggle' "$T/calls")" = 2 ] || fail "M1 is not a press each time"
box press track_next
grep -q 'niructl do tag_next' "$T/calls" || fail "TRACK > did not change workspace"
box press rec
grep -q 'nirudictate toggle' "$T/calls" || fail "REC did not toggle NIRUDICTATE"
box press marker_set; sleep 0.4
grep -q 'niructl dnd toggle' "$T/calls" || fail "MARKER SET alone did not toggle DND"

# CYCLE + MARKER SET: the REAPER layer.
# By address: another program may have a port with the same name.
VPORT=$(st | sed -n 's/.*"reaper_port":"\([0-9:]*\)".*/\1/p')
"$BIN/nirunanok2" monitor "$VPORT" > "$T/mon" 2>&1 &
PIDS+=($!)
for _ in $(seq 1 30); do grep -q ready "$T/mon" && break; sleep 0.1; done
echo press cycle >&3; echo press marker_set >&3; sleep 0.3
wait_for '"layer":"reaper"'
grep -q 'repeat' "$T/calls" && fail "the combo also ran CYCLE's action"
box press play
grep -q '^cc 16 41 127$' "$T/mon" || fail "PLAY was not sent to REAPER"
grep -q '^cc 16 41 0$' "$T/mon" || fail "PLAY's release was not sent"
box move fader2 100
grep -q '^cc 16 1 100$' "$T/mon" || fail "fader 2 was not sent to REAPER"
# With REAPER's report, the faders pick up REAPER's values.
printf 'v1\ntransport 0 0 0\ntrack 3 90 64 1 0 0\n' > "$T/run/nirunanok2/reaper-state.tmp"
mv "$T/run/nirunanok2/reaper-state.tmp" "$T/run/nirunanok2/reaper-state"
sleep 0.2
box move fader3 10
grep -q '^cc 16 2 ' "$T/mon" && fail "fader 3 jumped in REAPER"
box move fader3 89
grep -q '^cc 16 2 89$' "$T/mon" || fail "fader 3 did not pick up REAPER's value"

# Status lights: read, back up, change, store, verify; then LEDs follow REAPER.
"$BIN/nirunanok2" lights on > "$T/lights" 2>&1 || { cat "$T/lights"; fail "lights on"; }
grep -q 'Status lights on' "$T/lights" || fail "lights on said: $(cat "$T/lights")"
wait_for '"leds":"external"'
st | grep -q '"buttons":"momentary"' || fail "buttons not momentary after lights on"
ls "$T/cfg/nirux/nanokontrol2/backups/original.syx" >/dev/null || fail "no backup"
sleep 0.3
grep -q '^led 34 127$' "$T/simout" || fail "S3 LED not lit for REAPER's solo"
grep -q '^led 42 127$' "$T/simout" || fail "STOP LED not lit"
# Momentary buttons now: press and release are one press.
box press s3
[ "$(grep -c '^cc 16 34 127$' "$T/mon")" = 1 ] || fail "a momentary press was not one press"
"$BIN/nirunanok2" lights restore > "$T/lights" 2>&1 || { cat "$T/lights"; fail "restore"; }
wait_for '"leds":"internal"'
st | grep -q '"buttons":"toggle"' || fail "buttons not toggle after restore"

# The box goes away and comes back.
echo quit >&3; exec 3>&-
wait_for '"connected":false'

# One service per user whatever its runtime directory: a second start exits,
# and --replace stops an instance that lives under another runtime directory
# (as one started outside the session would).
OLD=$(st | sed -n 's/.*"pid":\([0-9]*\).*/\1/p')
OLD=${OLD:-$(pgrep -u "$(id -u)" -x nirunanok2d | while read -r p; do tr '\0' '\n' < /proc/$p/environ | grep -qx "HOME=$HOME" && echo "$p"; done | head -1)}
[ -n "$OLD" ] || fail "cannot find the running service"
mkdir -p "$T/run2" && chmod 700 "$T/run2"
XDG_RUNTIME_DIR=$T/run2 timeout 5 "$BIN/nirunanok2d" > "$T/d2.log" 2>&1 || fail "a second start did not exit quietly"
kill -0 "$OLD" 2>/dev/null || fail "a second start stopped the first"
XDG_RUNTIME_DIR=$T/run2 "$BIN/nirunanok2d" --replace > "$T/d3.log" 2>&1 &
PIDS+=($!)
for _ in $(seq 1 50); do kill -0 "$OLD" 2>/dev/null || break; sleep 0.1; done
kill -0 "$OLD" 2>/dev/null && fail "--replace did not stop the instance under another runtime dir"
for _ in $(seq 1 50); do [ -S "$T/run2/nirunanok2/control.sock" ] && break; sleep 0.1; done
[ -S "$T/run2/nirunanok2/control.sock" ] || fail "the replacement did not start"

# Without XDG_RUNTIME_DIR and without a session it says so in its log.
kill "${PIDS[-1]}" 2>/dev/null; sleep 0.5
env -u XDG_RUNTIME_DIR -u DISPLAY "$BIN/nirunanok2d" > "$T/d4.log" 2>&1 &
PIDS+=($!)
sleep 0.8
LOG=$HOME/.local/state/nirunanok2/service.log
grep -q 'runtime dir /run/user/\|XDG_RUNTIME_DIR is not set' "$LOG" || fail "no word about the runtime dir: $(cat "$LOG")"
echo "sim: ok"
