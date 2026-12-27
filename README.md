# cage

**[EN] English** | [[RU] Русский](README.ru.md)

An isolated Linux sandbox for CLI tools and AI agents. Runs on macOS and Windows on top of Docker and ships as a single binary.

```text
cage init      step-by-step wizard: folders, tools, proxy, routes
cage start     proxy check, confirmation, a terminal inside the container
```

An agent inside `cage` sees only the folders you allowed and reaches the network only through a bridge on your computer. The bridge cannot be bypassed: the container has no other route out.

## Contents

- [How it works](#how-it-works)
- [Installation](#installation)
- [First run](#first-run)
- [Commands](#commands)
- [Configuration](#configuration)
- [Example profiles](#example-profiles)
- [Security model](#security-model)
- [Git and a separate token for every repository](#git-and-a-separate-token-for-every-repository)
- [Images from the clipboard](#images-from-the-clipboard)
- [Troubleshooting](#troubleshooting)
- [Development](#development)

## How it works

```text
          Docker                                      your computer
+-----------------------------+        +---------------------------------------+
|  sandbox          gate      |        |  cage start                           |
|  bash, agent --> HAProxy ---|------->|  bridge --+--> SOCKS5 --> internet    |
|  (no network)    (token)    |        |           +--> direct, if allowed     |
+-----------------------------+        +---------------------------------------+
```

- **sandbox** is your container. It is attached to an internal Docker network that has no way out.
- **gate** is a small gateway container. All it can do is pass connections to the bridge, signing them with the session token. The sandbox never sees that token.
- **The bridge** lives in the `cage start` process. It picks a route by your rules, keeps a log and holds the proxy login and password. When the session ends, the bridge is gone too.

## Installation

You need Docker with Linux containers and Compose v2.

### macOS (Apple Silicon and Intel)

1. Install [Docker Desktop](https://docs.docker.com/desktop/setup/install/mac-install/) or [OrbStack](https://orbstack.dev) and start it.
2. Download the archive for your processor from [Releases](https://github.com/sanueee/cage/releases): `aarch64-apple-darwin` for Apple Silicon, `x86_64-apple-darwin` for Intel.
3. Unpack it and put the binary in your `PATH`:

   ```sh
   tar xzf cage-aarch64-apple-darwin.tar.gz
   sudo mv cage /usr/local/bin/
   ```

4. The binary is not signed with an Apple certificate. If macOS refuses to run it, remove the quarantine flag: `xattr -d com.apple.quarantine /usr/local/bin/cage`.

### Windows 10 and 11

1. Install [Docker Desktop](https://docs.docker.com/desktop/setup/install/windows-install/) with the WSL2 backend and start it.
2. Download `cage-x86_64-pc-windows-msvc.zip` from [Releases](https://github.com/sanueee/cage/releases) and unpack it, for example to `C:\Tools\cage`.
3. Add that folder to `PATH`: Settings, System, About, Advanced system settings, Environment Variables.
4. Run `cage` in Windows Terminal, not inside WSL: the bridge has to run in Windows itself, otherwise the container will not find it.

### From source

You need [Rust](https://rustup.rs) 1.88 or newer, and on Windows also Build Tools for Visual Studio.

```sh
cargo install --locked --git https://github.com/sanueee/cage cage-cli
```

To check the installation, run `cage doctor`.

## First run

```sh
cage          # choose the colours, see what to do next
cage init     # answer the questions of the wizard
cage start    # pick a proxy, confirm, work
```

The wizard first asks for the user name and the host name inside the container, `dev` and `cage` by default: `whoami` and `hostname` print them. At the end it offers to build the image. The first build downloads packages and takes several minutes, after that the image is reused.

On start `cage` checks the last proxy, shows the external IP and warns you if it has changed. Every start has to be confirmed with the `y` key. Enter starts nothing, so a session cannot begin by accident.

## Commands

| Command | What it does |
|---|---|
| `cage` | shows the profiles on this computer, what to do next and the list of commands |
| `cage init` | creates a profile with the wizard |
| `cage configure` | changes any section of the profile through a menu |
| `cage build` | generates the Dockerfile and compose.yaml and builds the image. `--no-cache`: from scratch, `--dry-run`: files only |
| `cage start` | checks the proxy, asks for confirmation, opens a terminal. Stops the container and the bridges on exit |
| `cage start --check` | checks the whole proxy list, sorts it by latency and lets you choose: `y` start, `r` next, `n` quit |
| `cage start -- claude` | runs a command instead of the shell |
| `cage attach` | opens one more terminal in the running container |
| `cage logs` | the bridge log. `-f`: follow, `--failed`: failures only, `--live`: live dashboard |
| `cage doctor` | checks Docker, the config, permissions, ports, the proxy and the clipboard |
| `cage profile list`, `use`, `remove` | manages profiles |
| `cage theme`, `cage theme NAME` | shows the colour themes, chooses one |

Every command accepts `--profile NAME`. Sessions of different profiles can run at the same time.

This is `cage logs --live` in a second terminal (the data is made up). From top to bottom: totals, traffic and new connections over time, open connections next to traffic by address, failures.

```text
 cage default   running 5 min 21 s, since 18:50                                            18:55:29

 Downloaded      Uploaded         Open            Started         Failures         Images
 22.3 MB         292 KB           2               8               1                0

 ── Volume of closed connections ─────────────────────────────────────────────────── column: 2 s ──
 17.5 MB                                                                    █
                                                                            █
                                                                            █
       0                                                             ▅      █     ▄    ▁       ▁
 New connections
       1                                                            █   █   █   █     █    █  ██
       0                                                            █   █   █   █     █    █  ██
                                 -2 min                        -1 min                           now

 ━━ Open connections 2 ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━   ── Traffic by host ────────────────────────
 Address                       Route         Duration   registry.npmjs.org    ━━━━━━── 17.5 MB  77%
 api.anthropic.com:443         [PROXY]            5 s   deb.debian.org        ━───────  2.3 MB  10%
 pypi.org:443                  [DIRECT]           7 s   github.com            ━───────  1.8 MB   8%
                                                        api.anthropic.com     ━─────── 1022 KB   4%

 ── Failures 1 ────────────────────────────────────────────────────────────────────────────────────
 18:55:04  [DIRECT]  printer.example.org:443        192.168.1.40 is blocked by the SSRF filter: lo…

 q quit  Tab panel  j/k scroll  p pause  f failures  / filter  ? help
```

### Colours

The text, the questions of the wizard and the dashboard share one theme of four colours with fixed meanings: accent (headings, keys, the `[PROXY]` route), good, caution (warnings, the `[DIRECT]` route) and failure. There are four themes with the colours of [Tokyo Night](https://github.com/folke/tokyonight.nvim), [Catppuccin](https://github.com/catppuccin/palette), [Gruvbox](https://github.com/morhetz/gruvbox) and [Rosé Pine](https://github.com/rose-pine/neovim). The first launch of `cage` asks which one you like, `cage theme` shows them all again.

`cage` asks the terminal whether its background is light and then takes darker shades. If the colours still do not suit your terminal, `cage theme terminal` uses the ones set in it, and the variable `NO_COLOR=1` turns colours off.

## Configuration

A profile is a single TOML file. `cage configure` changes only the lines it has to, your comments stay.

| OS | Profiles |
|---|---|
| macOS | `~/Library/Application Support/cage/profiles/` |
| Windows | `%APPDATA%\cage\config\profiles\` |

Missing keys take their default values, and an unknown key is an error: a typo cannot silently weaken the protection.

```toml
version = 1

[container]
user = "dev"                 # not root, the home folder is /home/dev
hostname = "cage"            # follows @ in the prompt: dev@cage
workdir = "/home/dev/work"
shell = "bash"

[environment]
base = "debian:trixie-slim"
modules = ["git", "gh", "node", "python"]   # also: rust, go, chromium, pdf
apt = ["ripgrep", "jq"]
pip = ["requests==2.32.3"]
npm = ["@anthropic-ai/claude-code"]
dockerfile = ""              # your own Dockerfile instructions

[environment.versions]
node = "24"

[environment.env]
EDITOR = "nano"

[[mounts]]
host = "~/projects"
container = "/home/dev/work"
mode = "rw"                  # ro by default

[volumes]
home = ""                    # empty: cage-<profile>-home

[routing]
default = "proxy"            # or "direct"
proxy = []
direct = ["*.debian.org", "pypi.org"]

[network]
isolation = "strict"         # or "soft"
connect_timeout_secs = 30
ip_check_url = "https://api.ipify.org"
liveness_url = "https://www.gstatic.com/generate_204"

[proxy]
source = "keychain:proxies-default"   # or file:PATH, env:NAME, none

[reputation]
provider = "proxycheck.io"   # or cleanip.io, ipqualityscore (both need a key), ipapi.is, none
api_key = "none"

[clipboard]
enabled = true
max_mb = 32

[security]
read_only = true
no_new_privileges = true
cap_drop = ["ALL"]
tmp_noexec = true

[resources]
memory = "4g"
cpus = 2.0
pids_limit = 1024
shm_size = "512m"
tmp_size = "512m"

[git]
per_repo_tokens = true

[[agents]]
command = "claude"
mode = "wrap"                # or "block"
alias = "ai"
```

### Routes

A rule is either an exact name, `example.com`, or a mask, `*.example.com`. A mask covers subdomains but not `example.com` itself.

The order of lines does not matter. An exact name beats a mask, a longer mask beats a shorter one, otherwise `default` applies:

```toml
[routing]
default = "direct"
proxy = ["*.example.com"]
direct = ["static.example.com"]   # the exact name beats the mask
```

If the proxy does not respond, the connection fails. It never falls back to the direct route.

### Proxy list

SOCKS5 is supported, one proxy per line. Site names are resolved by the proxy itself.

```text
# comment
socks5://user:pass@host:1080#label
host:1080:user:pass
user:pass@host:1080
host:1080
```

In the URL form, special characters in the login and password are percent-encoded (`@` is `%40`).

### IP check

With a provider in `[reputation]`, `cage start` shows what the service knows about the external IP before you agree to start: the location, the network, its type, the risks and a grade from A to F. `cleanip.io` also rates how clean the address is, from 0 to 100, and needs an API key: `cage configure` asks for it. Its free plan covers 20 different addresses a day and names only three risks: proxy, VPN and Tor.

### Tools and agents

Everything from `[environment]` is built into the image and survives restarts. Whatever you install while working (`pip install`, `npm install -g`, `cargo install`) goes to the home folder and is kept as well: it lives in a separate Docker volume. Only `/tmp` is cleared.

Commands from `[[agents]]` start only after a network check: the proxy variable, DNS, TCP to the bridge, the external IP.

- `mode = "wrap"`: you type `claude`, the check runs by itself, then the program starts.
- `mode = "block"`: `claude` refuses to start and suggests the `alias`. Useful if you want to see explicitly that the start goes through the check.

Any other command can be checked the same way: `run-agent COMMAND`.

## Example profiles

**All traffic through the proxy, packages directly**

```toml
[environment]
modules = ["git", "node"]
npm = ["@anthropic-ai/claude-code"]

[[mounts]]
host = "~/projects/app"
container = "/home/dev/app"
mode = "rw"

[routing]
default = "proxy"
direct = ["registry.npmjs.org", "pypi.org", "files.pythonhosted.org"]

[proxy]
source = "file:~/secrets/proxies.txt"

[[agents]]
command = "claude"
```

**Everything directly, only the APIs through the proxy**

```toml
[routing]
default = "direct"
proxy = ["*.anthropic.com", "*.openai.com"]

[proxy]
source = "keychain:proxies-default"
```

**No proxy: only file isolation and the network filter**

```toml
[environment]
modules = ["python", "pdf"]

[[mounts]]
host = "~/Documents/papers"
container = "/home/dev/papers"

[routing]
default = "direct"
```

## Security model

`cage` protects your computer and your secrets from a program running inside the container: from an agent's mistake, a malicious package or an instruction slipped to the agent on a web page.

| Threat | Protection |
|---|---|
| Reading other files | Only folders from `[[mounts]]` are visible, `ro` by default. The root of the disk, the Docker socket, the settings of `cage`, the proxy file and the system password stores cannot be mounted |
| Stealing the proxy login and API keys | They never leave the host. They are not in variables, files, logs or command arguments |
| Reaching the network around the proxy | An internal Docker network with no route out. A program that ignores `HTTP_PROXY` gets no network. On every start `cage` checks the routing table of the container and refuses to go on if there is a way out after all |
| Attacking the home network and the host (SSRF) | On the `direct` route a name is resolved once, and the connection goes to the address that was checked. Only public IPs are allowed: no loopback, no LAN, no `169.254.169.254`. On the `proxy` route local addresses and names such as `localhost` or `nas.local` are refused too, until you add them to `routing.proxy` |
| Another program on the host connecting to the bridge | The bridge listens on loopback and requires a random session token |
| Reading the clipboard | Only images are available, without text metadata. Every read shows up in `cage logs` |
| Privilege escalation | Not root, `cap_drop: ALL`, `no-new-privileges`, a read-only root file system, `/tmp` with `noexec`, resource limits |

### What `cage` does not protect from

- **A vulnerability in the kernel or Docker.** A container is weaker than a virtual machine. On macOS and Windows Docker already runs inside a virtual machine, which is a second barrier.
- **Leaking data you allowed.** A program can send the contents of mounted folders to any site it can reach. Mount only what is needed.
- **Folders in `rw` mode.** The agent can change any file in them, including `.git/hooks` or build scripts that you later run on the host. Review the changes.
- **Secrets entered inside the container.** Tokens and sessions in the home folder are visible to every program in the container.
- **The image in the clipboard.** While a session is open, the container can request any image you have copied. If you do not need this, turn it off: `clipboard.enabled = false`.
- **A proxy client on the same computer** (Clash, v2ray and the like). It resolves site names itself. If a name leads to a local address and the client's rules send the local network directly, the container reaches that network through it. Block local addresses in the client.
- **Building the image.** `cage build` downloads packages through the ordinary Docker network, not through the bridge.
- **Bypassing the agent check.** A program can be started by its full path. The wrapper protects from accidents, the network boundary is held by the network isolation.

With `network.isolation = "soft"` the container also gets the ordinary Docker network. Programs that cannot work through an HTTP proxy need this, but the row about reaching the network around the proxy no longer applies to them.

## Git and a separate token for every repository

With `per_repo_tokens = true` every repository has its own fine-grained PAT. A leaked token does not open the other repositories, and the agent does not get access to the whole account.

The tokens of one profile are kept in one file, and any program in the container can read all of them. If an agent must not see a neighbouring repository at all, create a separate profile for it: profiles have different home volumes.

1. Create a token on GitHub: Settings, Developer settings, Fine-grained tokens. Give it access to one repository.
2. Inside the container run `git clone` or `git push` over https. Git asks for a login (any) and a password (the token) and remembers them for that repository.

The tokens are stored in `~/.git-credentials` in the volume of the container. The `gh` command takes its token from the same place: by `-R owner/repository`, or without it by the `origin` of the current folder. There is no need to repeat the tokens in `gh auth login`.

Addresses like `git@github.com:...` are replaced with https automatically: SSH does not pass through the HTTP bridge.

## Images from the clipboard

Copy an image or take a screenshot to the clipboard and paste it in the agent as usual (Ctrl+V in Claude Code). `xclip` and `wl-paste` work inside the container, but only for `image/png`. They cannot read text or write anything to the clipboard of the host.

Recent versions of macOS may ask whether to let the terminal access the clipboard. The question comes from the system, `cage` reads the clipboard only at the moment of pasting.

## Troubleshooting

Start with `cage doctor`. It checks the environment and suggests fixes.

| Symptom | What to do |
|---|---|
| No network inside | `cage logs --failed` shows the reason for every failure. Make sure the window with `cage start` is open |
| A program does not see the proxy | It ignores `HTTP_PROXY`. Look for its own proxy setting (`http://gate:18080`) or turn on `isolation = "soft"` |
| `403` for an address | The address leads to the local network. On the `direct` route this cannot be turned off, on the `proxy` route an explicit rule in `routing.proxy` helps |
| `403` for an ordinary site, and the log shows a `198.18.x.x` address | A VPN in fake-IP mode runs on the host: it replaces site addresses with reserved ones. Turn that mode off or send the site through `proxy` |
| A file downloaded to `/tmp` does not run | `/tmp` is mounted with `noexec`. Put the file in the home folder or set `tmp_noexec = false` |
| An installer writes to `/usr` and fails | The root file system is read-only. Add the package to `[environment]` and run `cage build` |
| A server inside the container does not open in the host's browser | Ports are not published. Work with it from inside the container: `cage attach`, then `curl` |
| A port is taken | Set `proxy_port = 0`, and a free port will be picked automatically |

**Linux.** `cage` builds and passes the end-to-end test there, but Linux is not officially supported:

- the clipboard is not available;
- the bridge has to be opened to containers with `network.bind` (usually `172.17.0.1`);
- Docker runs right on the host, so the container can reach host services that listen on `0.0.0.0` through the gateway address of the internal network. On macOS and Windows that address belongs to a virtual machine, not to your computer. Close such services with a firewall.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
tests/docker-smoke.sh target/debug/cage     # end-to-end test, needs Linux and Docker
tests/docker-modules.sh target/debug/cage   # builds an image with every module
```

The structure of the code and the invariants that must not be broken are described in [docs/architecture.md](docs/architecture.md) (in Russian).

License: [MIT](LICENSE).
