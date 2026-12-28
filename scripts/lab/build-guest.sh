#!/usr/bin/env bash
# Arch x86-64 lab only. Use an existing trusted Alpine export, never a project image.
set -euo pipefail
umask 077
[[ $# = 3 && $1 = /* && $2 = /* && $3 = /* && ! -e $3 ]] || {
    echo "Supply absolute paths to the Alpine export, buildx and a new output archive." >&2
    exit 2
}
init=$(realpath "$(dirname "$0")/storage-init")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cd "$work"
mkdir -p bin etc dev sys proc root tmp run job usr/lib/docker/cli-plugins
cp "$1" fixture.tar
tar -xf fixture.tar bin/busybox lib/ld-musl-x86_64.so.1
for exe in /usr/bin/{dockerd,docker,containerd,containerd-shim-runc-v2,runc} "$2"; do
    if [[ $exe = "$2" ]]; then cp "$exe" usr/lib/docker/cli-plugins/docker-buildx
    else cp "$exe" bin/
    fi
    while read -r lib; do cp -L --parents "$lib" .; done < <(ldd "$exe" | grep -oE '/[^ ]+')
done
for mod in xfs overlay; do zstdcat "$(modinfo -n "$mod")" > "$mod.ko"; done
install -m 755 "$init" init
set -C
find . -print0 | cpio --null -o -H newc --quiet > "$3"
