//! Fenced, independent evidence shared by all Harness convergence checks.
use super::*;
use std::collections::BTreeMap;

/// Blocking observations run outside the async worker. Paused-clock infrastructure tests use
/// the current-thread runtime and only perform bounded, explicitly controlled observations.
pub(super) fn blocking<T>(read: impl FnOnce() -> T) -> T {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(read)
    } else {
        read()
    }
}

pub(super) struct Observation {
    pub local: Vec<Entry>,
    pub identities: BTreeMap<String, crate::models::LocalIdentity>,
    local_stamps: BTreeMap<String, local::FileStamp>,
    pub remote: drive::RemoteObservation,
    pub inventory: Vec<crate::inventory::models::InventorySnapshot>,
    pub private: Vec<local::PrivateEntry>,
    pub expected: Vec<Entry>,
    status: Option<crate::SynchronizationStatus>,
    view: Option<Arc<AccountView>>,
    activity: Option<crate::orchestrator::HarnessActivity>,
}
impl Observation {
    fn capture(h: &Harness, label: &str) -> Result<Self, String> {
        let acct = h.acct(label);
        let inventory = h.observe_inventory(label)?;
        let local = acct
            .local
            .observation()
            .map_err(|e| format!("local observation: {e}"))?;
        let remote = acct.remote.observation();
        let expected = h.projected_remote_tree(label, &inventory, &remote);
        let (status, activity) = {
            let sessions = h
                .engine
                .inner
                .synchronizations
                .try_lock()
                .map_err(|_| "Orchestrator observation unavailable".to_owned())?;
            let session = sessions.get(&acct.connection());
            (
                session.map(|s| s.orchestrator.status()),
                session.map(|s| s.orchestrator.harness_activity()),
            )
        };
        Ok(Self {
            local: local.tree,
            identities: local.identities,
            local_stamps: local.stamps,
            remote,
            inventory,
            expected,
            private: acct
                .local
                .try_private_entries()
                .map_err(|e| format!("private-entry observation: {e}"))?,
            status,
            activity,
            view: h.view(label),
        })
    }
    fn view_revision(&self) -> Option<(u64, Option<(u64, u64)>)> {
        self.view
            .as_ref()
            .map(|v| (v.revision, v.root.as_ref().map(|r| (r.session, r.revision))))
    }
    fn stable_with(&self, after: &Self) -> bool {
        self.local == after.local
            && self.identities == after.identities
            && self.local_stamps == after.local_stamps
            && self.remote == after.remote
            && self.inventory == after.inventory
            && self.private == after.private
            && self.status == after.status
            && self.view_revision() == after.view_revision()
            && self.activity == after.activity
    }
    pub fn inactive(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| s.state != SynchronizationState::Running)
            && self.activity.as_ref().is_some_and(|a| !a.busy)
    }
    /// Excludes observation counters and timestamps that healthy monitoring must advance.
    pub fn rest_signature(&self) -> String {
        format!(
            "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
            self.local,
            self.identities,
            self.local_stamps,
            self.remote,
            self.inventory,
            self.private,
            self.status
                .as_ref()
                .map(|s| (&s.state, &s.issue, &s.pending, &s.current_operation)),
            self.view.as_ref().map(|v| (
                &v.state,
                v.root.as_ref().map(|r| (&r.pending, &r.source_waits))
            ))
        )
    }
}

pub(super) struct Audit {
    pub observation: Observation,
    pub violations: Vec<Violation>,
}
impl Audit {
    pub fn published_view(&self) -> Option<Arc<AccountView>> {
        self.observation.view.clone()
    }
    pub fn data_converged(&self) -> bool {
        self.observation.local == self.observation.expected
            && self
                .observation
                .inventory
                .iter()
                .all(|i| invariants::unfinished(i).is_none())
            && self.violations.is_empty()
    }
    fn published_proof(&self) -> bool {
        self.observation
            .view
            .as_ref()
            .and_then(|v| v.root.as_ref())
            .is_some_and(|root| {
                root.audit.as_ref().is_some_and(|a| {
                    a.current
                        && a.complete
                        && a.coverage_complete
                        && a.unconfirmed_operations == 0
                        && a.unresolved_conflicts == 0
                }) && root.state.convergence == Convergence::Confirmed
                    && root.pending.iter().all(|pending| pending.skipped())
            })
    }
    pub fn converged(&self) -> bool {
        let Some(root) = self.observation.view.as_ref().and_then(|v| v.root.as_ref()) else {
            return false;
        };
        self.data_converged()
            && self.observation.inactive()
            && self.published_proof()
            && self
                .observation
                .status
                .as_ref()
                .is_some_and(|s| s.state == SynchronizationState::Idle)
            && self
                .observation
                .activity
                .as_ref()
                .is_some_and(|a| a.session == root.session && a.publication == root.revision)
    }
}
impl Harness {
    pub(super) fn audit(&self, label: &str) -> Result<Audit, String> {
        self.audit_with_boundary(label, || {})
    }
    pub(super) fn audit_with_boundary(
        &self,
        label: &str,
        between: impl FnOnce(),
    ) -> Result<Audit, String> {
        // Fence even the first capture: activity/publication changes during collection cannot pass.
        let before = Observation::capture(self, label)?;
        let mut violations = invariants::check_observation(self, label, &before);
        between();
        let after = match Observation::capture(self, label) {
            Ok(after) => after,
            Err(error) => {
                self.trace.finding(format!("[{label}] recollection unavailable; first violations retained={violations:?}: {error}"));
                violations.push(Violation {
                    invariant: "observation-unavailable",
                    detail: error,
                });
                return Ok(Audit {
                    observation: before,
                    violations,
                });
            }
        };
        if !before.stable_with(&after) {
            self.trace.finding(format!("[{label}] temporally incompatible observations; first local={:?}; second local={:?}; first violations retained={violations:?}; cross-source conclusions inconclusive", before.local, after.local));
            violations.push(Violation { invariant: "observation-raced", detail:
                "material worlds, identities, Inventory, publication or Orchestrator activity changed during collection".into() });
        }
        let audit = Audit {
            observation: before,
            violations,
        };
        if audit.published_proof() && audit.observation.local == audit.observation.expected {
            let unfinished: Vec<_> = audit
                .observation
                .inventory
                .iter()
                .filter_map(|i| {
                    invariants::unfinished(i)
                        .map(|op| format!("{:?}:{:?} {:?}", op.action, op.state, i.local_path))
                })
                .collect();
            if !unfinished.is_empty() {
                self.trace.finding(format!("[{label}] published Confirmed convergence with equal trees while work was unfinished: operations={unfinished:?}"));
            }
        }
        Ok(audit)
    }
}
