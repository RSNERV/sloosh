#!/usr/bin/env bash
# Builds the Linux desktop packages: .deb, .rpm, and a portable .tar.gz.
#
# <binary-directory> holds Sloosh, sloosh-approval, slooshd, and sloosh, built
# on the oldest supported baseline, Ubuntu 24.04.

set -euo pipefail

usage() {
  echo "usage: $0 <version> <binary-directory> <output-directory>" >&2
  exit 2
}

[[ $# -eq 3 ]] || usage

version="$1"
binary_dir="$2"
output_dir="$3"
binaries=(Sloosh sloosh-approval slooshd sloosh)

[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]] || {
  echo "invalid version: $version" >&2
  exit 2
}
[[ "$(uname -s)" == "Linux" ]] || {
  echo "Linux packaging requires Linux" >&2
  exit 2
}
for command in gzip nfpm readelf strip tar; do
  command -v "$command" >/dev/null || {
    echo "required command not found: $command" >&2
    exit 2
  }
done
for name in "${binaries[@]}"; do
  [[ -f "$binary_dir/$name" && -x "$binary_dir/$name" ]] || {
    echo "binary is missing or not executable: $binary_dir/$name" >&2
    exit 2
  }
done

architecture="$(uname -m)"
case "$architecture" in
  x86_64) nfpm_arch=amd64 ;;
  aarch64) nfpm_arch=arm64 ;;
  *)
    echo "unsupported architecture: $architecture" >&2
    exit 2
    ;;
esac

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
mkdir -p "$output_dir"
output_dir="$(cd -- "$output_dir" && pwd -P)"
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git -C "$repo_root" show -s --format=%ct HEAD)}"
export SOURCE_DATE_EPOCH

for name in sloosh slooshd; do
  reported="$("$binary_dir/$name" --version)"
  [[ "$reported" == "$name $version" ]] || {
    echo "expected $name $version, got: $reported" >&2
    exit 1
  }
done

# nfpm.yaml depends only on glibc 2.39 and GTK 4.14. Reject a binary that needs a
# newer glibc or a library that those two do not bring along.
provided='^(ld-linux-(x86-64|aarch64)|lib(c|m|gcc_s|gtk-4|glib-2\.0|gobject-2\.0|gio-2\.0|cairo|cairo-gobject|gdk_pixbuf-2\.0|pango-1\.0|pangocairo-1\.0|pangoft2-1\.0|harfbuzz|fontconfig|graphene-1\.0))\.so'
for name in "${binaries[@]}"; do
  glibc="$(
    readelf --version-info --wide "$binary_dir/$name" |
      grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -Vu | tail -n 1
  )"
  [[ "$(printf '%s\n' "$glibc" 2.39 | sort -V | tail -n 1)" == "2.39" ]] || {
    echo "$name needs glibc $glibc; build it on Ubuntu 24.04" >&2
    exit 1
  }
  extra="$(
    readelf --dynamic --wide "$binary_dir/$name" |
      sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | grep -Ev "$provided" || true
  )"
  [[ -z "$extra" ]] || {
    echo "$name links libraries that no package dependency provides:" >&2
    echo "$extra" >&2
    exit 1
  }
done

tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT
umask 022

stage="$tmp_dir/stage"
mkdir -p "$stage/bin"
for name in "${binaries[@]}"; do
  install -m 0755 "$binary_dir/$name" "$stage/bin/$name"
  # The build ID also covers what strip removes, so it differs between builds
  # whose shipped code is identical.
  strip --remove-section=.note.gnu.build-id "$stage/bin/$name"
done
install -m 0644 "$repo_root"/packaging/linux/* \
  "$repo_root/LICENSE-APACHE" "$repo_root/LICENSE-MIT" "$stage/"
{
  echo "Sloosh is licensed under either of the MIT License or the Apache"
  echo "License 2.0, at your option. The Apache License 2.0 is in"
  echo "/usr/share/common-licenses/Apache-2.0. The MIT License:"
  echo
  cat "$repo_root/LICENSE-MIT"
} >"$stage/copyright"
find "$stage" -exec touch --no-dereference --date="@$SOURCE_DATE_EPOCH" {} +

package="Sloosh-$version-linux-$architecture"
for format in deb rpm; do
  (
    cd "$stage"
    SLOOSH_VERSION="$version" SLOOSH_ARCH="$nfpm_arch" nfpm package \
      --config nfpm.yaml --packager "$format" \
      --target "$output_dir/$package.$format"
  )
done

portable="$tmp_dir/portable/$package"
mkdir -p "$portable"
install -m 0755 "$stage"/bin/* "$portable/"
install -m 0644 "$stage/LICENSE-APACHE" "$stage/LICENSE-MIT" "$portable/"
tar --sort=name --owner=0 --group=0 --numeric-owner \
  --mtime="@$SOURCE_DATE_EPOCH" -C "$tmp_dir/portable" -cf - "$package" |
  gzip -n >"$output_dir/$package.tar.gz"

printf '%s\n' "$output_dir/$package".{deb,rpm,tar.gz}
