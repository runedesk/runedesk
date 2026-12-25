#!/usr/bin/env bash
# Makes what the build needs to know about a Mac, in a new folder. It takes the place of
# Apple's SDK, which may only be used on a Mac: Zig brings the headers and the list of
# functions of the C library, and a linker only has to know where a Mac keeps the rest.
set -euo pipefail
zig=$(cd "$1/lib/libc" && pwd)
sdk=$2
mkdir -p "$sdk/usr/lib"
cp -r "$zig/include/any-darwin-any" "$sdk/usr/include"
# All of these are the same library on a Mac.
for name in System c m; do
    cp "$zig/darwin/libSystem.tbd" "$sdk/usr/lib/lib$name.tbd"
done
echo '{"Version": "11.0", "MinimalDisplayName": "11.0"}' > "$sdk/SDKSettings.json"

# Says where a library is, and nothing about what is in it. What none of them has only
# shows on a Mac. A function that may be missing there needs its name here.
library() {
    local file=$sdk/$1 place=$2
    local targets='[ x86_64-macos, arm64-macos ]'
    {
        printf '%s\n' '--- !tapi-tbd' 'tbd-version: 4' "targets: $targets" "install-name: '$place'"
        if (($# > 2)); then
            printf '%s\n' 'exports:' "  - targets: $targets" "    symbols: [ $3 ]"
        fi
        echo '...'
    } > "$file"
}
library usr/lib/libobjc.tbd /usr/lib/libobjc.A.dylib
library usr/lib/libiconv.tbd /usr/lib/libiconv.2.dylib

framework() {
    local folder=System/Library/Frameworks/$1.framework
    mkdir -p "$sdk/$folder"
    library "$folder/$1.tbd" "/$folder/Versions/$2/$1" "${@:3}"
}
for name in AppKit Foundation; do
    framework $name C
done
for name in ApplicationServices AudioToolbox AudioUnit Carbon Cocoa ColorSync \
    CoreFoundation CoreGraphics CoreServices CoreText CoreVideo IOKit LocalAuthentication \
    Metal OpenGL QuartzCore Security SystemConfiguration UniformTypeIdentifiers; do
    framework $name A
done
# See build.rs.
framework CoreAudio A _AudioHardwareDestroyProcessTap
