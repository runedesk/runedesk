#!/usr/bin/env bash
# Opens the app in a new simulator of an iPhone: check.sh <archive of the app for the
# simulator> <version> <where to save a picture of the screen>.
set -euo pipefail

archive=$1
version=$2
picture=$3
id=app.runedesk.mobile
folder=$(mktemp -d)
ditto -x -k "$archive" "$folder"
app=$folder/RuneDesk.app
[[ $(plutil -extract CFBundleShortVersionString raw "$app/Info.plist") == "${version%%-*}" ]] \
    || { echo "It does not say $version"; exit 1; }

phone=$(xcrun simctl create "RuneDesk test" "iPhone 16")
trap 'xcrun simctl delete "$phone"' EXIT
xcrun simctl bootstatus "$phone" -b
xcrun simctl install "$phone" "$app"
data="$(xcrun simctl get_app_container "$phone" $id data)/Library/Application Support/runedesk/native"
log=$folder/log.txt
: > "$log"
# Without `-q`, which ends the command before it with an error.
runs() { xcrun simctl spawn "$phone" launchctl list | grep "$id" > /dev/null; }
look() { xcrun simctl io "$phone" screenshot "$picture"; }
fail() {
    echo "$1"
    look
    cat "$log"
    xcrun simctl spawn "$phone" log show --last 3m --style compact \
        --predicate "eventMessage CONTAINS 'runedesk' AND messageType >= 16" | tail -n 100
    exit 1
}
xcrun simctl launch --stdout="$log" --stderr="$log" "$phone" $id || fail "iOS did not open it"
for _ in $(seq 60); do
    runs || fail "RuneDesk ended by itself"
    if [[ -s $data/runedesk.sqlite3 ]]; then
        sleep 5
        look
        runs || fail "RuneDesk ended after opening"
        [[ ! -e $data/crashes.txt ]] || fail "RuneDesk had an internal error"
        echo "RuneDesk opened its window and its library"
        exit 0
    fi
    sleep 1
done
fail "No library after a minute"
