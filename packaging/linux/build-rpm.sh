#!/usr/bin/env bash
# Package the verified Linux payload without rebuilding it on a newer libc.
set -euo pipefail

version=${TERMIOR_VERSION:?missing workspace version}
arch=$(uname -m)
case "$arch" in
  x86_64) deb_arch=amd64 ;;
  aarch64) deb_arch=arm64 ;;
  *) echo "Unsupported RPM architecture: $arch" >&2; exit 1 ;;
esac
name="termior-$version-linux-$arch"
deb="dist/$name.deb"
test "$(dpkg-deb -f "$deb" Architecture)" = "$deb_arch"
deb_version=$(dpkg-deb -f "$deb" Version)
test "${deb_version%%-*}" = "$version"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
dpkg-deb -x "$deb" "$work/payload"
rpmbuild -bb --target "$arch" --define "_topdir $work" \
  --define "termior_version $version" --define "payload $work/payload" \
  packaging/linux/termior.spec
rpm_file="$work/RPMS/$arch/termior-$version-1.$arch.rpm"
test "$(rpm -qp --queryformat '%{ARCH}' "$rpm_file")" = "$arch"
rpm -qp --requires "$rpm_file" | grep '^libc\.so\.6'
test "$(stat -c %s "$rpm_file")" -le $((100 * 1024 * 1024))
mkdir "$work/unpacked"
(cd "$work/unpacked" && rpm2cpio "$rpm_file" | cpio -idm --quiet)
test -x "$work/unpacked/usr/bin/termior"
diff -r "$work/payload/usr" "$work/unpacked/usr"
cp "$rpm_file" "dist/$name.rpm"
(cd dist && sha256sum "$name.rpm" > "$name.rpm.sha256")
