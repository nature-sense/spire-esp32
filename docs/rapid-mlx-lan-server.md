# Rapid-MLX LAN Server

The Mac mini called **elrond** runs a Rapid-MLX inference server that any
device on the local network can use. It speaks the OpenAI chat-completions
API, starts by itself at boot, and keeps itself running if the process dies.

This document describes the machine as it is configured today, the decisions
behind that configuration, and the commands that keep it working.

## At a glance

| | |
|---|---|
| Host | `elrond` ("Steve's Mac Mini"), macOS 27.0.1, arm64 |
| Primary LAN address | `10.0.10.131` (en0); a second interface sits at `10.0.10.202` (en1) |
| mDNS names | `elrond.local`, `elrond.lan` |
| Service account | `serveuser` (not an admin) |
| Runtime | `rapid_mlx` 1.0.1 on Python 3.14, venv at `/Users/serveuser/.rapid-mlx` |
| Model | the `qwen3.5-4b-4bit` alias, which resolves to `mlx-community/Qwen3.5-4B-MLX-4bit` |
| Capabilities | text, vision and tool calls; 262k context window |
| Endpoint | `http://10.0.10.131:8000/v1` |
| Authentication | `Authorization: Bearer <key>`, key held in the daemon's environment |

## Model selection

The server runs one model at a time, so choosing it is a hardware decision
as much as a quality one. The candidates were compared by serving each on
`elrond` and reading decode throughput from the daemon's own log
(`lan.stderr.log`, the `Chat completion: N tokens in Xs (Y tok/s)` lines):

| Candidate | Measured decode | Verdict |
|---|---|---|
| `mlx-community/Qwen3.5-4B-MLX-4bit` (`qwen3.5-4b-4bit`) | 13–36 tok/s | chosen — fast enough to drive an interactive edit loop |
| `mlx-community/Mistral-Small-3.1-24B-Instruct-2503-4bit` | 3–8 tok/s | rejected — too slow |
| `mlx-community/Qwen3.5-27B-4bit` | 0.2–5 tok/s | rejected — the 27B does not fit this machine |
| `ornith-ai/Ornith-1.5-9B-MLX-4bit` | never served | rejected before it ran |

Qwen3.5-4B won because it is the only candidate that answers a prompt in
seconds rather than minutes, and a slower model makes edits whose reply
arrives after the person has moved on. The choice is recorded where it is
used — `~/.spire/spire-esp32/llm-profiles.json` keeps a profile per model
(`mlx-community/Qwen3.5-4B-MLX-4bit` for the local entry) and its `assignment`
points the base, planning and coding roles at the profiles they should use —
and the name is offered as a preset in the app's LLM settings sheet.

## How a request travels

```
LAN client ──HTTP──▶ :8000 on 0.0.0.0
                        │
                        ├─ launchd job com.rapidmlx.lan (runs as serveuser)
                        │
                        └─ /Users/serveuser/.local/bin/rapid-mlx serve qwen3.5-4b-4bit
                              └─ uvicorn ─▶ Rapid-MLX engine (MLX on Apple Silicon)
```

Three guards run inside the server process, in this order:

1. **Host allowlist.** `BrowserSecurityMiddleware` compares the request's
   `Host` header against `--trusted-hosts` and answers `400` for anything
   else. This is DNS-rebinding protection, and it is why the LAN addresses
   have to be named explicitly.
2. **Bearer auth.** Requests to `/v1/*` without the right key get `401`.
3. **Exposure gate.** At startup `server_exposure.py` refuses to bind a
   non-loopback address unless an API key is present, either as `--api-key`
   or in `RAPID_MLX_API_KEY`.

## Why a hand-written LaunchDaemon

Two supported routes were tried first and neither fit.

`rapid-mlx service install` refuses to publish beyond loopback: the service
config's `validated()` rejects a non-loopback `host`, and its own message
points at a TLS-terminating, authenticating proxy instead. The Caddy reverse
proxy that had been set up for that purpose was abandoned, and its plist was
still sitting in `/Library/LaunchDaemons`.

The foreground `rapid-mlx serve` command, on the other hand, accepts
`--host 0.0.0.0` and documents it as the way to reach the server from the
LAN. Its exposure gate is satisfied by supplying a key. So the daemon calls
`serve` directly and skips the service layer entirely.

## The installed daemon

`/Library/LaunchDaemons/com.rapidmlx.lan.plist`, owned by `root:wheel` with
mode 644:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.rapidmlx.lan</string>
    <key>UserName</key>
    <string>serveuser</string>
    <key>ProgramArguments</key>
    <array>
        <string>/Users/serveuser/.local/bin/rapid-mlx</string>
        <string>serve</string>
        <string>qwen3.5-4b-4bit</string>
        <string>--host</string>
        <string>0.0.0.0</string>
        <string>--port</string>
        <string>8000</string>
        <string>--trusted-hosts</string>
        <string>10.0.10.131,10.0.10.202,127.0.0.1,localhost,elrond.local,elrond.lan</string>
    </array>
    <key>EnvironmentVariables</key>
    <dict>
        <key>HOME</key>
        <string>/Users/serveuser</string>
        <key>PATH</key>
        <string>/Users/serveuser/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
        <key>RAPID_MLX_API_KEY</key>
        <string>REPLACE_WITH_YOUR_API_KEY</string>
    </dict>
    <key>WorkingDirectory</key>
    <string>/Users/serveuser</string>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>10</integer>
    <key>ExitTimeOut</key>
    <integer>30</integer>
    <key>StandardOutPath</key>
    <string>/Users/serveuser/Library/Logs/Rapid-MLX/lan.stdout.log</string>
    <key>StandardErrorPath</key>
    <string>/Users/serveuser/Library/Logs/Rapid-MLX/lan.stderr.log</string>
</dict>
</plist>
```

Points worth keeping in mind when editing it:

- The key appears only under `EnvironmentVariables`, never in
  `ProgramArguments`. Anything on the argument line is visible to every local
  user through `ps`, and the environment form is the one the package's own
  comments recommend. If both forms are given, `--api-key` wins. The value is
  shown here as a placeholder on purpose: the real key lives in the installed
  plist on the machine and is not written down in this repository.
- `--trusted-hosts` **replaces** the built-in defaults rather than adding to
  them, so loopback, both interface addresses and both mDNS names are listed
  here. If the machine's address or name changes and this list is not
  updated, clients get `400 Bad Request` instead of a connection error,
  which is easy to misread as a broken server.
- `RunAtLoad` and `KeepAlive` together mean the server comes up at boot and
  restarts after a crash. `ThrottleInterval` keeps a fast crash loop from
  spinning, and `ExitTimeOut` gives the engine time to flush its prefix
  cache on shutdown.

## What changed elsewhere on the machine

| Item | Change |
|---|---|
| `com.rapidmlx.server` | the old loopback-only `service run` job; booted out and its plist removed |
| `com.user.rapidmlx` | a stale job that exited 2 against a missing `/usr/local/bin/start-rapid-mlx.sh`; booted out, plist and script removed |
| `com.caddy.proxy` | the abandoned reverse proxy; booted out and its plist removed |
| Application Firewall | already disabled, so no rule was needed |
| `pmset autorestart` | turned on, so the machine powers back up after a power failure |
| `pmset sleep` | already 0 on AC power, so the server is never suspended |
| `womp` | already on, so it can be woken over the network |
| FileVault | turned off, because a locked volume would strand the machine at the pre-boot unlock prompt after an unplanned power loss |

## How it starts and heals

`RunAtLoad` launches the job at boot, and `KeepAlive` restarts it whenever the
process exits. `launchctl print-disabled system` reports the label as
enabled, so nothing suppresses it during startup. The model is loaded by the
daemon itself; with the weights already in the cache this took about eight
seconds to reach a ready state in testing.

## What was checked after installation

Every row was exercised from a different machine on the LAN, not from the
mini itself.

| Check | Result |
|---|---|
| `GET /readyz` with the key | `200` |
| `GET /v1/models` with the key | `200`, lists `qwen3.5-4b-4bit` and `mlx-community/Qwen3.5-4B-MLX-4bit` |
| `GET /v1/models` without a key | `401` |
| `GET /v1/models` with a wrong key | `401` |
| `GET /v1/models` with a forged `Host` header | `400` |
| `POST /v1/chat/completions` | `200`, returned the expected short reply |
| `launchctl kickstart -k` | new PID, serving again within seconds |
| key visible in `ps` output | no matches |

## Talking to the server

The examples read the key from `RAPID_MLX_API_KEY`, so export it once in the
shell you are working in:

```bash
export RAPID_MLX_API_KEY='<the key from the plist>'

# Health
curl http://10.0.10.131:8000/readyz -H "Authorization: Bearer $RAPID_MLX_API_KEY"

# Which models this server is willing to answer for
curl http://10.0.10.131:8000/v1/models -H "Authorization: Bearer $RAPID_MLX_API_KEY"

# A chat completion
curl http://10.0.10.131:8000/v1/chat/completions \
  -H "Authorization: Bearer $RAPID_MLX_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"model":"qwen3.5-4b-4bit","messages":[{"role":"user","content":"Hello"}],"max_tokens":64}'
```

Use `http://10.0.10.131:8000/v1` as the base URL for any OpenAI-compatible
client. `http://elrond.local:8000` and `http://10.0.10.202:8000` reach the
same server, since the daemon binds every interface and all of those names
are in the host allowlist.

## Operating it

These run on the mini as an administrator.

```bash
# Status and current PID
sudo launchctl print system/com.rapidmlx.lan

# Restart
sudo launchctl kickstart -k system/com.rapidmlx.lan

# Stop and start
sudo launchctl bootout system/com.rapidmlx.lan
sudo launchctl bootstrap system /Library/LaunchDaemons/com.rapidmlx.lan.plist

# Watch the log
tail -f /Users/serveuser/Library/Logs/Rapid-MLX/lan.stderr.log
```

After editing the plist, run `plutil -lint` on it, then `bootout` followed by
`bootstrap` for the change to take effect. `kickstart -k` alone will not
reload a changed plist.

## Things to know before relying on it

- **The traffic is plain HTTP.** The bearer key crosses the LAN unencrypted.
  That is acceptable on a trusted home network, but it is the reason a TLS
  proxy would be the next step if the network ever stops being trusted.
- **The address is not pinned.** The machine has already moved from
  `10.0.10.202` to `10.0.10.131`, so a DHCP reservation is worth setting. If
  the address changes, add the new one to `--trusted-hosts`; clients using a
  name that is no longer listed get `400`.
- **`serveuser` cannot log in over SSH.** The password is rejected, which
  does not affect the daemon: launchd does not need one. Administrative
  commands can run as `steve` with `sudo -u serveuser` in the meantime.
- **FileVault decryption continues in the background** after being turned
  off. `fdesetup status` already reports it as off.
- **Two harmless leftovers remain.** Homebrew still has a `caddy` binary
  symlink with an empty `/opt/caddy`, and a service descriptor from the old
  job is still at `/Library/Application Support/Rapid-MLX/Services/com.rapidmlx.server.json`.
- **Rotate the key if this machine or document is shared.** It is stored in
  exactly one place, the daemon's `EnvironmentVariables`, so changing it
  means editing the plist and restarting the job.
