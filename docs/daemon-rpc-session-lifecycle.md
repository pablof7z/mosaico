# Mosaico daemon session lifecycle RPCs

Companion to [daemon RPC surface](daemon-rpc-surface.md). This file owns the
durable wire contracts for session admission, termination, and PTY re-homing.

## `session_start`

Spawns an in-daemon `SessionTask` (publishes profile and presence, declares its
SDK product demand, and routes mentions — today's `runtime::run_session`).

```jsonc
params: {"agent": "coder", "observed_harness": "claude-code", "claimed_harness": "claude-code"|null, "admitted_preset": "unrestricted"|null, "admitted_transport": "pty"|"acp"|"app-server"|"pi-rpc"|null, "endpoint_provenance": "launch"|"hook", "pty_session": "endpoint-id"|null, "endpoint_kind": "pty"|"acp"|"app-server"|"pi-rpc"|null, "profile": "reviewer"|null, "harness_session": "native-id"|null, "cwd": "/path", "watch_pid": 12345|null, "pid_is_shared": false}
result: {"pubkey": "hex"}
```

`harness_session` is a typed harness locator and never identity. When `pid_is_shared`
is `true` (multi-session host daemons such as `codex app-server-daemon`), `watch_pid`
is used only for process liveness polling: the daemon does not bind a 1:1 `pid`
locator or retire other running sessions sharing that PID. A session is
addressed by its dashed public handle, such as `@quill-codex`, backed by the
session's own minted pubkey. The npub is its permanent copy-paste resume value;
the handle is a seven-day offline lease. The provider opens the workspace root
NIP-29 group through the provider, names it from the workspace slug, and adds the session
agent as a relay member before the engine publishes presence.

Launch admission persists `observed_harness`, preset, transport, and endpoint
provenance as immutable facts for that runtime. A hook reports its host string
separately as `claimed_harness`; the adapter derives `observed_harness` from the
owned launch environment or a recognized ancestor process. Missing or unknown
observations fail instead of being guessed from locator shape. A hook for a
different harness can inherit its parent's public key. If the hook's claim
differs from the hosted session's observed harness, the daemon records the
claim for diagnostics and rejects the registration before binding process,
endpoint, or resume locators. Endpoint access always uses the session's exact
`(observed_harness, locator_kind)` address. An endpoint is accepted only with an
explicit matching `endpoint_kind`; missing or mismatched kinds fail before
locator resolution or persistence.

Fresh creation and exact resume keep separate resolution and admission policy.
Fresh creation selects an agent source and may mint an identity; resume loads
the persisted identity, native conversation locator, workspace, and full route
set. Both then enter one hosted-open transaction that applies one-launch
arguments, constructs the transport launch specification, selects fresh versus
native reopen, starts the fabric runtime, and compensates a failed start by
terminating the opened endpoint and releasing its runtime reservation. PTY,
ACP, app-server, and Pi RPC retain their distinct native open protocols behind the
transport boundary.

The workspace and root channel are one entity with the public address
`<workspace>`. There is no local agent allow/block file in the NIP-29 path.

## Pi extension delivery

The Pi extension keeps one dedicated daemon UDS connection for its inbound
delivery loop. It never reads Mosaico's database or runs the presentation CLI.

```jsonc
session_delivery_open
params: {"harness":"pi", "harness_session":"pi-native-uuid", "cwd":"/path"}
result: {"state":"live"}

session_delivery_wait
params: {"harness":"pi", "harness_session":"pi-native-uuid", "cwd":"/path",
         "timeout_secs": 1..60}
result: {"kind":"timeout"}
     | {"kind":"delivery", "lease_id":"pi-<generation>-<nonce>",
        "message":{"custom_type":"mosaico.delivery", "content":"<mosaico>…",
                   "details":{"event_ids":["…"]}}}

session_delivery_ack
params: {"harness":"pi", "harness_session":"pi-native-uuid", "cwd":"/path",
         "lease_id":"…", "accepted":true|false}
result: {"state":"injected"|"requeued", "event_ids":["…"]}
```

`wait` leases only pending inbox rows addressed to that exact native Pi session.
Pi injects the returned payload with `sendMessage` as a custom message, then
acks `accepted:true` only after Pi emits the matching `message_start` carrying
that lease id. A rejected, stale, expired, or foreign lease cannot consume a
later delivery. An unacknowledged lease is requeued on expiry or daemon restart.
Untagged channel chat remains turn-awareness context and never wakes Pi.

Before entering the renewable wait loop, the Pi extension calls
`session_delivery_open` with its caller identity. This synchronously establishes
the extension as the session's live wake path, avoiding a startup window where
an extension-backed session would be mislabeled as unhosted.

Managed `pi-rpc` sessions reject these methods because their RPC transport owns
delivery and completion.

## `session_end`

```jsonc
params: {"session": "npub1…"|"hex"|"handle"|null,
         "harness_session": "native-id"|null, "harness": "…"|null,
         "cause": "manual"|"harness_hook"}
result: {"ended": true|false, "deferred": true|absent}
```

Stops exactly the resolved runtime generation but does **not** signal its
hosted process. A process left running after a manual `session_end` therefore
keeps executing unsupervised. A PTY harness hook is deferred because only the
supervisor can atomically classify child status with attachment state: a clean
zero-status exit while headed is intentional user exit, while headless and
non-clean exits are other stop reasons. Every ordinary stop preserves channel
membership and standing without a deadline.
Manual calls resolve the explicit public `session`; hooks resolve the same
daemon-owned caller anchor chain as other lifecycle RPCs, including the typed
native harness locator when no public identity is present.
stderr message (`session … ended` / `no such session: …`) is produced
client-side to match today's output. CLI: `mosaico my session end --self`;
agents cannot target another session.

## `session_kill`

```jsonc
params: {"session": "npub1…"|"hex"|"handle", "forget": bool}
result: {"killed": true|false, "ended": true|false,
         "recovery_revoked": true|absent,
         "note": "endpoint=…"|"pid=…", "cleanup_confirmed": bool,
         "cleanup_failures": ["…"], "reason": "…"}
```

Process-kill, the counterpart to `session_end`. The daemon's single termination
coordinator stops a resolved hosted endpoint through its transport. A raw
`SIGTERM` fallback is allowed only for an unhosted native process; a session
admitted on PTY, ACP, app-server, or Pi RPC without its exact endpoint locator fails
closed. The exact generation is marked stopped only after process termination
is confirmed. `killed` reflects that confirmation; `reason` is populated on
failure (including "no local session matched" when `session` doesn't resolve).

`forget: true` is the destructive recovery boundary used by the operator
session picker. The daemon first persists `recovery_state='revoked'`, then
re-reads and terminates the current generation. If termination fails, the
runtime and locators remain tracked for retry but exact recovery stays revoked.
Only after confirmed process absence does one transaction stop the runtime and
remove signer, route, and locator authority; relay removals remain durable
retry work until confirmed. `mosaico my session kill --self` leaves `forget`
false and may only kill the caller's own session.

Ordinary stops do not revoke recovery or channel membership. A stopped pubkey
remains a member without a deadline, and exact p-tag routing can resume it. A
native resume locator restores the same provider conversation; without one,
Mosaico launches a fresh provider conversation under the same session pubkey.
Revocation disables automatic execution but does not discard an already
observed and parked direct inbox row; that row stays pending for retry or
manual action. Relay acknowledgement by itself never creates that row.

## `session_sleep`

```jsonc
params: {"session": "npub1…"|"hex"|"handle",
         "wake_in_secs": 3600|null,
         "wake_message": "check queued build"|null}
result: {"armed": true, "wake_at": 1766592000|null}
```

Arms voluntary turn-end passivation for the caller's own running, hosted,
resumable session (`mosaico my session sleep --self [--wake-in <dur>] [--message <text>]`).
Refuses unhosted sessions and sessions without a native resume locator. Unlike
automatic headless idle eviction, voluntary sleep is allowed to stop a `headed`
PTY once the current turn ends and no pending/in-flight inbox work remains,
recording `stop_reason = "self_sleep"` while preserving channel memberships and
recovery authority.

When `wake_in_secs` is provided, the daemon persists a generation-fenced row in
`session_wakeups`. If the session wakes earlier (via mention, manual attach, or
a new turn starting before passivation), the wake-up timer is cancelled
automatically. When the timer fires on a still-stopped generation, the daemon
resumes the session headless (`LaunchIntent::Managed`) and delivers a
`<mosaico-wakeup>` prompt through `deliver_spawn_prompt`.

## `pty_resume_native`

```jsonc
params: {"native_id": "harness-owned-id", "workspace": "/absolute/path"|null,
         "extra_args": ["--one-launch-override"]}
result: {"action": "attached"|"resumed"|"adopted", "pty_id": "…",
         "pubkey": "hex", "npub": "npub1…", "handle": "quill-codex",
         "agent": "developer", "harness": "claude-code"}
```

Operator entry point for
`mosaico resume <HARNESS_ID> [-- <ARGS>...]`. The daemon first looks up the
native locator across every harness. A mapped locator resumes the exact
persisted pubkey, signer, agent slug, workspace, and channel; current agent
profile configuration contributes no identity authority. One-launch arguments
are appended whenever this operation starts the harness. A live PTY attaches
only when no launch arguments were supplied; arguments cannot be applied to an
already-running process. A running non-PTY runtime refuses to double-spawn and
directs explicit takeover to the bare `mosaico` operator home.

An unmapped id is adopted only when authoritative local Claude, Codex, Grok,
Kimi, Pi, or OpenCode storage identifies one harness. Its recorded cwd selects the
workspace unless `workspace` supplies an existing absolute directory. Mosaico then mints
the generic per-session identity for that harness and atomically claims the
native locator before opening the PTY. Missing and cross-harness-ambiguous ids
fail; UUID shape is never a harness signal.

## `session_pty_wrap`

```jsonc
params: {"session": "npub1…"|"hex"|"handle"}
result: {"wrapped": true, "pty_id": "…"}
       | {"wrapped": false, "refusal": "already_wrapped"|"working"|"not_resumable"|"not_found"|"kill_failed"|"resume_failed", "reason": "…"}
```

Re-homes a session started manually outside a daemon-owned PTY (no live
`pty_session` alias, so idle mentions silently black-hole — see
`turn_context::start`'s warning) into a fresh daemon PTY supervisor. Refuses if
the session already has a live `pty_session` alias (`already_wrapped`, nothing
to do), is mid-turn (`working`, to avoid losing in-flight work), or carries no
harness resume token (`not_resumable`). Otherwise kills the manually-started
process (via `session_kill`, marking the old row dead) before resuming the same
harness session inside a fresh PTY, so the two steps cannot race a second caller
across CLI round-trips. Only the harness's own persisted session state survives
the hop; terminal scrollback from the killed process is lost. CLI: `mosaico my
session pty-wrap-me --self`, which resolves the caller from the PTY/session
environment and refuses a positional target — an agent may only re-home its own
session. The CLI exits non-zero unless the refusal is `already_wrapped`.

## Managed RPC turn authority

Managed RPC transports keep lifecycle `working` until their native protocol
proves the turn terminal or the owned child exits. ACP uses the terminal
`session/prompt` response. Pi RPC uses the accepted `prompt` command followed
by its `agent_settled` event; `agent_end` is non-terminal because retries,
compaction, or queued follow-ups may still run. Codex app-server uses the
current generated contract: the `turn/start` response identifies the exact turn, and
`turn/completed.params.turn.status` classifies it as `completed`, `failed`, or
`interrupted`. An `inProgress`, malformed, mismatched, or missing notification
is never completion.

The exact turn history returned by `thread/start` or `thread/resume` is the
baseline for identifying the one newly delivered turn. App-server waiters then
periodically call `thread/read` with `includeTurns: true` and reconcile exact
thread and turn IDs. `thread/status/changed` triggers the same read
immediately. Time initiates an authoritative read; it never changes lifecycle
state itself. This recovers a lost start response or terminal notification
without turn replay, while explicit process cancellation or child exit closes
the waiter deterministically.

Before an app-server launch or resume is registered as ready, Mosaico reads all
pages of the native `model/list` catalog and validates the exact model and
reasoning effort resolved by `thread/start` or `thread/resume`. Matching is
literal. An absent, duplicate, unsupported, malformed, or unavailable native
capability rejects admission and terminates the unregistered child; there are
no aliases or fallback models.

Every fresh daemon-owned managed-RPC turn, whether opened by an inbox
event or a direct spawn prompt, writes one generation-fenced
`native_turn_attempts` row. The row begins as `started` and may finalize exactly
once as `completed`, `failed`, `interrupted`, `rejected_before_start`,
`child_exited`, or `unknown_reconciled`. A daemon restart resolves any open row
to `unknown_reconciled`; uncertainty never causes turn replay. Diagnostic text
is credential-scrubbed and bounded before persistence.

This outcome ledger is not presence and is not an acceptance receipt. Presence
continues to expose only `working`, `idle`, `suspended`, and `offline`.
Work-start reactions acknowledge accepted delivery separately. Session-picker
and hook context may show the latest terminal failure alongside the canonical
presence state.
