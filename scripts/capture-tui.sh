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

capture() {
  if command -v magick >/dev/null; then
    magick import -window "$window" "$destination/$1.png"
  else
    import -window "$window" "$destination/$1.png"
  fi
  test -s "$destination/$1.png"
}

capture start
xdotool key 2
sleep 0.4
capture accounts
xdotool key 3
sleep 0.4
capture config
xdotool key q
