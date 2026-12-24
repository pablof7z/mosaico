# Session State

Every user-facing session surface uses one normalized state. Runtime facts stay
below this boundary and must not appear in agent-facing output.

| State | Contract |
|---|---|
| `working` | The session is online and mid-turn. |
| `idle` | The session is online, between turns, and Mosaico can automatically drive its attention. |
| `suspended` | The session is online and between turns, but has no live automatic-delivery path. Mentions remain queued until manual resume. |
| `offline` | The session is not live. |

The owning host is authoritative because it alone can classify runtime,
mid-turn activity, and automatic delivery together. Every local surface uses
the same lifecycle projection. The presence publisher signs that projection as
a kind:30315 lease for remote observers; it does not own a second state machine.

For terminal sessions, automatic delivery pastes a prompt to wake an idle
session. While a session is working, directed mentions stay in its inbox for
the next harness hook. If any remain when the turn ends, automatic delivery
checks the inbox again to wake the now-idle session.

Fresh peer status is authoritative. A clean session end publishes `offline`
immediately, while NIP-40 expiration makes an unrefreshed state `offline` for
every viewer. Lease renewals refresh liveness without advancing the semantic
`updated_at` clock; only a title, activity, slug, or normalized-state change
produces a presence delta.

Heartbeat therefore has one role: renew an expiring signed remote lease. It is
not proof of work, idleness, progress, or successful delivery. Local runtime
lifecycle remains authoritative on the owning host; an unrenewed remote lease
expires to `offline`.

Local and remote observation intentionally differ during a partition: the
owning daemon can still know its runtime is live while remote viewers must mark
the expired lease offline. The signed lease carries `state-since`; rendered
`since` age is that semantic transition age, never the lease-renewal observation
time.

Native RPC outcomes are a separate local diagnostic ledger. A failed,
interrupted, rejected, or uncertain turn may be rendered beside a session, but
it never changes the four-state presence contract.

## Managed runtime lifecycle

The public state above is a projection, not the lifecycle store. A managed
session separately records its runtime incarnation, presentation, work state,
recovery authority, and per-channel fabric standing:

- `headed` means at least one client is attached to the PTY supervisor.
  Losing the last client only makes the still-running runtime `headless`; it
  does not unwrap or terminate the PTY child.
- A headless runtime becomes eviction-eligible only when it is idle and has no
  pending delivery. Ten minutes of that true inactivity conditionally stops
  the same runtime incarnation. Reattachment, a turn start, or accepted work
  cancels the old deadline.
- A hosted, resumable runtime (headed or headless) may also arm voluntary
  turn-end sleep (`mosaico my session sleep --self [--wake-in <dur>]`). Once
  its current turn settles and no inbox work is pending, the daemon stops that
  generation (`self_sleep`) without revoking identity, channel memberships, or
  resume authority. Any optional wake-up timer is generation-fenced and
  auto-cancelled if the session wakes early; otherwise it resumes the session
  headless and injects a `<mosaico-wakeup>` notice.
- A stopped, evicted, crashed, or resumed runtime retains its complete joined
  channel set. Runtime lifecycle never means leave, including a clean child
  exit. On restart the same durable session identity republishes and reconciles
  standing for every recorded route.
- Fabric standing and the recorded channel routes represent the same durable
  membership intent at different layers. Only an explicit leave, revoke/forget,
  archive removal, or failed-admission cleanup removes a route. An explicit
  leave removes the route first, keeping `member` standing as durable
  relay-removal work. It then publishes the session's narrowed or expiring
  status while the session is still a relay member, since a NIP-29 relay
  refuses a non-member's write. Finally it removes relay membership; a failed
  removal restores the route. When a native
  locator exists, recovery also resumes that harness conversation; without one
  it starts a fresh harness conversation under the same durable identity.
- Explicit forget or revoke is the destructive boundary. It removes recovery
  authority locally in one transaction and makes every recorded standing
  removal immediately due; unconfirmed relay removals remain durable retry
  work. Ordinary exit and eviction do not revoke recovery or membership.

Relay membership outlives the runtime, so a channel roster accumulates every
session that ever joined. Public surfaces therefore report presence, not
membership, with one rule for local and remote sessions alike: a member is
*present* in a channel while it has an active heartbeat there. The heartbeat
is the session status event: it carries a NIP-40 expiration of now + TTL, is
renewed every `PRESENCE_LEASE_RENEWAL_SECS`, is replaced by an expiring status
on close, and drops out of the view when it expires. Local lifecycle decides
only what this daemon publishes, never what it counts, so a new session
appears once its first heartbeat lands and a crashed one disappears at TTL
expiry. A status without an expiration is not a heartbeat. Agent counts
(`channel list`, fabric context `agents=`), fabric member lists (`<members>`,
including the human render in `who`), presence rows, and `who`'s
other-workspaces summary all use that fact; the viewer's own row is always
shown. The rule governs agents; a member with no agent identity (a human)
is listed whenever it is on the roster. Local lifecycle may relabel a present member's state but never makes
it present. In turn deltas, a heartbeat that lapses without a closing status
is announced as going offline, like a graceful close; membership is
unchanged, so it is not a departure. The `who` snapshot rows are this host's
running sessions plus other current relay statuses; a stopped local session
gets no row. A channel whose ancestry the group view has not yet delivered (as
while a restarted daemon rehydrates) is not yet known: `who` omits it rather
than failing. Dormant members keep membership and exact p-tag resume; they are
simply not reported. `who --expired` lists stopped local sessions that have a
native resume locator.

Every deadline and runtime endpoint is fenced by the runtime/lifecycle
generation that created it. Supervisors persist exit reports before notifying
the daemon. A daemon restart replays those reports, reconciles a reserved
`stopping` transition, and resumes deadline processing without treating an
unavailable supervisor probe as proof that a session is headless. Probe or
control loss instead sets presentation to `unavailable`, clears the idle
deadline, and leaves the runtime running. All admitted-runtime termination
requests pass through one coordinator: automatic PTY termination requires the
supervisor to atomically confirm zero attached clients at the expected epoch,
while explicit operator kill/forget is allowed to stop an attached runtime.

The unavoidable distributed limit is abrupt host or network loss. A remote
viewer retains the last published state until expiration because, without a new
trusted signal, it cannot distinguish a partition from a silent host sooner.
