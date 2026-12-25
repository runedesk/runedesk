#!/usr/bin/env bash
# Opens the real window and checks that it stays up. It creates a library, so
# run it only on a disposable machine, on Linux with XDG_DATA_HOME pointing
# elsewhere. On a Mac, PICTURE can say where to save a picture of the screen.
set -euo pipefail

app=$1
if [[ $(uname) == Darwin ]]; then
    data="$HOME/Library/Application Support"
    shows_window() { swift "$(dirname "$0")/window.swift" "$running"; }
    look() { [[ -z ${PICTURE:-} ]] || screencapture -x "$PICTURE" || true; }
else
    data=$XDG_DATA_HOME
    # The window stays hidden until its first frame is drawn.
    shows_window() { xwininfo -name RuneDesk 2>/dev/null | grep -q "Map State: IsViewable"; }
    look() { xwininfo -root -tree; }
fi
library=$data/runedesk/native/runedesk.sqlite3

"$app" &
running=$!
trap 'kill "$running" 2>/dev/null || true' EXIT

# A Mac has no `timeout`.
ends_soon() {
    "$@" &
    local program=$!
    for _ in $(seq 20); do
        kill -0 "$program" 2>/dev/null || { wait "$program"; return; }
        sleep 1
    done
    kill "$program"
    return 1
}

for _ in $(seq 60); do
    kill -0 "$running" || { echo "RuneDesk ended by itself"; exit 1; }
    if [[ -s $library ]] && shows_window; then
        sleep 3
        look > /dev/null
        kill -0 "$running" || { echo "RuneDesk ended after opening"; exit 1; }
        ends_soon "$app" || { echo "A second start did not leave it to the first"; exit 1; }
        kill -0 "$running" || { echo "A second start ended the first"; exit 1; }
        echo "RuneDesk drew its window and opened its library, once"
        exit 0
    fi
    sleep 1
done
echo "No window or no library after a minute"
look
exit 1
