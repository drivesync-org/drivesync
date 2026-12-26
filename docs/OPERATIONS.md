# Synchronization Operations

## Purpose
Execute admitted synchronization decisions safely and report their verified or uncertain effects.

## Responsibilities
Own operation execution, transfer integrity, recoverable trash, conflict publication, execution journaling and recovery of interrupted or uncertain effects. Select the appropriate provider executor.

## Boundaries
Analyzer determines decisions, Orchestrator coordinates admission and dispatch, Inventory persists durable evidence. Operations must not silently reinterpret synchronization policy.

## Safety principles
Preserve account and root isolation, validate preconditions, and protect existing data during publication. Never permanently delete files or directories; refuse when recoverable trash is unavailable. Verify integrity independently of weak provider comparison evidence. Preserve recovery evidence across interruptions; uncertain effects must not be reported as confirmed. Unsupported providers must not fall back to another provider.

The user keeps working while an effect is sent. Recovery compares the provider with the local evidence recorded when the effect was sent, never with the current item: what was edited, moved or deleted here since is a later change, planned from the baseline the effect leaves. A creation that did not reach the provider is abandoned when its item changed, so the current one is sent instead.

Implementation contracts, journal protocols and instrumentation belong in Rustdoc and tests.

## Local deletion boundary

A local deletion is the confirmed absence of a previously synchronized incarnation from the synchronized local tree. Its destination outside that tree, desktop-trash state and external removal mechanism do not determine reconciliation. Complete readable scope evidence must exclude internal moves and renames; unavailable roots, unreadable paths and incomplete captures suspend deletion admission.

Operations revalidate scoped absence and the pinned root before provider trash and during recovery. Missing local ancestors may retain their verified historical parent association only for deletion and its confirmed tombstone. Remote changes, authorization, selected direction, explicit deletion consent and provider conditional-write checks remain mandatory. DriveSync itself only performs recoverable trash operations. A folder deleted in the provider takes its content along, so a local removal accepts trashed remote ancestors, and an unchanged revision, only for an item that is itself trashed. Google gives no strong digest for some files, and the content of a trashed one is not read again: it is still the confirmed content when the size is the same and the file was last modified before that confirmation. For a deletion already confirmed, a missing digest is no sign of a change.

Refusing a deletion requests recovery of both replicas. Restore missing local ancestors before children, preserve each item’s confirmed local representation, and conditionally untrash the original provider identity. A refused descendant protects its ancestors. Recovery must never overwrite a newly occupied path, silently recreate a different remote identity, or suppress genuine concurrent changes. Explicit recovery is independent of the direction selected for automatic synchronization. A reference holds nothing without its remote item, and only the running session knows of the refusal, so disconnecting the account first waits for the references that are still returning, unless they stop making progress.

Dropbox restores files but not folders. There, and only for folders, recovery creates a folder at the confirmed place, only while its name is free, and records the new identity for the same local folder. Items deleted with the old folder still record it; they belong to the new one while no record holds the old identity and their local folder is the one confirmed with the new one. Files keep their original identity.

An item deleted on both replicas has nothing left to propagate. Its tombstone is confirmed from complete evidence of both absences, whatever its last changes were, without contacting the provider and without requiring its parent or a free name: another item may already use it. Content that only one replica has still holds back the deletion of the folder that contains it.

A local item put back unchanged after both replicas confirmed its deletion is an ordinary local change: the same provider identity leaves the provider trash, subject to the selected direction. If the item came back modified, or the provider no longer keeps it, the difference remains a conflict.
