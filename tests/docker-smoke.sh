#!/usr/bin/env bash
# End-to-end check with a real Docker engine: builds the images, starts a
# session through a pseudo-terminal and probes the isolation from inside.
# Usage: tests/docker-smoke.sh path/to/cage
set -euo pipefail

cage="$(realpath "$1")"
here="$(cd "$(dirname "$0")/smoke" && pwd)"
work="$(mktemp -d "$HOME/cage-smoke.XXXXXX")"
export CAGE_HOME="$work/cage"
mkdir -p "$CAGE_HOME/config/profiles" "$work/rw" "$work/ro"
echo "from the host" > "$work/ro/file.txt"
cp "$here/probe.sh" "$work/ro/probe.sh"

python3 "$here/socks5.py" "$work/socks.port" "$work/socks.log" &
socks=$!
cleanup() {
    kill "$socks" 2>/dev/null || true
    docker compose -p cage-smoke down --volumes --timeout 1 >/dev/null 2>&1 || true
}
trap cleanup EXIT
for _ in $(seq 50); do [ -s "$work/socks.port" ] && break; sleep 0.1; done

printf 'socks5://smoke:hunter2-proxy-password@127.0.0.1:%s#local\n' "$(cat "$work/socks.port")" > "$work/proxies.txt"
chmod 600 "$work/proxies.txt"

# Native Linux has no Docker Desktop magic: host.docker.internal is the
# docker0 address, so the bridges have to listen there.
bind="$(docker network inspect bridge -f '{{(index .IPAM.Config 0).Gateway}}')"
sed -e "s|@WORK@|$work|g" -e "s|@BIND@|$bind|g" "$here/profile.toml" > "$CAGE_HOME/config/profiles/smoke.toml"

"$cage" --profile smoke build
"$cage" --profile smoke doctor

# A second terminal, as soon as there is something to attach to.
(
    # shellcheck disable=SC2034
    for _ in $(seq 200); do
        "$cage" --profile smoke attach -- bash -c 'run-agent fake-agent two > /rw/attached' </dev/null >"$work/attach.txt" 2>&1 && break
        sleep 0.5
    done
) &

python3 "$here/drive.py" "$cage" --profile smoke start -- bash /ro/probe.sh | tee "$work/out.txt"
grep -q 'PROBE PASSED' "$work/out.txt"

echo "--- after the session"
test "$(cat "$work/rw/written.txt")" = "from the sandbox"
if docker ps -a --format '{{.Names}}' | grep '^cage-smoke'; then
    echo "containers were left behind" >&2
    exit 1
fi
test ! -e "$CAGE_HOME/state/smoke/session.json"
"$cage" --profile smoke logs -n 200 | tee "$work/log.txt"
if grep -rq 'hunter2' "$CAGE_HOME/state" "$work/out.txt" "$work/log.txt"; then
    echo "the proxy password leaked" >&2
    exit 1
fi
# The upstream proxy saw names, not addresses, and never the direct host.
grep -q 'domain api.ipify.org' "$work/socks.log"
if grep -q 'example.com' "$work/socks.log"; then
    echo "a direct destination went through the proxy" >&2
    exit 1
fi

echo "--- removing the profile"
docker volume inspect cage-smoke-home >/dev/null
python3 "$here/drive.py" "$cage" profile remove smoke
test ! -e "$CAGE_HOME/config/profiles/smoke.toml"
test ! -e "$CAGE_HOME/state/smoke"
test "$(cat "$work/rw/written.txt")" = "from the sandbox"
for left in "volume inspect cage-smoke-home" "image inspect cage-smoke" "image inspect cage-smoke:gate"; do
    # shellcheck disable=SC2086
    if docker $left >/dev/null 2>&1; then
        echo "left behind: $left" >&2
        exit 1
    fi
done
echo "SMOKE PASSED"
