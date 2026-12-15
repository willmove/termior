#!/usr/bin/env bash
# Build the release runtime on Alpine and retain its exact sources for relinking.
set -euo pipefail

arch=$(apk --print-arch)
revision=dd6cebedcbddde9c82f89b011e8e1d40b6e43868
output="$PWD/target/appimage-runtime"
sources="$PWD/target/third-party-sources/appimage-runtime"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
rm -rf "$output" "$sources"
mkdir -p "$output/notices" "$sources"

fetch() {
  curl -fLsS --retry 3 "$1" -o "$2"
  printf '%s  %s\n' "$3" "$2" | sha256sum -c -
}

fetch "https://codeload.github.com/AppImage/type2-runtime/tar.gz/$revision" \
  "$sources/type2-runtime.tar.gz" f5fec23be76e50e2445ed2d018bac49b367490fc483c62c4637e99ec705d27ba
fetch https://github.com/libfuse/libfuse/releases/download/fuse-3.15.0/fuse-3.15.0.tar.xz \
  "$sources/fuse-3.15.0.tar.xz" 70589cfd5e1cff7ccd6ac91c86c01be340b227285c5e200baa284e401eea2ca0
fetch https://github.com/vasi/squashfuse/archive/0.5.2.tar.gz \
  "$sources/squashfuse-0.5.2.tar.gz" db0238c5981dabbd80ee09ae15387f390091668ca060a7bc38047912491443d3
tar -xf "$sources/type2-runtime.tar.gz" -C "$work" --strip-components=1
cp "$work/LICENSE" "$output/notices/type2-runtime.LICENSE"
printf '%s\n' "$revision" > "$work/src/runtime/version"
(
  cd "$work"
  bash scripts/common/install-dependencies.sh
  bash scripts/build-runtime.sh
)
install -m 0755 "$work/out/runtime-$arch" "$output/runtime-$arch"

# The installed APK database records the exact Alpine aports commits. Copy the
# matching recipes and patches, and fetch and verify all their declared inputs.
ports="$work/aports"
git init -q "$ports"
git -C "$ports" remote add origin https://github.com/alpinelinux/aports.git
git -C "$ports" config remote.origin.promisor true
git -C "$ports" config remote.origin.partialclonefilter blob:none
printf 'apk\tversion\tsource package\taports commit\n' > "$output/notices/alpine-runtime.tsv"
for apk in musl-dev zlib-static zstd-static mimalloc2-dev gcc; do
  IFS=$'\t' read -r version origin commit < <(
    awk -v name="$apk" 'BEGIN { RS=""; FS="\n" }
      $0 ~ "(^|\n)P:" name "(\n|$)" {
        for (i = 1; i <= NF; i++) {
          if ($i ~ /^V:/) version=substr($i,3)
          if ($i ~ /^o:/) origin=substr($i,3)
          if ($i ~ /^c:/) commit=substr($i,3)
        }
        if (version && origin && commit) printf "%s\t%s\t%s\n", version, origin, commit
      }' /lib/apk/db/installed
  )
  git -C "$ports" fetch -q --depth=1 --filter=blob:none origin "$commit"
  recipe=$(git -C "$ports" ls-tree -d --name-only "$commit" "main/$origin" "community/$origin")
  test -n "$recipe"
  destination="$sources/alpine/$origin"
  mkdir -p "$destination"
  git -C "$ports" archive "$commit" "$recipe" |
    tar -xf - --strip-components=2 -C "$destination"
  (
    cd "$destination"
    CARCH=$arch
    CTARGET_ARCH=$CARCH
    CBUILD=$arch-alpine-linux-musl
    CHOST=$CBUILD
    CTARGET=$CHOST
    BOOTSTRAP=
    srcdir="$destination"
    # APKBUILD treats unused build feature variables as unset.
    set +u
    # shellcheck disable=SC1091
    source ./APKBUILD
    set -u
    for item in $source; do
      case "$item" in
        *::http*) name=${item%%::*}; url=${item#*::} ;;
        http*) name=${item##*/}; url=$item ;;
        *)
          # Local patches are already authenticated by the APK's aports Git
          # revision; compare the archived bytes with the exact Git blob.
          git -C "$ports" show "$commit:$recipe/$item" | cmp - "$item"
          continue
          ;;
      esac
      curl -fLsS --retry 3 "$url" -o "$name"
      checksum=$(awk -v file="$name" '$2 == file { print $1 }' <<< "$sha512sums")
      printf '%s  %s\n' "$checksum" "$name" | sha512sum -c -
    done
  )
  printf '%s\t%s\t%s\t%s\n' "$apk" "$version" "$origin" "$commit" \
    >> "$output/notices/alpine-runtime.tsv"
done

# Collect the upstream texts from the actual source inputs. Source archives and
# patch recipes accompany AppImage in the release's third-party source bundle.
while IFS= read -r archive; do
  component=$(basename "$archive")
  entries=$(tar -tf "$archive")
  while IFS= read -r entry; do
    tar -xOf "$archive" "$entry" > "$output/notices/$component.${entry##*/}"
  done < <(printf '%s\n' "$entries" |
    grep -Ei '^[^/]+/(COPYING[0-9]*([.-][A-Za-z0-9]+)?|COPYRIGHT|LICENSE([.-][A-Za-z0-9]+)?|LGPL2\.txt)$' || true)
done < <(find "$sources" -type f \( -name '*.tar.gz' -o -name '*.tar.xz' -o -name '*.tar.bz2' \))
cp "$output/notices/alpine-runtime.tsv" "$sources/"
cp "$0" "$sources/rebuild-runtime.sh"
