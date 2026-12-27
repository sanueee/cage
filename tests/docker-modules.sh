#!/usr/bin/env bash
# Builds an image with every module and runs each tool in a container as
# restricted as a session is. Usage: tests/docker-modules.sh path/to/cage
set -euo pipefail

cage="$(realpath "$1")"
here="$(cd "$(dirname "$0")/modules" && pwd)"
work="$(mktemp -d "$HOME/cage-modules.XXXXXX")"
export CAGE_HOME="$work/cage"
mkdir -p "$CAGE_HOME/config/profiles"
cp "$here/profile.toml" "$CAGE_HOME/config/profiles/modules.toml"
trap 'docker volume rm --force cage-modules-test >/dev/null 2>&1 || true' EXIT

"$cage" --profile modules build
docker image ls cage-modules

# The same limits as in compose.yaml, but with a plain network: this test is
# about the tools, the network has its own one.
docker run --rm --init --user dev --read-only --cap-drop ALL --security-opt no-new-privileges:true \
    --memory 4g --pids-limit 1024 --shm-size 512m \
    --tmpfs /tmp:rw,nosuid,nodev,noexec,size=512m,mode=1777 \
    --tmpfs /run:rw,nosuid,nodev,noexec,size=16m,mode=1777 \
    --tmpfs /var/tmp:rw,nosuid,nodev,exec,size=512m,mode=1777 \
    --volume cage-modules-test:/home/dev \
    --volume "$here/probe.sh:/probe.sh:ro" \
    cage-modules bash -l /probe.sh
