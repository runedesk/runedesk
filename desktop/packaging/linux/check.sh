#!/usr/bin/env bash
# Installs a package on a new system, opens the window and removes the package again. Only
# for disposable machines and containers. An AppImage has nothing to install.
set -euo pipefail

package=$1
version=$2
name=runedesk-app

says_its_version() {
    [[ $("$1" --version) == "$2 $version" ]] || { echo "$1 does not say $2 $version"; exit 1; }
}

opens_its_window() {
    export XDG_DATA_HOME=/tmp/runedesk-data LIBGL_ALWAYS_SOFTWARE=1
    xvfb-run -a -s '-screen 0 1440x900x24' bash "$(dirname "$0")/../../tests/smoke.sh" "$1"
}

case $package in
    *.AppImage)
        chmod +x "$package"
        says_its_version "$package" "$(basename "$package" "-$version-x86_64.AppImage")"
        opens_its_window "$package"
        exit
        ;;
    *.deb)
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -q
        install=(apt-get install -qy "$package")
        tools=(apt-get install -qy xvfb xauth x11-utils desktop-file-utils libgl1-mesa-dri)
        remove=(apt-get purge -qy "$name")
        ;;
    *.rpm)
        install=(dnf install -qy "$package")
        tools=(dnf install -qy xorg-x11-server-Xvfb xauth xwininfo desktop-file-utils
            mesa-dri-drivers findutils)
        remove=(dnf remove -qy "$name")
        ;;
    *.pkg.tar.zst)
        pacman -Syu --noconfirm --quiet
        install=(pacman -U --noconfirm "$package")
        tools=(pacman -S --noconfirm --needed xorg-server-xvfb xorg-xauth xorg-xwininfo
            desktop-file-utils mesa)
        remove=(pacman -Rs --noconfirm "$name")
        ;;
    *)
        echo "Nobody knows how to install $package"
        exit 1
        ;;
esac

"${install[@]}"
says_its_version "$name" "$name"
# The program only looks for these when it opens its window. The tools below bring some of
# them along, so this comes first.
known=$(ldconfig -p)
for library in libEGL.so.1 libGL.so.1 libX11-xcb.so.1 libXcursor.so.1 libXi.so.6 \
    libwayland-client.so.0 libwayland-egl.so.1 libxkbcommon.so.0 libxkbcommon-x11.so.0; do
    [[ $known == *"$library"* ]] || { echo "The package has to ask for $library"; exit 1; }
done

"${tools[@]}"
desktop-file-validate "/usr/share/applications/$name.desktop"
opens_its_window "$name"

"${remove[@]}"
left=$(find /usr /etc /opt -iname '*runedesk*' 2> /dev/null || true)
[[ -z $left ]] || { echo "Still there: $left"; exit 1; }
[[ -s $XDG_DATA_HOME/runedesk/native/runedesk.sqlite3 ]] || { echo "The library is gone"; exit 1; }
echo "$package installs, opens its window and can be removed"
