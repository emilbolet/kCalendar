#!/bin/sh
# Builds target/macos/kCalendar-<version>-macos-universal.dmg: a universal (Apple Silicon + Intel)
# kCalendar.app next to a link to /Applications. Run on a Mac from the repository root; needs both
# Rust targets: rustup target add aarch64-apple-darwin x86_64-apple-darwin
#
# Signed ad hoc only (no Developer ID, not notarised): Gatekeeper asks the user to allow it once
# (System Settings > Privacy & Security > Open Anyway).
set -eu

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
out=target/macos
app=$out/dmg/kCalendar.app

for t in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release -p kcalendar --target "$t"
done

rm -rf "$out/dmg"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create -output "$app/Contents/MacOS/kcalendar" \
    target/aarch64-apple-darwin/release/kcalendar target/x86_64-apple-darwin/release/kcalendar
sed "s/@VERSION@/$version/g" packaging/macos/Info.plist > "$app/Contents/Info.plist"
cp packaging/macos/kcalendar.icns "$app/Contents/Resources/"
codesign --force --deep --sign - "$app"
ln -s /Applications "$out/dmg/Applications"

dmg=$out/kCalendar-$version-macos-universal.dmg
rm -f "$dmg"
hdiutil create -volname kCalendar -srcfolder "$out/dmg" -fs HFS+ -format UDZO "$dmg"
echo "$dmg"
