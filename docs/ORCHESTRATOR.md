# Synchronization Orchestrator

## Purpose
Coordinate account-scoped synchronization from consolidated evidence through analysis, execution and confirmation.

## Responsibilities
Own admission, worker lifecycle, pending work, ordered dispatch, audit scheduling and publication of synchronization state. Coordinate recovery and reject obsolete evidence or results.

## Boundaries
Analyzer decides; Operations executes; Inventory persists; Detectors collect and consolidate evidence. The Orchestrator coordinates these responsibilities without duplicating their policies.

## Principles
Preserve account, root and session isolation. Idle workers do not prove convergence. Confirmation requires current, sufficient evidence and verified effects. Uncertainty and pending work must remain distinguishable from confirmed synchronization. Observability must not change functional decisions.

Implementation contracts and scheduling details belong in Rustdoc and tests.

## Account policy and deletion consent

The coordinator restricts executable plans to the configured synchronization direction and deletion policy before admitting effects. The executor enforces direction and deletion restrictions during execution and recovery as well. A one-way policy may deliberately preserve destination-only changes; audits identify policy-ignored records separately from equivalent replicas.

Deletion review is account- and session-scoped. Consent covers only the displayed current item evidence and proposed target. Changed evidence, scope replacement and restart invalidate pending review IDs; a later revision of a remote file with the same content, name and folder is not changed evidence. A declined request preserves the destination. Unrelated work continues while review is pending. An admitted durable intent retains its ordinary conditional recovery semantics; consent never bypasses execution preconditions or recoverable trash requirements.

A session that belongs to one of several selected folders asks the others, through `neighbors`, before it proposes a deletion or lets an item leave its scope. In such a session, what comes back changed after a deletion that both sides confirmed is a new item, not a conflict with the copy in the trash. An account with a single folder has no neighbors and decides exactly as described above. See [selected folders](SYNCHRONIZATION_API.md#selected-folders).

## Verifications that stop

A verification can stop without an error while the account is neither confirmed nor working. The orchestrator watches for the lack of progress, not for a total duration, and ignores states that already have an explanation: running or queued work, a pause, a source being retried, a question to the user or a policy that keeps an item waiting. It then requests one complete new reading of both sides. If the verification stops again, it is published as unfinished and only the user, or new evidence, continues it. A new reading replaces evidence only: it never answers a review, clears a failed execution or authorizes an effect. Every occurrence is recorded, because it reveals a defect elsewhere.
