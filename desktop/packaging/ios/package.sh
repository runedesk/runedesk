#!/usr/bin/env bash
# Builds the app for the iPhone and the iPad, and one for the simulator to try it in. Needs a
# Mac with Xcode, cargo-about and jq.
#
# iOS only opens what somebody with an account at Apple has signed. The app has no signature,
# so whoever installs it signs it for their own device.
set -euo pipefail
cd "$(dirname "$0")/../.."

export IPHONEOS_DEPLOYMENT_TARGET=15.0
metadata=$(cargo metadata --locked --no-deps --format-version 1)
version=$(jq -r '.packages[0].version' <<< "$metadata")
target=$(jq -r '.target_directory' <<< "$metadata")
work=$target/packages/ios
rm -rf "$work"
mkdir -p "$work"
cargo-about generate --locked --fail -c packaging/about.toml \
    -o "$work/THIRD-PARTY.txt" packaging/about.hbs

# bundle <target of Rust> <platform> <name of the SDK> <where to put the app> [options for Rust]
bundle() {
    local system=$1 platform=$2 sdk=$3 app=$4 icon
    shift 4
    cargo rustc --locked --release --target "$system" --bin runedesk -- "$@"
    mkdir -p "$app"
    install -m 755 "$target/$system/release/runedesk" "$app/runedesk"
    sed -e "s/@NUMBERS@/${version%%-*}/" -e "s/@PLATFORM@/$platform/" -e "s/@SDK@/$sdk/" \
        -e "s/@OLDEST@/$IPHONEOS_DEPLOYMENT_TARGET/" packaging/ios/Info.plist > "$app/Info.plist"
    plutil -convert binary1 "$app/Info.plist"
    printf 'APPL????' > "$app/PkgInfo"
    install -m 644 ../LICENSE "$app/LICENSE.txt"
    install -m 644 "$work/THIRD-PARTY.txt" "$app/THIRD-PARTY.txt"
    for icon in 60x60@2x:120 60x60@3x:180 76x76@2x~ipad:152 83.5x83.5@2x~ipad:167; do
        sips -z "${icon#*:}" "${icon#*:}" assets/icon-square.png \
            --out "$app/Icon${icon%:*}.png" > /dev/null
    done
}

bundle aarch64-apple-ios iPhoneOS iphoneos "$work/Payload/RuneDesk.app"
app=$target/packages/runedesk-app-$version-ios.ipa
rm -f "$app"
(cd "$work" && zip -q -r -X -9 "$app" Payload)

# The simulator has a keychain, but only for programs that say who they are. A real one says
# so in its signature. Without a certificate it has to be inside of the program, where Xcode
# puts it too.
derq query -f xml -i packaging/ios/simulator.plist -o "$work/simulator.der" --raw
bundle aarch64-apple-ios-sim iPhoneSimulator iphonesimulator "$work/simulator/RuneDesk.app" \
    -C "link-arg=-Wl,-sectcreate,__TEXT,__entitlements,$PWD/packaging/ios/simulator.plist" \
    -C "link-arg=-Wl,-sectcreate,__TEXT,__ents_der,$work/simulator.der"
simulator=$target/packages/runedesk-app-$version-ios-simulator.zip
rm -f "$simulator"
codesign --sign - "$work/simulator/RuneDesk.app"
(cd "$work/simulator" && zip -q -r -X -9 "$simulator" RuneDesk.app)

rm -r "$work"
ls -l "$app" "$simulator"
