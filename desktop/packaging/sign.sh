#!/usr/bin/env bash
# Signs a release, so that the copies of RuneDesk out there accept it: sign.sh <folder that
# collect.sh has checked> <private key of the maintainer> <private key for Android>. Needs
# OpenSSL 3, Java, and the apksigner.jar of Android's build tools in APKSIGNER.
set -euo pipefail
folder=$(cd "$1" && pwd)
key=$(realpath "$2")
android_key=$(realpath "$3")
apksigner=$(realpath "$APKSIGNER")
cd "$(dirname "$0")/.."
certificate=$PWD/packaging/android/certificate.pem

public=$(openssl pkey -in "$key" -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d ' \n')
if ! grep -qF "\"$public\"" src/updates.rs; then
    echo "RuneDesk trusts another key, so no copy would accept this release." >&2
    exit 1
fi
cd "$folder"
sha256sum --quiet -c checksums.txt

# Android wants a signature inside the app, so the app and its checksum change here. This
# stops if the certificate belongs to another key.
app=$(echo runedesk-app-*-android.apk)
java -jar "$apksigner" sign --key "$android_key" --cert "$certificate" "$app"
rm -f "$app.idsig"
files=$(sed 's/^[^ ]* [ *]//' checksums.txt)
# shellcheck disable=SC2086 # One file per line, without spaces.
sha256sum --text $files > checksums.txt

openssl pkeyutl -sign -rawin -inkey "$key" -in checksums.txt -out checksums.txt.sig
