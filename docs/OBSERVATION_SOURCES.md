# Functional observation sources

## Purpose
Collect local and remote evidence and consolidate it for synchronization decisions.

## Responsibilities
- Scanner collects root-bound local content and metadata evidence.
- Detectors observe local and remote changes and report coverage and uncertainty.
- Context correlates observations, identities and persisted baseline evidence into consolidated items.
- Provider adapters interpret remote identity, metadata, revisions, capabilities and representations.

## Boundaries
Observation and consolidation do not decide or execute synchronization operations. Analyzer evaluates the resulting evidence; Orchestrator coordinates lifecycle and admission.

## Principles
Preserve account and root scope, distinguish missing evidence from confirmed absence, and reject stale or incomplete evidence when it cannot support a decision. Equal names or lengths alone do not establish identity or content equality. Provider-specific evidence must retain its semantics. Observation must not authorize destructive effects.

Implementation contracts, collection strategies and instrumentation belong in Rustdoc and tests.

Confirmed local absence is relative to the synchronized tree, including files whose former parent directories are also absent. Coverage failures and unavailable roots are not empty trees. Identity correlation must exclude an incarnation that survives at another in-scope path before classifying it as a local deletion; no observation outside the configured tree is required.

Unless the account asks for them, folders whose name starts with a dot are outside the synchronized tree on both sides, with everything beneath them. That is an exclusion, never an absence: records of items synchronized before stay untouched and support no decision until the account includes hidden folders again. The set is fixed when a synchronization opens, so a folder that becomes hidden meanwhile first takes its new name to the other side.
