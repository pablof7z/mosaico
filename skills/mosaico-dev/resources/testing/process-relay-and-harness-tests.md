# Process, relay, and harness tests

Mosaico's defining risks cross process and fabric boundaries. These tests prove
the exact binary, daemon, supervisors, native executables, and relays rather
than an in-process approximation.

## Exact binary rule

Rust integration and BDD targets use:

```rust
env!("CARGO_BIN_EXE_mosaico")
```

Never search `PATH`, invoke a nested build, or fall back to an installed Mosaico
binary. Set `MOSAICO_BIN` only where the daemon-spawn contract requires the
exact test binary.

The test must fail if the binary under test cannot be launched. A host install
must not make the test accidentally pass.

## Process ownership

Each world or test owns:

- exact child handles or PIDs;
- private homes, config, sockets, logs, and workspaces;
- a bounded readiness check;
- orderly stop, kill fallback, wait, and cleanup;
- failure output that identifies the first broken boundary.

Never kill by bare process name. Mosaico daemon and PTY supervisors use the same
binary; broad killing can destroy the session behavior under test.

## Relay choice

Use `nak serve` when plain Nostr event flow is sufficient. It is cheap and
leaves no NIP-29 group state.

Use external Croissant when the claim requires NIP-29 create/edit/member state,
relay-signed group projections, or cross-backend discovery. Supply it through
`NIP29_RELAY_BIN`. Mosaico does not build or own Croissant as product
infrastructure.

[The CI workflow](../../../../.github/workflows/ci.yml) defines the
Croissant, Go, and `nak` versions used for deterministic relay tests.

Use ephemeral loopback ports and isolated relay data. Readiness means a bounded
connection succeeds and the child remains alive, not that a fixed delay
elapsed.

## Independent relay witnesses

When proving publication or cross-backend discovery, query the relay
independently with `nak` or observe from another isolated backend. Do not accept
the publishing backend's local store as proof that the relay accepted or
shared the event.

Correlate:

- author public key;
- event kind and relevant tags;
- target channel or session;
- event identifier when delivery is under examination;
- receiving harness capture or public command result.

Do not print private keys while producing this evidence.

## Harness shims

A deterministic harness shim is a process boundary double. It may record:

- exact argv;
- selected profile;
- working directory and allowed environment metadata;
- prompts or delivered input;
- lifecycle start, resume, and exit;
- controlled protocol responses.

It must not implement Mosaico's routing or identity decision. If the shim
chooses the expected result on Mosaico's behalf, the test becomes circular.

Use real provider processes only in the opt-in live tier.

## Daemon and supervisor evidence

Assert product-relevant process invariants:

- one configured backend socket has one daemon owner;
- concurrent clients converge on the daemon;
- version replacement targets the daemon without reaping supervisors;
- an admitted runtime's exact endpoint receives addressed input;
- cleanup leaves no owned process or socket.

### Isolated-home teardown (mandatory)

Detached daemons and PTY supervisors intentionally survive ordinary production
`daemon stop` / restart so live sessions reattach. Isolated tests and labs must
**not** leave that fleet behind:

1. Set `MOSAICO_REAP_SESSIONS_ON_STOP=1` on every test/lab daemon so orderly
   shutdown reaps supervisors owned by that `$MOSAICO_HOME`.
2. Harness `Drop` / scenario teardown must still call
   `mosaico::pty::reap_home_supervisors()` and force-kill any daemon whose
   `/proc/PID/environ` lists the exact home path.
3. Scavenge processes whose executable is a **deleted** binary under `/tmp/`
   (classic TempDir leak after a SIGKILL'd test run). Never kill by bare
   binary name — that reaps the operator's live fleet.

If a scenario ends with a `mosaico daemon` or `__pty-supervisor` still running
under a deleted `/tmp` path, teardown is wrong; fix the harness, do not paper
over it with a broader `pkill`.

Detailed race mechanics belong in integration tests. Product-readable outcomes
belong in the small black-box contract suite only when they pass its admission
rule. Schedule permutations belong in seeded fault tests.

## Failure artifacts

The BDD world copies failed sandboxes to
`target/bdd-artifacts/<scenario>/`. Process tests should likewise retain or
print bounded log tails when startup, readiness, or delivery fails.

Artifacts must identify binary path, relay URL, backend name, command, exit
status, and relevant logs. Scrub Nostr secrets and provider credentials.

## Commands

```sh
just test-local-relay
NIP29_RELAY_BIN=/absolute/path/to/croissant just test-local-nip29
NIP29_RELAY_BIN=/absolute/path/to/croissant just test-behavior-contracts
```

Use the narrowest command while developing, then run every owning deterministic
suite before handoff.
