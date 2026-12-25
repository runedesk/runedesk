#!/usr/bin/env bash
# Builds the program and its packages for Debian, Fedora and Arch, and the AppImage.
# Needs cargo-about, nfpm and appimagetool, and the runtime for AppImages in RUNTIME.
# The packages end up in `packages` below Cargo's target folder. They run on systems
# whose C library is at least as new as the one here.
set -euo pipefail
cd "$(dirname "$0")/../.."

name=runedesk-app
metadata=$(cargo metadata --locked --no-deps --format-version 1)
version=$(jq -r '.packages[0].version' <<< "$metadata")
target=$(jq -r '.target_directory' <<< "$metadata")
packages=$target/packages
files=$packages/linux
rm -rf "$packages"
mkdir -p "$files"

cargo build --locked --release
install -m 755 "$target/release/runedesk" "$files/$name"
cargo-about generate --locked --fail -c packaging/about.toml \
    -o "$files/THIRD-PARTY.txt" packaging/about.hbs
install -m 644 ../LICENSE "$files/LICENSE"

export VERSION=$version FILES=$files
# nfpm would put a `~` in some names, which GitHub changes when it publishes them.
package() {
    nfpm package --config packaging/linux/nfpm.yaml --packager "$1" \
        --target "$packages/$name-$version-$2"
}
package deb amd64.deb
package rpm x86_64.rpm
package archlinux x86_64.pkg.tar.zst

app=$packages/AppDir
install -D -m 755 "$files/$name" "$app/usr/bin/$name"
install -D -m 644 -t "$app/usr/share/doc/$name" "$files/THIRD-PARTY.txt" "$files/LICENSE"
install -D -m 644 assets/icon.png "$app/usr/share/icons/hicolor/256x256/apps/$name.png"
install -D -m 644 "packaging/linux/$name.desktop" "$app/usr/share/applications/$name.desktop"
ln -s "usr/share/applications/$name.desktop" "$app/$name.desktop"
ln -s "usr/share/icons/hicolor/256x256/apps/$name.png" "$app/$name.png"
ln -s "$name.png" "$app/.DirIcon"
ln -s "usr/bin/$name" "$app/AppRun"
# Without FUSE, the tool has to unpack itself.
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 appimagetool --no-appstream \
    --runtime-file "$RUNTIME" "$app" "$packages/$name-$version-x86_64.AppImage"

rm -r "$app" "$files"
ls -l "$packages"
