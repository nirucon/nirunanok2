#!/usr/bin/env bash
# The settings app in a private Xvfb, against the service and a simulated
# nanoKONTROL2, with HOME and every XDG directory in a temporary folder.
# Checks: the window maps and draws, a second start raises the first and
# exits, the picture follows the box (screenshots differ after moves), the
# action picker opens with Enter and a choice made with the keyboard is
# written to a new preset (Default stays read-only), Ctrl+Q quits.
#
#   tests/xvfb.sh [BINDIR]     default BINDIR: target/debug
#
# With NIRUNANOK2_SHOTS=DIR the screenshots are kept there.
# Skipped without /dev/snd/seq, Xvfb, xdotool or ImageMagick.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=$(cd "${1:-$ROOT/target/debug}" && pwd)
[ -w /dev/snd/seq ] || { echo "xvfb: no /dev/snd/seq; skipped"; exit 0; }
for t in Xvfb xdotool import convert; do
  command -v "$t" >/dev/null || { echo "xvfb: no $t; skipped"; exit 0; }
done
T=$(mktemp -d)
PIDS=()
cleanup() {
  for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null || :; done
  exec 3>&- 2>/dev/null || :
  wait 2>/dev/null || :
  rm -rf "$T"
}
trap cleanup EXIT
fail() { echo "xvfb: FAIL: $*"; echo "--- app"; tail -20 "$T/app.log" 2>/dev/null; echo "--- service"; tail -20 "$T/d.log"; exit 1; }

mkdir -p "$T/run" "$T/cfg" "$T/home" "$T/fake" "$T/cache" "$T/data" "$T/shots"
chmod 700 "$T/run"
export XDG_RUNTIME_DIR=$T/run XDG_CONFIG_HOME=$T/cfg HOME=$T/home \
  XDG_CACHE_HOME=$T/cache XDG_DATA_HOME=$T/data
unset DBUS_SESSION_BUS_ADDRESS WAYLAND_DISPLAY || :
# A NIRUX theme, as on a real desktop.
mkdir -p "$T/cfg/niruwm"
printf 'theme = "%s"\n' "${NIRUNANOK2_THEME:-niru-forest-vigil}" > "$T/cfg/niruwm/config.toml"
SHOTS=${NIRUNANOK2_SHOTS:-$T/shots}
mkdir -p "$SHOTS"
for p in wpctl notify-send nirudictate pw-dump niructl; do
  cat > "$T/fake/$p" <<FAKE
#!/bin/sh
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

# A free display number of our own; never the owner's.
N=$((80 + $$ % 40))
while [ -e "/tmp/.X$N-lock" ] || [ -e "/tmp/.X11-unix/X$N" ]; do N=$((N + 1)); done
Xvfb ":$N" -screen 0 "${NIRUNANOK2_SCREEN:-1600x1000}x24" -nolisten tcp > "$T/xvfb.log" 2>&1 &
PIDS+=($!)
export DISPLAY=":$N"
for _ in $(seq 1 50); do xdotool getmouselocation >/dev/null 2>&1 && break; sleep 0.1; done

mkfifo "$T/simin"
"$BIN/nirunanok2" simulate --scene "$T/scene" < "$T/simin" > "$T/simout" 2>&1 &
PIDS+=($!)
exec 3>"$T/simin"
box() { echo "$*" >&3; sleep 0.1; }
"$BIN/nirunanok2d" > "$T/d.log" 2>&1 &
DPID=$!
PIDS+=($DPID)
st() { "$BIN/nirunanok2" status --json 2>/dev/null || echo '{}'; }
for _ in $(seq 1 50); do st | grep -q '"scene":true' && break; sleep 0.1; done
st | grep -q '"scene":true' || fail "the service never saw the box"

"$BIN/nirunanok2" > "$T/app.log" 2>&1 &
APP=$!
PIDS+=($APP)
WIN=
for _ in $(seq 1 50); do
  WIN=$(xdotool search --onlyvisible --class nirunanok2 2>/dev/null | head -1) && [ -n "$WIN" ] && break
  sleep 0.1
done
[ -n "$WIN" ] || fail "no window mapped"
shot() { sleep "${2:-0.5}"; import -window root "$SHOTS/$1.png"; }
colours() { convert "$SHOTS/$1.png" -format %k info:; }

# No window manager: give the window the focus for XTEST keys.
xdotool windowfocus "$WIN" 2>/dev/null || :
shot 01-start 1
[ "$(colours 01-start)" -gt 50 ] || fail "the window looks blank"

# A second start raises the first and exits.
timeout 5 "$BIN/nirunanok2" > "$T/second.log" 2>&1 || fail "the second start did not exit at once"
kill -0 "$APP" || fail "the first instance went away"

# The picture follows the box.
for f in 1 2 3 4 5 6 7 8; do box move "fader$f" $((f * 14)); done
for k in 1 2 3 4 5 6 7 8; do box move "knob$k" $((127 - k * 12)); done
# Fader 1 far from the volume (0.40, 51): it waits, with a mark, to pick up.
box move fader1 30; sleep 0.2; box move fader1 31
shot 02-moved
cmp -s "$SHOTS/01-start.png" "$SHOTS/02-moved.png" && fail "moving faders changed nothing"

# The action picker for the selected control (fader 1): Enter.
xdotool key Return
shot 03-picker
cmp -s "$SHOTS/02-moved.png" "$SHOTS/03-picker.png" && fail "Enter did not open the picker"
xdotool key Escape
sleep 0.3

# Choose the next action with the keyboard: Default is read-only, so the
# change goes into a new preset, "My preset", which becomes active.
xdotool key Return
sleep 0.3
xdotool key Right
xdotool key Return
sleep 0.5
ls "$T/cfg/nirux/nanokontrol2/" > "$T/presets" 2>/dev/null || :
grep -q '^My preset.toml$' "$T/presets" || { cat "$T/presets"; fail "a change to Default did not make \"My preset\""; }
grep -q 'preset = "My preset"' "$T/cfg/nirux/nanokontrol2.toml" || fail "My preset is not active"
shot 04-my-preset

# The REAPER tab, a press, test mode.
xdotool key 2
box press play
shot 05-reaper 0.05
xdotool key t
sleep 0.4
st | grep -q '"test":true' || fail "test mode did not reach the service"
shot 06-test
xdotool key t
sleep 0.4
st | grep -q '"test":true' && fail "test mode stayed on"

# The mouse: a click on the REAPER tab shows the same as the key 2.
sleep 4 # the note from the change above goes away first
xdotool key 1
sleep 0.3
xdotool mousemove --window "$WIN" 220 81 click 1
shot 06b-click 0.4
xdotool key 2
shot 06c-key 0.4
cmp -s "$SHOTS/06b-click.png" "$SHOTS/06c-key.png" || fail "a click on the REAPER tab did not switch tabs"
xdotool mousemove --window "$WIN" 5 5

# The preset list.
xdotool key p
shot 07-presets
xdotool key Escape

# Status lights from the app: the explanation, then Enter turns them on.
xdotool key l
shot 08-lights-confirm
xdotool key Return
for _ in $(seq 1 100); do st | grep -q '"leds":"external"' && break; sleep 0.1; done
st | grep -q '"leds":"external"' || fail "status lights did not turn on from the app"
ls "$T/cfg/nirux/nanokontrol2/backups/original.syx" >/dev/null || fail "no backup from the app"
shot 09-lights-done 1
xdotool key Return
# REAPER's report lights S3, M5, R1 and STOP on the REAPER layer.
"$BIN/nirunanok2" layer reaper >/dev/null || fail "layer reaper"
printf 'v1\ntransport 0 0 0\ntrack 1 90 64 0 0 1\ntrack 3 70 64 1 0 0\ntrack 5 100 40 0 1 0\n' > "$T/run/nirunanok2/reaper-state.tmp"
mv "$T/run/nirunanok2/reaper-state.tmp" "$T/run/nirunanok2/reaper-state"
box move knob1 64
box press rec
shot 10-leds 0.08
sleep 0.6
"$BIN/nirunanok2" layer auto >/dev/null || :

# No box, then no service: the app says so.
echo quit >&3; exec 3>&-
for _ in $(seq 1 50); do st | grep -q '"connected":false' && break; sleep 0.1; done
shot 11-no-box 0.6
kill "$DPID"; wait "$DPID" 2>/dev/null || :
shot 12-no-service 0.8
kill -0 "$APP" || fail "the app went away with the service"

# Ctrl+Q quits.
xdotool key ctrl+q
for _ in $(seq 1 30); do kill -0 "$APP" 2>/dev/null || break; sleep 0.1; done
kill -0 "$APP" 2>/dev/null && fail "Ctrl+Q did not quit"
echo "xvfb: ok"
