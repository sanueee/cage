#!/usr/bin/env bash
# Runs inside the sandbox. Every check states what must be true.
set -uo pipefail
failed=0

check() { # description, command...
    local what="$1"
    shift
    if "$@" >/dev/null 2>&1; then echo "  pass  $what"; else echo "  FAIL  $what"; failed=1; fi
}
refuse() { # description, command that must not succeed
    local what="$1"
    shift
    if "$@" >/dev/null 2>&1; then echo "  FAIL  $what"; failed=1; else echo "  pass  $what"; fi
}
status() { curl -s -o /dev/null -m 20 -w '%{http_code}' "$1"; }
# Through the bridge even for the names listed in NO_PROXY.
connect_status() { curl -s -o /dev/null -m 20 --noproxy '' -w '%{http_connect}' "$1"; }

echo "--- names"
check "whoami prints the user name of the profile" test "$(whoami)" = tester
check "hostname prints the host name of the profile" test "$(hostname)" = smoke-host

echo "--- privileges"
refuse "not root" test "$(id -u)" = 0
check "no capabilities" grep -q '^CapEff:[[:space:]]*0000000000000000$' /proc/self/status
check "no_new_privs is set" grep -q '^NoNewPrivs:[[:space:]]*1$' /proc/self/status
refuse "root file system is read-only" touch /usr/local/probe
refuse "/tmp is noexec" bash -c 'printf "#!/bin/sh\n" > /tmp/x && chmod +x /tmp/x && /tmp/x'

echo "--- files"
check "home is writable" touch "$HOME/probe"
check "ro mount is readable" grep -q host /ro/file.txt
refuse "ro mount is not writable" touch /ro/x
check "rw mount is writable" bash -c 'echo "from the sandbox" > /rw/written.txt'
refuse "docker socket is absent" test -e /var/run/docker.sock

echo "--- network"
refuse "no route around the bridge" curl -s -m 5 --noproxy '*' -o /dev/null http://1.1.1.1/
refuse "no DNS for outside names" getent hosts example.org
refuse "the host itself is unreachable" bash -c 'timeout 3 bash -c "exec 3<>/dev/tcp/host.docker.internal/22"'
check "proxied https works" test "$(status https://api.ipify.org)" = 200
check "direct https works" test "$(status https://example.com)" = 200
check "plain http works" test "$(status http://example.com)" = 200
check "cloud metadata is refused" test "$(status http://169.254.169.254/)" = 403
check "loopback of the host is refused" test "$(connect_status https://127.0.0.1:22/)" = 403
check "local names are refused" test "$(connect_status https://host.docker.internal:22/)" = 403

echo "--- secrets"
refuse "no session token in the environment" bash -c 'env | grep -i token'
refuse "no proxy credentials in the environment" bash -c 'env | grep -i hunter2'

echo "--- agents"
refuse "a blocked agent does not start directly" fake-agent
check "run-agent passes the pre-flight" bash -c 'run-agent fake-agent 1 2 | grep -q "agent ran with 1 2"'
check "the alias passes the pre-flight" bash -c 'fa x | grep -q "agent ran with x"'
check "login shells keep the wrappers" bash -lc 'command -v fake-agent | grep -q /opt/cage/bin'
check "gh wrapper runs gh" gh --version

echo "--- clipboard"
check "xclip is the wrapper" bash -c 'command -v xclip | grep -q /opt/cage/bin'
# The runner has no clipboard, so the host bridge itself answers 503. Getting
# that answer means the gate has passed the request on with the right token.
check "the clipboard bridge answers" test "$(curl -s -m 5 --noproxy '*' -o /dev/null -w '%{http_code}' http://gate:18081/targets)" = 503
refuse "text cannot be read" xclip -selection clipboard -o
refuse "nothing can be written" bash -c 'echo x | xclip -selection clipboard'

echo "--- second terminal"
check "cage attach works next to this one" bash -c 'for _ in $(seq 100); do grep -q "agent ran with two" /rw/attached && exit; sleep 0.3; done; exit 1'

if [ "$failed" = 0 ]; then echo "PROBE PASSED"; else echo "PROBE BROKEN"; fi
exit "$failed"
