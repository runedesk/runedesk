#!/usr/bin/env bash
# Installs the app on an emulator that runs, opens it, and removes it: check.sh <app>
# <version> <where to save a picture of the screen>. Needs `adb`, a JDK, ImageMagick and
# ANDROID_HOME, and an emulator that lets `adb` be root.
set -euo pipefail

app=$1
version=$2
picture=$3
id=app.runedesk.mobile
folder=$(mktemp -d)

# Android takes no app without a signature. Nobody needs this key again.
keytool -genkeypair -keystore "$folder/key" -storepass synthetic -alias test \
    -dname CN=test -keyalg EC -groupname secp256r1 2> /dev/null
"$ANDROID_HOME/build-tools/35.0.1/apksigner" sign --ks "$folder/key" \
    --ks-pass pass:synthetic --out "$folder/app.apk" "$app"

# It can still refuse right after the start.
until adb root; do sleep 1; done
adb wait-for-device
adb logcat -c
adb install "$folder/app.apk"
# Without `-q`, which can end the command before it with an error.
adb shell dumpsys package $id | grep "versionName=$version$" > /dev/null \
    || { echo "It does not say $version"; exit 1; }
adb shell am start -W -n $id/.MainActivity

data=/data/data/$id/files/.local/share/runedesk/native
runs() { adb shell pidof $id > /dev/null; }
# What makes Android start most programs again, which would end every session.
change_everything() {
    local bar=com.android.internal.systemui.navbar
    adb shell cmd uimode night no
    adb shell cmd uimode night yes
    adb shell settings put system font_scale 1.3
    # Before Android 12, this has every program start again, whatever its manifest says.
    if [[ $(adb shell getprop ro.build.version.sdk) -ge 31 ]]; then
        adb shell cmd overlay enable-exclusive --category $bar.threebutton
        adb shell cmd overlay enable-exclusive --category $bar.gestural
    fi
    adb shell settings put system accelerometer_rotation 0
    adb shell settings put system user_rotation 1
    sleep 10
}
look() { adb exec-out screencap -p > "$picture"; }
fail() {
    echo "$1"
    look
    adb logcat -d -s RustStdoutStderr AndroidRuntime libc DEBUG
    exit 1
}
for _ in $(seq 60); do
    runs || fail "RuneDesk ended by itself"
    if adb shell "[ -s $data/runedesk.sqlite3 ]"; then
        sleep 5
        look
        runs || fail "RuneDesk ended after opening"
        ! adb shell "[ -e $data/crashes.txt ]" || fail "RuneDesk had an internal error"
        # An empty window has one color, and the system adds a few.
        [[ $(convert "$picture" -format %k info:) -gt 200 ]] || fail "RuneDesk drew nothing"
        process=$(adb shell pidof $id)
        change_everything
        [[ $(adb shell pidof $id) == "$process" ]] || fail "Android started RuneDesk again"
        adb uninstall $id
        echo "RuneDesk drew its window and opened its library"
        exit 0
    fi
    sleep 1
done
fail "No library after a minute"
