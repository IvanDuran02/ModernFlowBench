#!/usr/bin/env bash
# Opt-in lab probe. Requires a trusted local Docker daemon and an existing
# Alpine image by immutable ID. No repository mounts or provider access.
set -euo pipefail
[[ ${1:-} =~ ^sha256:[a-f0-9]{64}$ ]] || { echo 'Supply the full local Alpine image ID' >&2; exit 2; }
image=$1
cd /
unset DOCKER_CONTEXT
export DOCKER_HOST=unix:///var/run/docker.sock
name=mfb-probe-$(cat /proc/sys/kernel/random/uuid)
state=$(mktemp -d)
cleanup() {
    if [[ -s $state/id ]]; then
        docker rm -f "$(cat "$state/id")" >/dev/null 2>&1 || true
    fi
    rm -f "$state/id"
    rmdir "$state"
}
trap cleanup EXIT
docker run --cidfile "$state/id" --name "$name" --pull never --rm --network none --read-only \
    --user 65534:65534 --cap-drop ALL --security-opt no-new-privileges \
    --memory 64m --memory-swap 64m --pids-limit 16 --cpus 0.5 --log-driver none \
    --tmpfs /scratch:rw,noexec,nosuid,nodev,size=4m,nr_inodes=64,mode=1777 \
    "$image" timeout 10 sh -eu -c '
    test ! -e /var/run/docker.sock
    test ! -e /host
    test ! -e /sys/class/net/eth0
    if touch /tmp/test 2>/dev/null; then exit 1; fi
    cd /scratch
    touch small
    if dd if=/dev/zero of=big bs=1M count=6 2>/dev/null; then exit 1; fi
    test "$(wc -c <big)" -eq 4194304
    rm big
    i=0
    while touch "$i" 2>/dev/null; do
        i=$((i+1))
        test "$i" -lt 80
    done
    test "$i" -gt 0
    echo "4 MiB limit, inode limit ($i extra files), read-only root and isolated network passed"
'
remaining=$(docker ps -aq --filter "name=^/${name}$")
test -z "$remaining"
