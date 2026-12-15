#!/usr/bin/env bash
# Assemble the published AppImage from the glibc 2.31 release binary.
#
# usage: packaging/linux/build-appimage.sh <binary> <arch>
#
# TERMIOR_VERSION is required (workspace version, without the v prefix); the
# output is dist/termior-<version>-linux-<arch>.AppImage plus its .sha256.
#
# Runs inside packaging/linux/Dockerfile (Ubuntu 20.04, glibc 2.31) so the
# bundled shared libraries keep the same glibc floor as the .deb and the
# tarball. The binary's ldd closure is copied into usr/lib except glibc itself
# and the graphics driver stack (libGL/libEGL/Vulkan and friends), which must
# always come from the host. Libraries the binary dlopens at runtime (Wayland,
# EGL) are not bundled: any desktop that can use them already ships them.
#
# appimagetool is a pinned, checksum-verified build tool. The runtime comes
# from the Alpine source build so its exact corresponding sources can ship.
set -euo pipefail

# Same ceiling as the other release archives (scripts/package-release.ps1).
max_appimage_mib=100

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <binary> <arch>" >&2
  exit 2
fi
binary=$1
arch=$2
case "$arch" in
  x86_64) appimagetool_sha256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 ;;
  aarch64) appimagetool_sha256=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158 ;;
  *) echo "Unsupported AppImage architecture: $arch" >&2; exit 1 ;;
esac
appimagetool_url="https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$arch.AppImage"
runtime="$PWD/target/appimage-runtime/runtime-$arch"

if [ -z "${TERMIOR_VERSION:-}" ]; then
  echo "TERMIOR_VERSION is required (workspace version, without the v prefix)" >&2
  exit 1
fi
if [ ! -f "$binary" ]; then
  echo "error: binary not found: $binary" >&2
  exit 1
fi

root=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
for tool in curl ldd sha256sum mksquashfs desktop-file-validate; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "error: $tool is required to build the AppImage (see packaging/linux/Dockerfile)" >&2
    exit 1
  fi
done

mkdir -p dist
output="dist/termior-${TERMIOR_VERSION}-linux-${arch}.AppImage"
rm -f "$output" "$output.sha256"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
appdir="$work/AppDir"
notice_dir="$appdir/usr/share/doc/termior"
native_notices="$notice_dir/appimage-licenses"
native_sources="$PWD/target/third-party-sources/ubuntu"
mkdir -p "$native_notices" "$native_sources"
cp -R target/appimage-runtime/notices "$native_notices/runtime"
cp -RL /usr/share/common-licenses "$native_notices/ubuntu-common-licenses"

install -D -m 0755 "$binary" "$appdir/usr/bin/termior"
for license_file in LICENSE LICENSE-APACHE NOTICE; do
  install -m 0644 "$root/$license_file" "$notice_dir/$license_file"
done
for license_file in THIRD-PARTY-NOTICES.txt RUST-STDLIB-COPYRIGHT.html; do
  install -m 0644 "target/release/$license_file" "$notice_dir/$license_file"
done
install -D -m 0644 "$root/packaging/linux/app.termior.Termior.desktop" \
  "$appdir/app.termior.Termior.desktop"
install -D -m 0644 "$root/packaging/linux/app.termior.Termior.desktop" \
  "$appdir/usr/share/applications/app.termior.Termior.desktop"
install -d "$appdir/usr/share/icons"
cp -r "$root/assets/icons/hicolor" "$appdir/usr/share/icons/"
# appimagetool resolves Icon= only against the AppDir root, so the 256x256 PNG
# must live there; the full hicolor tree above serves desktop integration.
install -D -m 0644 "$root/assets/icons/hicolor/256x256/apps/app.termior.Termior.png" \
  "$appdir/app.termior.Termior.png"

cat >"$appdir/AppRun" <<'EOF'
#!/bin/sh
# Keep the bundled shared libraries ahead of whatever the host provides.
HERE=$(dirname "$(readlink -f "$0")")
export LD_LIBRARY_PATH="${HERE}/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "${HERE}/usr/bin/termior" "$@"
EOF
chmod 0755 "$appdir/AppRun"

# Copy the binary's shared-library closure into usr/lib. glibc and the graphics
# driver stack are deliberately excluded: glibc must come from the host, and
# driver libraries only work against the host's GL/Vulkan stack.
deps=$(ldd "$binary")
case "$deps" in
  *"not found"*)
    echo "error: unresolved shared libraries:" >&2
    printf '%s\n' "$deps" | grep 'not found' >&2
    exit 1
    ;;
esac
bundled=0
printf 'file\tbinary package\tbinary version\tsource package\tsource version\tSHA-256\n' \
  > "$native_notices/ubuntu-libraries.tsv"
while IFS=$'\t' read -r name path; do
  [ -n "$name" ] || continue
  case "$name" in
    ld-linux* | libc.so* | libm.so* | libpthread.so* | libdl.so* | librt.so* | \
      libresolv.so* | libutil.so* | libnsl.so* | libnss_*)
      continue
      ;;
    libGL* | libEGL* | libOpenGL* | libGLX* | libGLdispatch* | libglapi* | \
      libGLES* | libvulkan* | libcuda*)
      continue
      ;;
  esac
  install -D -m 0644 "$path" "$appdir/usr/lib/$name"
  package=$(dpkg-query -S "$path" 2>/dev/null ||
    dpkg-query -S "$(realpath "$path")" 2>/dev/null ||
    dpkg-query -S "/usr$path")
  package=${package%%: *}
  dpkg-query -W -f='${binary:Package}\t${Version}\t${source:Package}\t${source:Version}\n' "$package" |
    while IFS=$'\t' read -r binary_package binary_version source_package source_version; do
      copyright="/usr/share/doc/${binary_package%%:*}/copyright"
      install -m 0644 "$copyright" "$native_notices/${binary_package%%:*}.copyright"
      digest=$(sha256sum "$path" | cut -d ' ' -f 1)
      printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$name" "$binary_package" "$binary_version" \
        "$source_package" "$source_version" "$digest" >> "$native_notices/ubuntu-libraries.tsv"
    done
  bundled=$((bundled + 1))
  echo "bundled $name"
done <<EOF
$(printf '%s\n' "$deps" | awk '
  /=>/ { print $1 "\t" $3; next }
  /^[[:space:]]*\// { name = $1; sub(/.*\//, "", name); print name "\t" $1 }
')
EOF
echo "bundled $bundled shared libraries"

# Ship the same versions of the Debian source packages that produced the
# copied .so files. The release publishes this source archive alongside AppImage.
apt-get update -qq
tail -n +2 "$native_notices/ubuntu-libraries.tsv" | cut -f 4,5 | sort -u |
  while IFS=$'\t' read -r source_package source_version; do
    source_dir="$native_sources/$source_package"
    mkdir -p "$source_dir"
    (cd "$source_dir" && apt-get source --download-only "$source_package=$source_version")
    find "$source_dir" -maxdepth 1 -name '*.dsc' -print | grep -q .
  done
cp "$native_notices/ubuntu-libraries.tsv" "$native_sources/"

fetch() {
  # url sha256 dest — GitHub downloads flake occasionally; retry before failing.
  local attempt
  for attempt in 1 2 3 4 5; do
    if curl -fsSL --retry 3 --retry-delay 2 --retry-connrefused --connect-timeout 30 \
      -o "$3" "$1"; then
      break
    fi
    if [ "$attempt" -eq 5 ]; then
      echo "error: failed to download $1" >&2
      exit 1
    fi
    sleep 2
  done
  if ! printf '%s  %s\n' "$2" "$3" | sha256sum -c - >/dev/null; then
    echo "error: SHA-256 mismatch for $1" >&2
    exit 1
  fi
}

fetch "$appimagetool_url" "$appimagetool_sha256" "$work/appimagetool.AppImage"
# Extract instead of running the tool's own AppImage: the builder container has
# no FUSE, and extraction works with every type-2 runtime.
chmod +x "$work/appimagetool.AppImage"
( cd "$work" && ./appimagetool.AppImage --appimage-extract >/dev/null )

ARCH="$arch" VERSION="$TERMIOR_VERSION" "$work/squashfs-root/AppRun" \
  --no-appstream --runtime-file "$runtime" \
  "$appdir" "$output"

size_mib=$(( $(stat -c %s "$output") / 1048576 ))
if [ "$size_mib" -gt "$max_appimage_mib" ]; then
  echo "error: $output is ${size_mib} MiB, above the ${max_appimage_mib} MiB release limit" >&2
  exit 1
fi
hash=$(sha256sum "$output" | awk '{ print $1 }')
printf '%s  %s\n' "$hash" "$(basename "$output")" >"$output.sha256"
echo "AppImage: $output (${size_mib} MiB)"
echo "$hash"
