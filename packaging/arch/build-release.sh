#!/usr/bin/env bash
# Build from an immutable Git revision instead of uncommitted local sources.
set -euo pipefail

if (( EUID == 0 )); then
    echo "Run the release builder as a regular Arch Linux user." >&2
    exit 1
fi
root=$(git -C "$(dirname -- "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)
revision=$(git -C "$root" rev-parse --verify "${1:-HEAD}^{commit}")
destination=${2:-"$root/dist/$revision"}
mkdir -p -- "$destination"
destination=$(realpath -- "$destination")
if [[ -n $(find "$destination" -mindepth 1 -maxdepth 1 -print -quit) ]]; then
    echo "Release destination must be empty: $destination" >&2
    exit 1
fi
export TMPDIR=${TMPDIR:-${XDG_CACHE_HOME:-$HOME/.cache}/uwu-build}
mkdir -p -- "$TMPDIR"
df -h -- "$TMPDIR" "$destination"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export SOURCE_DATE_EPOCH=$(git -C "$root" show -s --format=%ct "$revision")
export UWU_BUILD_REVISION="$revision"
git -C "$root" archive --format=tar --prefix=uwu-os/ "$revision" > "$destination/source-$revision.tar"
tar -xf "$destination/source-$revision.tar" -C "$work"
tar -tf "$destination/source-$revision.tar" > "$destination/source-files.txt"
if grep -q '^uwu-os/packaging/arch/src/' "$destination/source-files.txt"; then
    echo "Unexpected generated helpers in source archive" >&2
    exit 1
fi
{
    printf 'commit=%s\nSOURCE_DATE_EPOCH=%s\n' "$revision" "$SOURCE_DATE_EPOCH"
    rustc -Vv
    cargo -V
    pacman -Q
} > "$destination/build-environment.txt"
(
    cd "$work/uwu-os"
    cargo fetch --locked
    export CARGO_NET_OFFLINE=true
    cargo metadata --locked --format-version 1 > "$destination/cargo-metadata.json"
    cargo tree --locked --workspace > "$destination/cargo-tree.txt"
    export CARGO_TARGET_DIR="$work/target"
    export PKGDEST="$destination"
    cargo test --workspace --locked
    cd packaging/arch
    makepkg --cleanbuild --clean --noconfirm --holdver
)
(
    cd "$destination"
    for pkg in *.pkg.tar.zst; do
        bash "$work/uwu-os/packaging/arch/verify-package.sh" "$pkg" "$revision"
        bsdtar -tf "$pkg" > "$pkg.files"
    done
    sha256sum -- source-*.tar source-files.txt build-environment.txt cargo-{metadata.json,tree.txt} *.pkg.tar.* > SHA256SUMS
    if [[ -n ${UWU_SIGNING_KEY:-} ]]; then
        gpg --batch --local-user "$UWU_SIGNING_KEY" --detach-sign SHA256SUMS
        gpg --verify SHA256SUMS.sig SHA256SUMS
    fi
)
echo "Release outputs and checksums: $destination"
