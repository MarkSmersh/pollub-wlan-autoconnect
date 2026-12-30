#!/usr/bin/env bash
set -euo pipefail

app="$(realpath "$1")"
destination="$(realpath -m "$2")"
mkdir -p "$destination"

fixture="$(mktemp -d)"
terminal=
cleanup() {
  if [[ -n "$terminal" ]]; then
    kill "$terminal" 2>/dev/null || true
    wait "$terminal" 2>/dev/null || true
  fi
  rm -rf -- "$fixture"
}
trap cleanup EXIT

export XDG_CONFIG_HOME="$fixture/config"
export TERM=xterm-256color
settings="$XDG_CONFIG_HOME/pollub-wlan-autoconnect"
mkdir -p "$settings"
cat > "$settings/settings.json" <<'JSON'
{
  "accounts": ["student@example.test", "lab@example.test"],
  "remember_accounts": true,
  "spoof_delay_seconds": 10800
}
JSON

title="POLLUB WLAN screenshot fixture"
xterm -title "$title" -fa "DejaVu Sans Mono" -fs 14 -geometry 96x27+0+0 -u8 -e "$app" &
terminal=$!
window="$(timeout 20s xdotool search --sync --onlyvisible --name "$title" | head -n 1)"
xdotool windowfocus --sync "$window"
sleep 1

if "$app" </dev/null >"$fixture/duplicate.log" 2>&1; then
  echo "A second interface unexpectedly opened" >&2
  exit 1
fi
grep -q 'POLLUB WLAN is already open' "$fixture/duplicate.log"

capture() {
  if command -v magick >/dev/null; then
    magick import -window "$window" "$destination/$1.png"
  else
    import -window "$window" "$destination/$1.png"
  fi
  test -s "$destination/$1.png"
}

signature() {
  if command -v magick >/dev/null; then
    magick identify -format '%#\n' "$destination/$1.png"
  else
    identify -format '%#\n' "$destination/$1.png"
  fi
}

capture start
xdotool key 2
sleep 0.4
capture accounts
xdotool key 3
sleep 0.4
capture config
exec 9>"$settings/session.lock"
flock -n 9
printf '%s' 'Registered. Auto-spoof timer running' >"$settings/status.txt"
printf '%s' "$(( $(date +%s%3N) + 42000 ))" >"$settings/auto-spoof-deadline"
xdotool key 4
sleep 1
capture spoof

unique_screens="$(
  for screen in start accounts config spoof; do
    signature "$screen"
  done | sort -u | wc -l
)"
if [[ "$unique_screens" -ne 4 ]]; then
  echo "Expected four distinct terminal screenshots; captured $unique_screens." >&2
  exit 1
fi

xdotool key q
