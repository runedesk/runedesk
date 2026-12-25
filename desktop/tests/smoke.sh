#!/usr/bin/env bash
# Opens the real window and checks that it stays up. It creates a library, so
# run it only on a disposable machine with XDG_DATA_HOME pointing elsewhere.
set -euo pipefail

app=$1
library=$XDG_DATA_HOME/runedesk/native/runedesk.sqlite3

"$app" &
running=$!
trap 'kill "$running" 2>/dev/null || true' EXIT

# The window stays hidden until its first frame is drawn.
shows_window() {
    xwininfo -name RuneDesk 2>/dev/null | grep -q "Map State: IsViewable"
}

for _ in $(seq 60); do
    kill -0 "$running" || { echo "RuneDesk ended by itself"; exit 1; }
    if [[ -s $library ]] && shows_window; then
        sleep 3
        kill -0 "$running" || { echo "RuneDesk ended after opening"; exit 1; }
        timeout 20 "$app" || { echo "A second start did not leave it to the first"; exit 1; }
        kill -0 "$running" || { echo "A second start ended the first"; exit 1; }
        echo "RuneDesk drew its window and opened its library, once"
        exit 0
    fi
    sleep 1
done
echo "No window or no library after a minute"
xwininfo -root -tree
exit 1
