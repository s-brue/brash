#!/bin/sh
# Makes the Linux packages of a release from an already built static binary: a .deb and a
# pacman package, each with its .sha256. Needs ar, tar, bsdtar and zstd.
#
#   sh scripts/package.sh BINARY VERSION TARGET OUTDIR
#   sh scripts/package.sh target/release/brash 0.1.10 x86_64-unknown-linux-musl dist-pkg
set -eu

[ $# -eq 4 ] || { echo "usage: $0 BINARY VERSION TARGET OUTDIR" >&2; exit 2; }
binary="$1" version="$2" target="$3"
mkdir -p "$4"
out="$(cd "$4" && pwd)"
root="$(cd "$(dirname "$0")/.." && pwd)"

case "$target" in
    x86_64-*linux*)  deb_arch=amd64 pac_arch=x86_64 ;;
    aarch64-*linux*) deb_arch=arm64 pac_arch=aarch64 ;;
    *) echo "$0: no Linux packages for $target" >&2; exit 1 ;;
esac

url=https://github.com/qtx-es/brash
desc="A shell wrapper with an inline command bar, themes and configurable prompts"
maintainer="s-brue <s-brue@users.noreply.github.com>"

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT INT TERM
umask 022

# the files, the same in both but for where the licenses go
files() { # files DIR
    install -Dm755 "$binary" "$1/usr/bin/brash"
    install -Dm644 "$root/brash.conf" "$1/usr/share/doc/brash/brash.conf"
    # the notices of the crates (made by the release workflow; not there when building by hand)
    if [ -f "$root/THIRD_PARTY_LICENSES" ]; then
        install -Dm644 "$root/THIRD_PARTY_LICENSES" "$1/usr/share/doc/brash/THIRD_PARTY_LICENSES"
    fi
}
size() { du -sk "$1/usr" | cut -f1; }

# .deb: an ar archive of the version, the control files and the files
files "$T/deb"
# (Debian keeps the license of a package in one file: both texts, after a line that says it is either of them)
mkdir -p "$T/deb/usr/share/doc/brash"
{
    echo "brash is licensed under either of the two licenses below, at your option."
    echo "Copyright (c) 2026 qtx"
    echo
    echo "=== MIT (SPDX: MIT) ==="
    echo
    cat "$root/LICENSE-MIT"
    echo
    echo "=== Apache License 2.0 (SPDX: Apache-2.0) ==="
    echo
    cat "$root/LICENSE-APACHE"
} > "$T/deb/usr/share/doc/brash/copyright"
chmod 644 "$T/deb/usr/share/doc/brash/copyright"
mkdir "$T/control"
cat > "$T/control/control" <<END
Package: brash
Version: $version
Architecture: $deb_arch
Maintainer: $maintainer
Installed-Size: $(size "$T/deb")
Section: shells
Priority: optional
Homepage: $url
Description: $desc
END
echo 2.0 > "$T/debian-binary"
tar --owner=0 --group=0 --numeric-owner -C "$T/control" -czf "$T/control.tar.gz" ./control
tar --owner=0 --group=0 --numeric-owner -C "$T/deb" -czf "$T/data.tar.gz" ./usr
deb="brash_${version}_${deb_arch}.deb"
rm -f "$out/$deb"
(cd "$T" && ar rc "$out/$deb" debian-binary control.tar.gz data.tar.gz)

# pacman: a zstd tar of .PKGINFO, .MTREE and the files
files "$T/pac"
install -Dm644 "$root/LICENSE-MIT" "$T/pac/usr/share/licenses/brash/LICENSE-MIT"
install -Dm644 "$root/LICENSE-APACHE" "$T/pac/usr/share/licenses/brash/LICENSE-APACHE"
cat > "$T/pac/.PKGINFO" <<END
pkgname = brash
pkgbase = brash
pkgver = $version-1
pkgdesc = $desc
url = $url
builddate = $(date +%s)
packager = $maintainer
size = $(($(size "$T/pac") * 1024))
arch = $pac_arch
license = MIT
license = Apache-2.0
END
pac="brash-$version-1-$pac_arch.pkg.tar.zst"
(
    cd "$T/pac"
    bsdtar --uid 0 --gid 0 --format=mtree --options='!all,use-set,type,uid,gid,mode,time,size,sha256' \
        -cf - .PKGINFO usr | gzip -n > .MTREE
    bsdtar --uid 0 --gid 0 -cf - .PKGINFO .MTREE usr | zstd -q -19 -f -o "$out/$pac"
)

cd "$out"
for f in "$deb" "$pac"; do
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$f"; else shasum -a 256 "$f"; fi > "$f.sha256"
    echo "wrote $out/$f"
done
