#!/usr/bin/env bash
# Turns a folder with the packages of every system into a release: checks that it holds all
# of this version and nothing else, and lists the checksums.
set -euo pipefail
folder=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
# GitHub sets these. A tag has to name the version that it builds.
if [[ ${GITHUB_REF_TYPE:-} == tag && $GITHUB_REF_NAME != "v$version" ]]; then
    echo "The tag is $GITHUB_REF_NAME, but this is version $version." >&2
    exit 1
fi

# RuneDesk looks for the files for Windows and the AppImage by name. Other letters than these
# are not safe, because GitHub changes them.
expected=$(LC_ALL=C sort <<END_OF_LIST
runedesk-app-v$version-x86_64-pc-windows-msvc-setup.exe
runedesk-app-v$version-x86_64-pc-windows-msvc.zip
runedesk-app-$version-x86_64.AppImage
runedesk-app-$version-amd64.deb
runedesk-app-$version-x86_64.rpm
runedesk-app-$version-x86_64.pkg.tar.zst
runedesk-app-$version-macos-universal.zip
runedesk-app-$version-android.apk
runedesk-app-$version-ios.ipa
END_OF_LIST
)
cd "$folder"
rm -f checksums.txt
if ! diff <(echo "$expected") <(LC_ALL=C ls -A) >&2; then
    echo "A release has to hold what is marked with <, and nothing marked with >." >&2
    exit 1
fi
# shellcheck disable=SC2086 # One file per line, without spaces.
sha256sum --text $expected > checksums.txt
cat checksums.txt
