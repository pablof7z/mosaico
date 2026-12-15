--------------------- MODULE MultiDaemonGroupAuthority ---------------------
EXTENDS FiniteSets

(*
 * Formal model of two Mosaico daemons sharing one Croissant NIP-29 group.
 *
 * Maps directly to:
 *   - src/fabric_provider/readiness.rs          (ensure_channel_ready_inner)
 *   - src/fabric_provider/group_state.rs        (group_snapshot, relay_group_snapshot)
 *   - src/group_snapshot.rs                     (GroupSnapshot::is_complete)
 *   - src/nostr_runtime/demands.rs              (fetch_group_events + MemoryDatabase eviction)
 *   - src/daemon/server/group_records/root_names.rs (relay-admin-only rename gate)
 *   - Croissant reject_event.go / process_event.go  (write gate & 9008 no-tombstone delete)
 *)

CONSTANTS
    Daemons,              \* e.g. {"d1", "d2"}
    AllowExactRevocation  \* FALSE in fixed design; TRUE reproduces digdig 54505 bug

VARIABLES
    \* Shared Croissant relay state for one group
    relayExists,          \* BOOLEAN: group exists on relay
    relayAdmins,          \* SUBSET Daemons: relay-reported kind:39001 admin keys
    relayMembers,         \* SUBSET Daemons: relay-reported kind:39002 member keys
    relayDeletedOnce,     \* BOOLEAN: group was deleted via 9008 (to bound state space)
    \* Historical witness: daemons ever granted admin on the current group incarnation
    everAdmin,            \* SUBSET Daemons
    \* Host-local state per daemon
    localManaged,         \* [Daemons -> BOOLEAN]: local state.db is_managed_channel bit
    viewExists,           \* [Daemons -> BOOLEAN]: cached 39000 in local MemoryDatabase/view
    viewRosterComplete,   \* [Daemons -> BOOLEAN]: 39001 & 39002 observed (is_complete)
    viewAdmins,           \* [Daemons -> SUBSET Daemons]: cached 39001 admins
    lastLiveFetchEmpty    \* [Daemons -> BOOLEAN]: last live fetch got affirmative empty EOSE

vars == <<relayExists, relayAdmins, relayMembers, relayDeletedOnce, everAdmin,
          localManaged, viewExists, viewRosterComplete, viewAdmins, lastLiveFetchEmpty>>

TypeOK ==
    /\ relayExists \in BOOLEAN
    /\ relayAdmins \subseteq Daemons
    /\ relayMembers \subseteq Daemons
    /\ relayAdmins \subseteq relayMembers
    /\ relayDeletedOnce \in BOOLEAN
    /\ everAdmin \subseteq Daemons
    /\ localManaged \in [Daemons -> BOOLEAN]
    /\ viewExists \in [Daemons -> BOOLEAN]
    /\ viewRosterComplete \in [Daemons -> BOOLEAN]
    /\ viewAdmins \in [Daemons -> SUBSET Daemons]
    /\ lastLiveFetchEmpty \in [Daemons -> BOOLEAN]

Init ==
    /\ relayExists = FALSE
    /\ relayAdmins = {}
    /\ relayMembers = {}
    /\ relayDeletedOnce = FALSE
    /\ everAdmin = {}
    /\ localManaged = [d \in Daemons |-> FALSE]
    /\ viewExists = [d \in Daemons |-> FALSE]
    /\ viewRosterComplete = [d \in Daemons |-> FALSE]
    /\ viewAdmins = [d \in Daemons |-> {}]
    /\ lastLiveFetchEmpty = [d \in Daemons |-> FALSE]

\* Daemon d runs 9007 create-group + 9002 lock-closed on an absent group.
CreateGroup(d) ==
    /\ ~relayExists
    /\ ~relayDeletedOnce
    /\ relayExists' = TRUE
    /\ relayAdmins' = {d}
    /\ relayMembers' = {d}
    /\ everAdmin' = {d}
    /\ lastLiveFetchEmpty' = [lastLiveFetchEmpty EXCEPT ![d] = FALSE]
    /\ UNCHANGED <<relayDeletedOnce, localManaged, viewExists, viewRosterComplete, viewAdmins>>

\* An existing relay admin grants another daemon admin (e.g. federation / operator add).
GrantPeerAdmin(actor, target) ==
    /\ relayExists
    /\ actor \in relayAdmins
    /\ target \notin relayAdmins
    /\ relayAdmins' = relayAdmins \cup {target}
    /\ relayMembers' = relayMembers \cup {target}
    /\ everAdmin' = everAdmin \cup {target}
    /\ UNCHANGED <<relayExists, relayDeletedOnce, localManaged, viewExists,
                   viewRosterComplete, viewAdmins, lastLiveFetchEmpty>>

\* Daemon d runs channel_init or wipes state.db, toggling local is_managed_channel.
ToggleLocalManaged(d) ==
    /\ localManaged' = [localManaged EXCEPT ![d] = ~localManaged[d]]
    /\ UNCHANGED <<relayExists, relayAdmins, relayMembers, relayDeletedOnce, everAdmin,
                   viewExists, viewRosterComplete, viewAdmins, lastLiveFetchEmpty>>

\* Daemon d wipes state.db and restarts with an empty local view.
WipeLocalDb(d) ==
    /\ localManaged' = [localManaged EXCEPT ![d] = FALSE]
    /\ viewExists' = [viewExists EXCEPT ![d] = FALSE]
    /\ viewRosterComplete' = [viewRosterComplete EXCEPT ![d] = FALSE]
    /\ viewAdmins' = [viewAdmins EXCEPT ![d] = {}]
    /\ lastLiveFetchEmpty' = [lastLiveFetchEmpty EXCEPT ![d] = FALSE]
    /\ UNCHANGED <<relayExists, relayAdmins, relayMembers, relayDeletedOnce, everAdmin>>

\* Daemon d observes partial 39000 metadata before 39001/39002 arrive.
ObservePartialMetadata(d) ==
    /\ relayExists
    /\ viewExists' = [viewExists EXCEPT ![d] = TRUE]
    /\ viewRosterComplete' = [viewRosterComplete EXCEPT ![d] = FALSE]
    /\ viewAdmins' = [viewAdmins EXCEPT ![d] = {}]
    /\ lastLiveFetchEmpty' = [lastLiveFetchEmpty EXCEPT ![d] = FALSE]
    /\ UNCHANGED <<relayExists, relayAdmins, relayMembers, relayDeletedOnce, everAdmin, localManaged>>

\* Daemon d observes complete 39000+39001+39002 records from the relay.
ObserveCompleteSnapshot(d) ==
    /\ relayExists
    /\ viewExists' = [viewExists EXCEPT ![d] = TRUE]
    /\ viewRosterComplete' = [viewRosterComplete EXCEPT ![d] = TRUE]
    /\ viewAdmins' = [viewAdmins EXCEPT ![d] = relayAdmins]
    /\ lastLiveFetchEmpty' = [lastLiveFetchEmpty EXCEPT ![d] = FALSE]
    /\ UNCHANGED <<relayExists, relayAdmins, relayMembers, relayDeletedOnce, everAdmin, localManaged>>

\* Daemon d runs readiness admin reconciliation.
\* When AllowExactRevocation = FALSE (fixed), reconciliation is strictly additive.
\* When AllowExactRevocation = TRUE (broken digdig 54505 behavior), a daemon with
\* localManaged[d] = TRUE strips every foreign admin not in its own required set {d}.
ReconcileAdmins(d) ==
    /\ relayExists
    /\ d \in relayAdmins
    /\ IF AllowExactRevocation /\ localManaged[d]
       THEN /\ relayAdmins' = {d}
            /\ relayMembers' = relayMembers \ (relayAdmins \ {d})
       ELSE /\ relayAdmins' = relayAdmins \cup {d}
            /\ relayMembers' = relayMembers \cup {d}
    /\ UNCHANGED <<relayExists, relayDeletedOnce, everAdmin, localManaged,
                   viewExists, viewRosterComplete, viewAdmins, lastLiveFetchEmpty>>

\* An admin deletes the group via kind:9008 (Croissant emits no tombstone, so
\* other daemons' views initially retain stale ghosts until a live relay fetch).
DeleteGroup(d) ==
    /\ relayExists
    /\ d \in relayAdmins
    /\ relayExists' = FALSE
    /\ relayAdmins' = {}
    /\ relayMembers' = {}
    /\ relayDeletedOnce' = TRUE
    /\ everAdmin' = {}
    /\ UNCHANGED <<localManaged, viewExists, viewRosterComplete, viewAdmins, lastLiveFetchEmpty>>

\* Daemon d executes fetch_group_events (live one-shot REQ until EOSE).
\* On affirmative empty EOSE, stale MemoryDatabase/view entries are evicted.
LiveRelayFetch(d) ==
    IF relayExists
    THEN /\ viewExists' = [viewExists EXCEPT ![d] = TRUE]
         /\ viewRosterComplete' = [viewRosterComplete EXCEPT ![d] = TRUE]
         /\ viewAdmins' = [viewAdmins EXCEPT ![d] = relayAdmins]
         /\ lastLiveFetchEmpty' = [lastLiveFetchEmpty EXCEPT ![d] = FALSE]
         /\ UNCHANGED <<relayExists, relayAdmins, relayMembers, relayDeletedOnce, everAdmin, localManaged>>
    ELSE /\ viewExists' = [viewExists EXCEPT ![d] = FALSE]
         /\ viewRosterComplete' = [viewRosterComplete EXCEPT ![d] = FALSE]
         /\ viewAdmins' = [viewAdmins EXCEPT ![d] = {}]
         /\ lastLiveFetchEmpty' = [lastLiveFetchEmpty EXCEPT ![d] = TRUE]
         /\ UNCHANGED <<relayExists, relayAdmins, relayMembers, relayDeletedOnce, everAdmin, localManaged>>

Next ==
    \/ \E d \in Daemons : CreateGroup(d)
    \/ \E a, t \in Daemons : a # t /\ GrantPeerAdmin(a, t)
    \/ \E d \in Daemons : ToggleLocalManaged(d)
    \/ \E d \in Daemons : WipeLocalDb(d)
    \/ \E d \in Daemons : ObservePartialMetadata(d)
    \/ \E d \in Daemons : ObserveCompleteSnapshot(d)
    \/ \E d \in Daemons : ReconcileAdmins(d)
    \/ \E d \in Daemons : DeleteGroup(d)
    \/ \E d \in Daemons : LiveRelayFetch(d)

Spec == Init /\ [][Next]_vars

(* --- Safety Invariants --- *)

\* While a group exists, no daemon's reconciliation may ever evict an admin
\* that the relay already reported as an admin.
NoForeignAdminEviction ==
    relayExists => (everAdmin \subseteq relayAdmins)

\* After an affirmative empty live fetch, a daemon's local view never retains
\* a ghost of the deleted group.
NoGhostAfterLiveFetch ==
    \A d \in Daemons : lastLiveFetchEmpty[d] => ~viewExists[d]

=============================================================================
