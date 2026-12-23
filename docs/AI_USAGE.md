# Use of AI in DriveSync

DriveSync is developed with AI assistance. Rafael Tosta Santos, a computer engineer,
designs the application and is responsible for it. AI tools write most of the code,
following that design and established algorithms from the published literature.

This describes how DriveSync is built. The application itself has no AI features.

## Who does what

| Rafael Tosta Santos, engineer | AI tools, under his direction |
| --- | --- |
| Defines the requirements and what each feature must do | Write the code that implements them |
| Defines the architecture, the responsibility of each module and the interfaces between them | Implement each module within those boundaries |
| Decides which behavior is safe for user files, such as conflicts and deletions | Implement those rules and the checks that enforce them |
| Directs the use of established algorithms instead of improvised ones | Code and adapt those algorithms to DriveSync |
| Decides what must be tested and tries builds on a real desktop | Write automated tests, investigate failures and fix bugs |
| Accepts or rejects the result and decides what is released | Help write documentation and translations |

AI tools may suggest alternatives, including design ones. The decision, and the
responsibility for it, remain with the engineer.

## Established algorithms

The central synchronization problems were studied long before DriveSync. The Engine
builds on published work instead of asking an AI tool to invent a solution:

| Problem | Technique | Source |
| --- | --- | --- |
| Decide which side changed and detect conflicts | Three-way reconciliation against the last confirmed state | Pierce and Vouillon, [*What's in Unison?*](https://www.cis.upenn.edu/~bcpierce/papers/unisonspec.pdf), 2004 |
| Keep the folder tree valid when folders move | Tree invariants and cycle detection | Kleppmann et al., [*A Highly-Available Move Operation for Replicated Trees*](https://doi.org/10.1109/TPDS.2021.3118603), 2022 |
| Order observations without trusting clocks | Logical revisions | Lamport, [*Time, Clocks, and the Ordering of Events in a Distributed System*](https://doi.org/10.1145/359545.359563), 1978 |
| Run dependent operations in the right order | Topological sorting | Kahn, [*Topological Sorting of Large Networks*](https://doi.org/10.1145/368996.369025), 1962 |
| Prevent simultaneous operations from interfering | Hierarchical resource reservation | Gray et al., [*Granularity of Locks in a Shared Data Base*](https://doi.org/10.1145/1282480.1282513), 1975 |
| Detect that something changed before committing | Optimistic concurrency control | Kung and Robinson, [*On Optimistic Methods for Concurrency Control*](https://doi.org/10.1145/319566.319567), 1981 |
| Recover after an interruption | Durable intents and checkpoints | Gray and Reuter, *Transaction Processing: Concepts and Techniques*, 1993 |
| Avoid overwriting a newer remote version | Conditional requests | [RFC 9110, section 13](https://www.rfc-editor.org/rfc/rfc9110.html#section-13) |

DriveSync adapts these techniques to files and cloud storage. The published results
support the choice of algorithm; they do not prove that this implementation is free
of defects. That is what the [automated tests](VALIDATION.md) and use on real desktops
are for. The [algorithm index](../engine/src/lib.rs) links each technique to its code
and tests.
