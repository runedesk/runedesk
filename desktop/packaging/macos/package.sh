#!/usr/bin/env bash
# Builds the app for Macs with an Apple or an Intel processor, on Linux. Needs Clang
# and LLVM, cargo-about, rcodesign, png2icns, ImageMagick, zip and jq, and in SDKROOT
# what sdk.sh made.
#
# Nobody has a certificate of Apple for RuneDesk. The signature only says that the app is
# whole, and a Mac asks before it opens it the first time.
set -euo pipefail
cd "$(dirname "$0")/../.."

name=runedesk-app
app_name=RuneDesk.app
metadata=$(cargo metadata --locked --no-deps --format-version 1)
version=$(jq -r '.packages[0].version' <<< "$metadata")
target=$(jq -r '.target_directory' <<< "$metadata")
work=$target/packages/macos
app=$work/$app_name
rm -rf "$work"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

export MACOSX_DEPLOYMENT_TARGET=11.0
# A library that sdk.sh describes holds no names, so the Mac looks for them itself.
flags="-Clinker=rust-lld -Clinker-flavor=ld64.lld -Clink-arg=-undefined -Clink-arg=dynamic_lookup"
programs=()
for system in aarch64-apple-darwin x86_64-apple-darwin; do
    names=${system//-/_}
    export "CC_$names=clang" "AR_$names=llvm-ar"
    export "CARGO_TARGET_${names^^}_RUSTFLAGS=$flags"
    cargo build --locked --release --target $system
    programs+=("$target/$system/release/runedesk")
done
llvm-lipo -create "${programs[@]}" -output "$app/Contents/MacOS/$name"
chmod 755 "$app/Contents/MacOS/$name"

sed -e "s/@VERSION@/$version/" -e "s/@NUMBERS@/${version%%-*}/" packaging/macos/Info.plist \
    > "$app/Contents/Info.plist"
cargo-about generate --locked --fail -c packaging/about.toml \
    -o "$app/Contents/Resources/THIRD-PARTY.txt" packaging/about.hbs
install -m 644 ../LICENSE "$app/Contents/Resources/LICENSE.txt"
sizes=()
for size in 16 32 128 256; do
    convert assets/icon.png -resize ${size}x$size "$work/$size.png"
    sizes+=("$work/$size.png")
done
png2icns "$app/Contents/Resources/icon.icns" "${sizes[@]}"

rcodesign sign "$app"
archive=$target/packages/$name-$version-macos-universal.zip
rm -f "$archive"
(cd "$work" && zip -q -r -X -9 "$archive" "$app_name")
rm -r "$work"
ls -l "$archive"
