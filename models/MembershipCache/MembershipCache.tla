--------------------------- MODULE MembershipCache ---------------------------
\* M-08: organization membership cached per replica, and organization summaries in a shared row.
\* Guards: rust/crates/baukit-suite/src/platform/plan_organization.rs
\* Mutant: models/MembershipCache/MembershipCache.tla: `(Design # "fixed" \/ x.epoch = epoch[r])` -> `(Design # "fixed" \/ TRUE)`
\* Mutant: models/MembershipCache/MembershipCache.tla: `ELSE [rev |-> e, until |-> 0]` -> `ELSE NoRow` with MembershipCache_organization_fixed
\* Mutant: models/MembershipCache/MembershipCache.tla: `row'.rev <= sum[r].rev` -> `TRUE` with MembershipCache_organization_fixed
\* Synced: c8142edd7d763f8a5c7b2fda9d6c9cea47b09151
(* Organization membership cached per replica, a hub that removes members or
   changes their role, and optional event delivery. All replicas share one
   cached summary of the organization, which the hub suspends and resumes. See README.md for the
   mapping to baukit-suite plan_organization.rs. *)
EXTENDS Naturals

CONSTANTS
    Replicas,
    TTL,        \* ORGANIZATION_CACHE_TTL_SECONDS in ticks
    MaxTime,
    MaxOrgRev,  \* newest revision of the organization at the hub
    Parts,      \* "member", "organization": the steps this config takes
    Design      \* "current", "fixed", or "naive" (fixed without the epoch check)

ASSUME Design \in {"current", "naive", "fixed"}
ASSUME Parts \subseteq {"member", "organization"}

None == "none"
NoRow == [rev |-> 0, until |-> 0]
NoSummary == [rev |-> 0, busy |-> FALSE]
NoRead == [member |-> FALSE, role |-> None, epoch |-> 0, busy |-> FALSE]

VARIABLES
    now,
    member,      \* hub: the subject is a member of the organization
    role,        \* hub: "member" or "billing"
    removedAt,   \* hub: time of the removal (meaningful when ~member)
    until,       \* replica -> cached membership valid while now < until (0 = none)
    cRole,       \* replica -> role stored with the cache entry
    epoch,       \* replica -> evictions applied so far
    rd,          \* replica -> hub read in flight
    undelivered, \* replica -> a membership or role event not yet delivered
    delivered,   \* replica -> an event about the current hub state was delivered
    lateGrant,   \* granted after removal + TTL
    evictedGrant,\* granted after a removal or role event reached the replica
    removedGrant,\* granted after the removal event reached the replica
    billingGrant,\* granted to a Billing-role member
    orgRev,      \* hub: revision of the organization; even ones are suspended
    orgSeen,     \* newest revision an organization event brought to a product
    row,         \* the summary every replica reads, NoRow when there is none
    sum,         \* replica -> summary in flight
    oldSummary   \* a request got a revision older than an event before it

vars == <<now, member, role, removedAt, until, cRole, epoch, rd, undelivered,
          delivered, lateGrant, evictedGrant, removedGrant, billingGrant,
          orgRev, orgSeen, row, sum, oldSummary>>

Init ==
    /\ now = 0
    /\ member = TRUE /\ role = "member" /\ removedAt = 0
    /\ until = [r \in Replicas |-> 0]
    /\ cRole = [r \in Replicas |-> None]
    /\ epoch = [r \in Replicas |-> 0]
    /\ rd = [r \in Replicas |-> NoRead]
    /\ undelivered = [r \in Replicas |-> FALSE]
    /\ delivered = [r \in Replicas |-> FALSE]
    /\ lateGrant = FALSE /\ evictedGrant = FALSE /\ removedGrant = FALSE
    /\ billingGrant = FALSE
    /\ orgRev = 1 /\ orgSeen = 0
    /\ row = NoRow
    /\ sum = [r \in Replicas |-> NoSummary]
    /\ oldSummary = FALSE

Hub == <<member, role, removedAt>>
Flags == <<lateGrant, evictedGrant, removedGrant, billingGrant>>
Organization == <<orgRev, orgSeen, row, sum, oldSummary>>
Membership == <<member, role, removedAt, until, cRole, epoch, rd, undelivered,
                delivered, lateGrant, evictedGrant, removedGrant, billingGrant>>

\* Requests are much shorter than the TTL: time does not pass while a hub
\* read is in flight.
Tick ==
    /\ now < MaxTime
    /\ \A r \in Replicas : ~rd[r].busy
    /\ now' = now + 1
    /\ UNCHANGED <<member, role, removedAt, until, cRole, epoch, rd, undelivered,
                   delivered, Flags,
                   Organization>>

\* organization.membership_changed / role change at the hub; the event goes to
\* every replica.
Emit ==
    /\ undelivered' = [r \in Replicas |-> TRUE]
    /\ delivered' = [r \in Replicas |-> FALSE]

Remove ==
    /\ member
    /\ member' = FALSE /\ removedAt' = now
    /\ Emit
    /\ UNCHANGED <<now, role, until, cRole, epoch, rd, Flags,
                   Organization>>

ChangeRole ==
    /\ member /\ role = "member"
    /\ role' = "billing"
    /\ Emit
    /\ UNCHANGED <<now, member, removedAt, until, cRole, epoch, rd, Flags,
                   Organization>>

\* Event delivery. The epoch counts events the replica received. Current: no
\* public evict exists, so the product cannot act on the event. Fixed:
\* evict(org, subject) drops the entry.
DeliverEvent(r) ==
    /\ undelivered[r]
    /\ undelivered' = [undelivered EXCEPT ![r] = FALSE]
    /\ delivered' = [delivered EXCEPT ![r] = TRUE]
    /\ epoch' = [epoch EXCEPT ![r] = @ + 1]
    /\ until' = IF Design # "current" THEN [until EXCEPT ![r] = 0] ELSE until
    /\ UNCHANGED <<now, member, role, removedAt, cRole, rd, Flags,
                   Organization>>

\* afterEvent: the decision was made after the event reached the replica (a
\* hub read that started before delivery may still answer with the old state).
Grant(r, gRole, afterEvent) ==
    /\ lateGrant' = (lateGrant \/ (~member /\ now > removedAt + TTL))
    /\ evictedGrant' = (evictedGrant \/
                        (afterEvent /\ delivered[r] /\ (~member \/ role = "billing")))
    /\ removedGrant' = (removedGrant \/ (afterEvent /\ delivered[r] /\ ~member))
    /\ billingGrant' = (billingGrant \/ gRole = "billing")

\* Fixed: require_role(Member) checks the role is_member returns.
Allows(gRole) == Design = "current" \/ gRole = "member"

\* A request on replica r with a fresh cache entry: is_member returns true.
CachedRequest(r) ==
    /\ now < until[r]
    /\ IF Allows(cRole[r]) THEN Grant(r, cRole[r], TRUE) ELSE UNCHANGED Flags
    /\ UNCHANGED <<now, member, role, removedAt, until, cRole, epoch, rd,
                   undelivered, delivered,
                   Organization>>

\* Cache miss: hub_member reads the hub (an await).
StartRead(r) ==
    /\ now >= until[r]
    /\ ~rd[r].busy
    /\ rd' = [rd EXCEPT ![r] = [member |-> member, role |-> role,
                                 epoch |-> epoch[r], busy |-> TRUE]]
    /\ UNCHANGED <<now, member, role, removedAt, until, cRole, epoch,
                   undelivered, delivered, Flags,
                   Organization>>

\* The read returns: a member is cached for TTL and granted. Fixed: the entry
\* is stored only if no eviction ran since the read started. Without that
\* check ("naive"), a read that raced an eviction re-caches the removed
\* member for a full TTL.
FinishRead(r) ==
    /\ rd[r].busy
    /\ LET x == rd[r]
           store == x.member /\ (Design # "fixed" \/ x.epoch = epoch[r])
       IN /\ until' = IF store THEN [until EXCEPT ![r] = now + TTL] ELSE until
          /\ cRole' = IF store THEN [cRole EXCEPT ![r] = x.role] ELSE cRole
          /\ IF x.member /\ Allows(x.role) THEN Grant(r, x.role, x.epoch = epoch[r]) ELSE UNCHANGED Flags
    /\ rd' = [rd EXCEPT ![r] = NoRead]
    /\ UNCHANGED <<now, member, role, removedAt, epoch, undelivered, delivered,
                   Organization>>

\* The hub suspends or resumes the organization and sends an event with the
\* new revision.
ChangeOrganization ==
    /\ orgRev < MaxOrgRev
    /\ orgRev' = orgRev + 1
    /\ UNCHANGED <<now, Membership, orgSeen, row, sum, oldSummary>>

\* The event for revision e reaches one replica, late, twice or out of order.
\* Fixed: an older row becomes an expired one that keeps the revision.
\* Otherwise the event deletes the row. The replica also drops the members of
\* the organization that it cached.
DeliverOrganization(r, e) ==
    /\ e \in 1..orgRev
    /\ orgSeen' = IF e > orgSeen THEN e ELSE orgSeen
    /\ row' = IF Design # "fixed" THEN NoRow
              ELSE IF row.rev >= e THEN row
              ELSE [rev |-> e, until |-> 0]
    /\ IF "member" \in Parts
       THEN /\ epoch' = [epoch EXCEPT ![r] = @ + 1]
            /\ until' = [until EXCEPT ![r] = 0]
       ELSE UNCHANGED <<epoch, until>>
    /\ UNCHANGED <<now, member, role, removedAt, cRole, rd, undelivered,
                   delivered, Flags, orgRev, sum, oldSummary>>

CachedSummary(r) ==
    /\ now < row.until
    /\ oldSummary' = (oldSummary \/ row.rev < orgSeen)
    /\ UNCHANGED <<now, Membership, orgRev, orgSeen, row, sum>>

\* The hub answers, and the answer travels. Time may pass until it arrives.
StartSummary(r) ==
    /\ ~sum[r].busy
    /\ sum' = [sum EXCEPT ![r] = [rev |-> orgRev, busy |-> TRUE]]
    /\ UNCHANGED <<now, Membership, orgRev, orgSeen, row, oldSummary>>

StoredSummary(rev) ==
    IF rev > row.rev \/ (rev = row.rev /\ now + TTL > row.until)
    THEN [rev |-> rev, until |-> now + TTL] ELSE row

\* The caller gets the summary it pulled. Fixed: only when the row holds
\* nothing newer, otherwise it asks the hub again or fails.
AnswersSummary(r) == Design # "fixed" \/ row'.rev <= sum[r].rev

FinishSummary(r) ==
    /\ sum[r].busy
    /\ row' = StoredSummary(sum[r].rev)
    /\ oldSummary' = (oldSummary \/ (AnswersSummary(r) /\ sum[r].rev < orgSeen))
    /\ sum' = [sum EXCEPT ![r] = NoSummary]
    /\ UNCHANGED <<now, Membership, orgRev, orgSeen>>

MemberStep ==
    /\ "member" \in Parts
    /\ \/ Remove \/ ChangeRole
       \/ \E r \in Replicas :
            DeliverEvent(r) \/ CachedRequest(r) \/ StartRead(r) \/ FinishRead(r)

OrganizationStep ==
    /\ "organization" \in Parts
    /\ \/ ChangeOrganization
       \/ \E r \in Replicas :
            \/ CachedSummary(r) \/ StartSummary(r) \/ FinishSummary(r)
            \/ \E e \in 1..MaxOrgRev : DeliverOrganization(r, e)

Next == Tick \/ MemberStep \/ OrganizationStep

Spec == Init /\ [][Next]_vars

(* Invariants *)

\* Removed(s, o) and now - t_remove > TTL implies not granted.
NoGrantAfterTTL == ~lateGrant

\* With event-driven eviction, removal (or a role change away from Member)
\* implies not granted once the event reached the replica.
NoGrantAfterEvent == ~evictedGrant

\* The same, for removal alone (the F-39 eviction gap without the role gap).
NoGrantAfterRemovalEvent == ~removedGrant

\* A Billing-role member never passes require_role(Member).
BillingNeverGranted == ~billingGrant

\* After an organization event reached any replica, no request on any replica
\* gets an older revision, so a suspended organization keeps no feature.
NoOldSummaryAfterEvent == ~oldSummary

=============================================================================
