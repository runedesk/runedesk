#!/usr/bin/env bash
# Opens the app for the Mac as people get it: check.sh <archive> <where to save a picture of
# the screen>. Only for disposable machines, because the app keeps its library there.
#
# It does not see what a Mac says about an app from the internet that Apple has not checked.
set -euo pipefail

archive=$1
picture=$2
folder=$(mktemp -d)
ditto -x -k "$archive" "$folder"
app=$folder/RuneDesk.app
program=$app/Contents/MacOS/runedesk-app

version=$(basename "$archive" -macos-universal.zip)
version=${version#runedesk-app-}
codesign --verify --strict --verbose=2 "$app"
[[ $(lipo -archs "$program" | wc -w) -eq 2 ]] || { echo "It is not for both processors"; exit 1; }
[[ $("$program" --version) == "runedesk-app $version" ]] || { echo "It does not say $version"; exit 1; }

PICTURE=$picture bash "$(dirname "$0")/../../tests/smoke.sh" "$program"
