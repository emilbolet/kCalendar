#!/bin/sh
# Builds kCalendar's APT repository in OUT from .deb files (release.yml: the last three releases'):
#   packaging/linux/apt/build-repo.sh OUT kcalendar_*.deb
# OUT gets pool/, dists/stable/{Release,InRelease,Release.gpg,main/binary-*/Packages*},
# the keyring and the .sources file. Signed with gpg's default secret key; without one (a local
# try) the Release file stays unsigned and the script says so.
set -eu
out=${1:?usage: $0 OUT DEB...}
shift
here=$(cd "$(dirname "$0")" && pwd)
keyring=${KCALENDAR_APT_KEYRING:-$here/kcalendar-archive-keyring.gpg}  # a test key's, to try it

rm -rf "$out"
mkdir -p "$out/pool/main/k/kcalendar"
cp "$@" "$out/pool/main/k/kcalendar/"
cp "$here/kcalendar.sources" "$here/index.html" "$out/"
cp "$keyring" "$out/kcalendar-archive-keyring.gpg"

cd "$out"
for arch in amd64 arm64; do
    dir=dists/stable/main/binary-$arch
    mkdir -p "$dir"
    apt-ftparchive --arch "$arch" packages pool > "$dir/Packages"
    gzip -9kf "$dir/Packages"
done
apt-ftparchive \
    -o APT::FTPArchive::Release::Origin=kCalendar \
    -o APT::FTPArchive::Release::Label=kCalendar \
    -o APT::FTPArchive::Release::Suite=stable \
    -o APT::FTPArchive::Release::Codename=stable \
    -o "APT::FTPArchive::Release::Architectures=amd64 arm64" \
    -o APT::FTPArchive::Release::Components=main \
    -o "APT::FTPArchive::Release::Description=kCalendar, an unofficial calendar for Infomaniak kSuite" \
    release dists/stable > dists/stable/Release.tmp
mv dists/stable/Release.tmp dists/stable/Release

if gpg --batch --list-secret-keys 2>/dev/null | grep -q sec; then
    gpg --batch --yes --clearsign -o dists/stable/InRelease dists/stable/Release
    gpg --batch --yes --armor --detach-sign -o dists/stable/Release.gpg dists/stable/Release
else
    echo "no gpg secret key: the repository is NOT signed" >&2
fi
find . -type f | sort
