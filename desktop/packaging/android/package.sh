#!/usr/bin/env bash
# Builds the app for Android, on Linux. Needs a JDK, the NDK in ANDROID_NDK_HOME, the rest of
# Android's tools in ANDROID_HOME, cargo-about, zip and jq.
#
# Android installs nothing that is not signed, and takes an update only from whoever signed
# the version before. GitHub does not get that key, so sign.sh signs the app later.
set -euo pipefail
cd "$(dirname "$0")/../.."

platform=$ANDROID_HOME/platforms/android-36/android.jar
tools=$ANDROID_HOME/build-tools/35.0.1
compilers=$(echo "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin)
# The oldest Android on which programs can save files in Downloads without asking.
oldest=30

metadata=$(cargo metadata --locked --no-deps --format-version 1)
version=$(jq -r '.packages[0].version' <<< "$metadata")
target=$(jq -r '.target_directory' <<< "$metadata")
IFS=. read -r major minor patch <<< "${version%%-*}"
work=$target/packages/android
rm -rf "$work"
mkdir -p "$work/res/drawable-nodpi" "$work/classes" "$work/app/assets"

# First, because it takes seconds and Rust takes minutes.
javac --release 17 -Xlint:all,-options -Werror -classpath "$platform" -d "$work/classes" \
    packaging/android/MainActivity.java
# shellcheck disable=SC2046 # These names have no spaces.
"$tools/d8" --release --min-api "$oldest" --lib "$platform" --output "$work/app" \
    $(find "$work/classes" -name '*.class')

cp -r packaging/android/res/. "$work/res/"
cp assets/icon-square.png "$work/res/drawable-nodpi/letter.png"
"$tools/aapt2" compile --dir "$work/res" -o "$work/res.zip"
"$tools/aapt2" link -I "$platform" --manifest packaging/android/AndroidManifest.xml \
    --min-sdk-version "$oldest" --target-sdk-version 35 --version-name "$version" \
    --version-code $((major * 1000000 + minor * 1000 + patch)) \
    -o "$work/app.apk" "$work/res.zip"

# Phones have the first processor, and most Chromebooks and emulators the second.
for system in aarch64-linux-android:arm64-v8a x86_64-linux-android:x86_64; do
    folder=$work/app/lib/${system#*:}
    system=${system%:*}
    names=${system//-/_}
    export "CC_$names=$compilers/$system$oldest-clang" "AR_$names=$compilers/llvm-ar"
    export "CARGO_TARGET_${names^^}_LINKER=$compilers/$system$oldest-clang"
    # Newer devices have pages of 16 KB.
    cargo rustc --locked --release --target "$system" --lib --crate-type cdylib -- \
        -C link-arg=-Wl,-z,max-page-size=16384
    mkdir -p "$folder"
    cp "$target/$system/release/librunedesk.so" "$folder/"
done

cargo-about generate --locked --fail -c packaging/about.toml \
    -o "$work/app/assets/THIRD-PARTY.txt" packaging/about.hbs
install -m 644 ../LICENSE "$work/app/assets/LICENSE.txt"

(cd "$work/app" && zip -q -r -X -9 ../app.apk .)

app=$target/packages/runedesk-app-$version-android.apk
"$tools/zipalign" -f 4 "$work/app.apk" "$app"
rm -r "$work"
ls -l "$app"
