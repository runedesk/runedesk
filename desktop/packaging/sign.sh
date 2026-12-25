#!/usr/bin/env bash
# Signs a release, so that the copies of RuneDesk out there accept it: sign.sh <folder that
# collect.sh has checked> <private key of the maintainer>. Needs OpenSSL 3.
set -euo pipefail
folder=$(cd "$1" && pwd)
key=$(realpath "$2")
cd "$(dirname "$0")/.."

public=$(openssl pkey -in "$key" -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d ' \n')
if ! grep -qF "\"$public\"" src/updates.rs; then
    echo "RuneDesk trusts another key, so no copy would accept this release." >&2
    exit 1
fi
cd "$folder"
sha256sum --quiet -c checksums.txt
openssl pkeyutl -sign -rawin -inkey "$key" -in checksums.txt -out checksums.txt.sig
