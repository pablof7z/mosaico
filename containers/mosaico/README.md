# mosaico isolated agent containers

This harness uses Apple's `container` CLI to run mosaico tests and agent
harnesses with isolated state. The source checkout is mounted at `/workspace`;
all generated state lives under `.container-state/<profile>` on the host.

## Commands

Open an interactive shell and run as many commands as needed in the same
container:

```bash
bash containers/mosaico/run
```

The prompt opens immediately. Its `mosaico` command builds the current checkout
on first use, then executes the profile-local binary. Later invocations reuse
Bazel's profile-local output base and action cache.

The checkout is read-only by default. Use `shell-rw` when the commands need to
modify source files:

```bash
bash containers/mosaico/run shell-rw
```

The remaining commands are optional shortcuts that select the appropriate
isolated profile and perform any required harness setup:

```bash
bash containers/mosaico/run build-image
bash containers/mosaico/run onboard
bash containers/mosaico/run doctor
bash containers/mosaico/run test-unit

bash containers/mosaico/run claude
bash containers/mosaico/run codex-login --device-auth
bash containers/mosaico/run codex
bash containers/mosaico/run codex-ollama
bash containers/mosaico/run goose
bash containers/mosaico/run kimi-login
bash containers/mosaico/run kimi
bash containers/mosaico/run agy-login
bash containers/mosaico/run agy

bash containers/mosaico/run opencode
bash containers/mosaico/run opencode-ollama ollama/qwen2.5-coder:7b
```

## Manual onboarding

Run the real first-time setup wizard in the same Apple container environment:

```bash
bash containers/mosaico/run onboard
```

This uses the isolated `onboarding` profile, does not import host provider
credentials, and deliberately starts without a generated Mosaico config. The
current checkout is built inside the container, then `mosaico setup` is attached
to the terminal.

The completed state remains at `.container-state/onboarding` for inspection.
To experience first-time setup again, reset only that profile and rerun it:

```bash
bash containers/mosaico/run --profile onboarding clean-state
bash containers/mosaico/run onboard
```

Use `--profile NAME` before `onboard` when keeping several independent
walkthroughs. The runner refuses to reuse a profile that already contains a
device config, so a reconfiguration flow is never presented as first-time
onboarding.

The `mosaico-dev` profile writer also supports structured agent profiles:

```text
claude-acp       -> Claude Code through the installed ACP adapter
codex-app-server -> Codex app-server JSON-RPC
opencode-acp     -> native OpenCode ACP
goose-acp        -> native Goose ACP
kimi-acp         -> native Kimi Code ACP
agy-acp          -> native Antigravity CLI (AGY) ACP
```

Each generated profile writes `/state/mosaico/presets.json` plus a keyless
`/state/mosaico/agents/<slug>.json`. Agent files select a canonical harness and
named preset. Presets contain per-transport argument arrays; provider profile
selection belongs in the agent file. Use the skill's
`scripts/launch-agent ... smoke` for the transport handshake/model turn and
`scripts/launch-agent ... launch` for a live headless agent. The latter uses
`mosaico-hosted` to keep the container-owned daemon and RPC child alive.

`codex-login` stores subscription auth only in `.container-state/codex`.
`codex-ollama` uses `.container-state/codex-ollama`, so local-provider testing
does not share Codex subscription state. OpenCode has the same split between
`opencode` and `opencode-ollama`.

Live agent testing uses the selected host harness's real credentials/config by
default while keeping fabric runtime state isolated per container profile. The
runner mounts only that provider's auth directories read-only, projects its
credentials and native agent profiles into the isolated container home, and
keeps writable hook config in container state. It never mounts host
`~/.mosaico`. Set
`MOSAICO_CONTAINER_HOST_AUTH=0` only for non-agent smoke tests.

`doctor` checks every installed transport command, then validates credentials
and hook/plugin installation only for the selected profile's provider.

Claude auth is staged into `/state/home/.claude` because Claude Code may keep
the fresh OAuth credential in the macOS `Claude Code-credentials` Keychain item
while the host JSON file is stale. The runner also sanitizes Claude settings so
container hooks use `/state/bin/mosaico`, not a host binary path.

Goose config is copied into `/state/home/.config/goose`; on macOS its
`goose`/`secrets` Keychain item is staged as a private profile-local
`secrets.yaml`. Mosaico installs its Goose Open Plugin in the isolated home.
The plugin's awaited hooks refresh a per-session Top Of Mind file, which is the
model-visible fabric context path for both `goose session` and native ACP.
Provider-owned plugins/extensions remain in Goose config; recipes are not
advertised as native profiles because Goose ACP exposes no stable selector.

Kimi config, optional device identity, and native agents from
`~/.kimi-code/agents` and `~/.agents/agents` seed the profile-local home once.
OAuth credentials are deliberately not copied because Kimi refresh tokens
rotate; run `bash containers/mosaico/run kimi-login` once to authenticate the
durable isolated profile. Host session history is not imported. Interactive
named agents launch with `kimi --agent`; Kimi ACP has no named-agent selector.

AGY keeps authentication and conversation storage inside its isolated profile
home (`~/.gemini/antigravity-cli`). Run `bash containers/mosaico/run agy-login`
(or pass `GEMINI_API_KEY`) to authenticate a disposable profile; workspace trust
for `/workspace` is prewarmed automatically. `mosaico setup --harness agy`
manages the `"mosaico"` hook group in `~/.gemini/config/hooks.json` and links
the bundled skill at `~/.gemini/config/skills/mosaico`. Both interactive PTY
(`agy`) and managed ACP (`agy acp`) support native custom-agent activation via
`--agent <name>`.

All agent profiles build the current checkout and run
`mosaico setup --harness <name>` inside the isolated home before launching
the harness. The live lab therefore exercises the same hooks and plugins users
install on a real machine.

PTY-launched live labs can set `MOSAICO_CONTAINER_NAME` and
`MOSAICO_CONTAINER_CIDFILE` so a cleanup script can stop the exact Apple
container if the host pty pane is killed before the agent exits.
Headless ACP/app-server labs use the same cidfile contract because there is no
attached PTY keeping the container's main process alive.

The runner takes a host-side lock for each profile state directory. A second
command against the same profile fails while its agent container is alive,
before it can replace the shared daemon socket. Stop the live profile container
before running same-profile `mosaico`, `doctor`, or cleanup commands.

The runner defaults `OLLAMA_HOST` to `http://192.168.64.1:11434`, the Apple
container VM's gateway to the host on this machine. Override it with
`MOSAICO_OLLAMA_HOST` if your setup changes.

The default mount is read-only, so Bazel keeps its output base under
`/state/home/.cache/bazel` and stages the executable at `/state/bin/mosaico`.
Use `shell-rw` only when you intentionally want a writable repo from inside the
container.

## Isolation Boundary

| Purpose | Path |
| --- | --- |
| Home | `/state/home` |
| Claude auth/config | selected host credentials and `agents/` projected into `/state/home/.claude`, hook config copied and sanitized |
| Codex config/auth | selected host credentials and `agents/` projected into `/state/home/.codex` |
| OpenCode config | selected host credentials and `agents/` projected into `/state/home/.config/opencode` |
| OpenCode data/cache | `/state/home/.local/share`, `/state/home/.cache` |
| Goose config/auth | copied into `/state/home/.config/goose`; sessions remain profile-local under XDG data |
| Kimi config/agents | seeded into `/state/home/.kimi-code` and `/state/home/.agents`; OAuth login and sessions remain profile-local |
| Bazel output and action cache | `/state/home/.cache/bazel` |
| Bazelisk downloads | `/state/bazelisk` |
| Built Mosaico binary | `/state/bin/mosaico` |
| Mosaico config | `/state/mosaico/config.json` |
| Mosaico daemon/socket/db | `/state/mosaico` |
| launch presets | `/state/mosaico/presets.json` |
| agent harness/preset selectors | `/state/mosaico/agents/*.json` |

Unselected provider config, provider session history, plugins, and host Mosaico
daemon state are not mounted.
