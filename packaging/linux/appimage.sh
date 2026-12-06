#!/bin/sh
# Builds target/appimage/kCalendar-<version>-<arch>.AppImage from target/release/kcalendar
# (`make appimage`, or the release workflow). Run from the repository root after `make release`.
#
# No libraries are bundled: the binary links only libfontconfig (on every desktop) and loads X11,
# Wayland, xkbcommon and GL from the system at runtime, like the .deb. Build on the oldest glibc
# you want to support (the release workflow uses Ubuntu 22.04).
set -eu

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
arch=$(uname -m)
out=target/appimage
appdir=$out/kCalendar.AppDir
tool=${APPIMAGETOOL:-target/appimagetool-$arch.AppImage}  # not in $out: that holds only the product

test -x target/release/kcalendar || { echo "target/release/kcalendar missing: make release" >&2; exit 1; }

rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" "$appdir/usr/share/icons/hicolor/scalable/apps"
cp target/release/kcalendar "$appdir/usr/bin/"
cp packaging/linux/kcalendar.desktop "$appdir/usr/share/applications/"
cp app/ui/kcalendar.svg "$appdir/usr/share/icons/hicolor/scalable/apps/"
cp packaging/linux/kcalendar.desktop app/ui/kcalendar.svg "$appdir/"
cp packaging/linux/kcalendar.png "$appdir/.DirIcon"
cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
exec "$here/usr/bin/kcalendar" "$@"
EOF
chmod 755 "$appdir/AppRun"

if [ ! -x "$tool" ]; then
    curl -fsSL -o "$tool" \
        "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-$arch.AppImage"
    chmod 755 "$tool"
fi

# Extract-and-run: CI runners have no FUSE.
APPIMAGE_EXTRACT_AND_RUN=1 ARCH=$arch "$tool" --no-appstream "$appdir" "$out/kCalendar-$version-$arch.AppImage"
echo "$out/kCalendar-$version-$arch.AppImage"
