//! One account seen from its selected folders. Paths start with the name of the folder, so
//! every item keeps a single place inside the account's local folder.
use super::*;
use crate::{
    models::SyncRootId,
    sync_view::{
        compose, inactive, Action, AuditHorizon, Convergence, InitialProgress, Lifecycle, Progress,
        RootView, Step,
    },
};
use std::{
    hash::{Hash, Hasher},
    path::PathBuf,
};

fn inside(folder: &str, path: &std::path::Path) -> PathBuf {
    // An absolute path already names its place.
    std::path::Path::new(folder).join(path)
}

pub(super) fn item(folder: &str, item: &SynchronizationItem) -> SynchronizationItem {
    SynchronizationItem {
        local_path: item.local_path.as_deref().map(|path| inside(folder, path)),
        ..item.clone()
    }
}

fn step(folder: &str, value: &Step) -> Step {
    Step {
        item: value.item.as_ref().map(|value| item(folder, value)),
        ..value.clone()
    }
}

fn action(folder: &str, scope: &Scope, value: &Action) -> Action {
    Action {
        account: scope.account.clone(),
        root: scope.root.clone(),
        session: scope.session,
        item: value.item.as_ref().map(|value| item(folder, value)),
        steps: value
            .steps
            .iter()
            .map(|value| step(folder, value))
            .collect(),
        last_transfer: value.last_transfer.clone().map(|mut transfer| {
            transfer.step = step(folder, &transfer.step);
            transfer
        }),
        ..value.clone()
    }
}

/// Identity of the joined scope. It changes when any folder starts another session.
#[derive(Clone)]
struct Scope {
    account: AccountId,
    root: SyncRootId,
    session: u64,
}

impl Scope {
    fn new(account: &AccountId, sessions: impl Iterator<Item = u64>) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for session in sessions {
            session.hash(&mut hasher);
        }
        Self {
            account: account.clone(),
            root: SyncRootId(format!("{}/", account.0)),
            session: hasher.finish(),
        }
    }
}

/// A folder that is still opening holds back what the others have confirmed.
fn started(view: &Arc<AccountView>) -> Arc<AccountView> {
    if view.root.is_some() || !view.state.available {
        return view.clone();
    }
    let mut view = AccountView::clone(view);
    view.state.lifecycle = Lifecycle::Starting;
    view.state.convergence = Convergence::Checking;
    Arc::new(view)
}

/// Joins the latest view of every folder, in the order of the list.
pub(in crate::connection) fn account_view(
    account: &AccountId,
    folders: &[(String, Arc<AccountView>)],
    previous: Option<&AccountView>,
    revision: u64,
) -> AccountView {
    let roots: Vec<_> = folders
        .iter()
        .filter_map(|(name, view)| Some((name.as_str(), view.root.as_ref()?)))
        .collect();
    if roots.is_empty() {
        return AccountView {
            account: account.clone(),
            revision,
            state: inactive(folders.iter().all(|(_, view)| view.state.available)),
            root: None,
        };
    }
    let previous = previous
        .and_then(|view| view.featured())
        .map(|action| action.id);
    let joined = compose(
        revision,
        folders
            .iter()
            .map(|(name, view)| (AccountId(name.clone()), started(view)))
            .collect(),
        previous,
    );
    let scope = Scope::new(account, roots.iter().map(|(_, root)| root.session));
    let mut actions = Vec::new();
    let mut unattached_steps = Vec::new();
    let mut pending = Vec::new();
    let mut recent = Vec::new();
    let mut source_waits = Vec::new();
    for (name, root) in &roots {
        actions.extend(
            root.actions
                .iter()
                .map(|value| Arc::new(action(name, &scope, value))),
        );
        unattached_steps.extend(root.unattached_steps.iter().cloned().map(|mut value| {
            value.step = step(name, &value.step);
            value
        }));
        pending.extend(root.pending.iter().cloned().map(|mut value| {
            value.item = item(name, &value.item);
            value
        }));
        recent.extend(root.recent.iter().cloned().map(|mut value| {
            value.item = value.item.as_ref().map(|value| item(name, value));
            value
        }));
        for wait in &root.source_waits {
            if !source_waits.contains(wait) {
                source_waits.push(*wait);
            }
        }
    }
    recent.sort_by_key(|result| std::cmp::Reverse(result.finished));
    let featured = joined.featured.as_ref().map(|featured| featured.id);
    let state = joined.state;
    AccountView {
        account: account.clone(),
        revision,
        state: state.clone(),
        root: Some(Arc::new(RootView {
            updated: roots
                .iter()
                .map(|(_, root)| root.updated)
                .max()
                .expect("a folder has a root"),
            audit_in_progress: roots.iter().any(|(_, root)| root.audit_in_progress),
            root: scope.root,
            account: scope.account,
            session: scope.session,
            revision,
            state,
            featured: actions
                .iter()
                .find(|action| Some(action.id) == featured)
                .cloned(),
            actions,
            progress: progress(roots.iter().map(|(_, root)| &root.progress)),
            initial: initial(roots.iter().map(|(_, root)| root.as_ref())),
            pending,
            source_waits,
            unattached_steps,
            recent,
            audit: audit(
                &roots
                    .iter()
                    .map(|(_, root)| root.audit.as_ref())
                    .collect::<Vec<_>>(),
            )
            .filter(|_| roots.len() == folders.len()),
        })),
    }
}

/// Adds the same quantities of every folder. A missing total leaves the sum without one.
fn progress<'a>(parts: impl Iterator<Item = &'a Progress>) -> Progress {
    let mut joined: Option<Progress> = None;
    for part in parts {
        let Some(sum) = &mut joined else {
            joined = Some(part.clone());
            continue;
        };
        if part.coverage != sum.coverage {
            sum.coverage = crate::sync_view::Coverage::Partial;
        }
        for quantity in &part.quantities {
            match sum.quantities.iter_mut().find(|q| q.unit == quantity.unit) {
                Some(known) => {
                    known.processed += quantity.processed;
                    known.total = known.total.zip(quantity.total).map(|(a, b)| a + b);
                }
                None => sum.quantities.push(*quantity),
            }
        }
        sum.primary = sum
            .primary
            .and_then(|primary| sum.quantities.iter().find(|q| q.unit == primary.unit))
            .copied();
    }
    joined.expect("a folder has a root")
}

/// The first pass lasts until the last folder finishes it. A folder that already did still
/// counts, or the total would fall every time one of them finishes.
fn initial<'a>(roots: impl Iterator<Item = &'a RootView> + Clone) -> Option<InitialProgress> {
    if roots.clone().all(|root| root.initial.is_none()) {
        return None;
    }
    let finished = |audit: &AuditHorizon| {
        let total = audit.inventory_items.saturating_sub(audit.ignored_items) as u64;
        InitialProgress {
            assessed: (audit.converged_items as u64).min(total),
            total,
            listing_complete: true,
        }
    };
    roots
        .filter_map(|root| root.initial.or_else(|| root.audit.as_ref().map(finished)))
        .reduce(|a, b| InitialProgress {
            assessed: a.assessed + b.assessed,
            total: a.total + b.total,
            listing_complete: a.listing_complete && b.listing_complete,
        })
}

/// The account was only verified when every folder was.
fn audit(parts: &[Option<&AuditHorizon>]) -> Option<AuditHorizon> {
    let mut joined: Option<AuditHorizon> = None;
    for part in parts {
        let part = (*part)?;
        joined = Some(match joined {
            None => part.clone(),
            Some(sum) => AuditHorizon {
                current: sum.current && part.current,
                epoch: sum.epoch + part.epoch,
                capture_revision: sum.capture_revision + part.capture_revision,
                checked: sum.checked.min(part.checked),
                complete: sum.complete && part.complete,
                coverage_complete: sum.coverage_complete && part.coverage_complete,
                converged_items: sum.converged_items + part.converged_items,
                ignored_items: sum.ignored_items + part.ignored_items,
                preferences: sum.preferences,
                inventory_items: sum.inventory_items + part.inventory_items,
                unresolved_conflicts: sum.unresolved_conflicts + part.unresolved_conflicts,
                unconfirmed_operations: sum.unconfirmed_operations + part.unconfirmed_operations,
            },
        });
    }
    joined
}

/// The catalogs of every folder as one, without a session when none of them has one.
pub(super) fn catalog(
    account: &AccountId,
    parts: Vec<(String, ItemCatalog)>,
) -> Option<ItemCatalog> {
    if parts.is_empty() {
        return None;
    }
    let scope = Scope::new(account, parts.iter().map(|(_, part)| part.session));
    Some(ItemCatalog {
        account: scope.account,
        root: scope.root,
        session: scope.session,
        capture_revision: parts.iter().map(|(_, part)| part.capture_revision).sum(),
        observed: parts
            .iter()
            .map(|(_, part)| part.observed)
            .min()
            .expect("a folder has a catalog"),
        stable: parts.iter().all(|(_, part)| part.stable),
        items: parts
            .into_iter()
            .flat_map(|(name, part)| {
                part.items.into_iter().map(move |mut view| {
                    view.item = item(&name, &view.item);
                    view.identity.account_id = account.clone();
                    view
                })
            })
            .collect(),
    })
}

/// The status that best tells what the account is doing: work first, then problems.
pub(super) fn status(
    account: &AccountId,
    parts: Vec<(String, SynchronizationStatus)>,
) -> SynchronizationStatus {
    let rank = |status: &SynchronizationStatus| match status.state {
        SynchronizationState::Running => 4,
        SynchronizationState::Failed => 3,
        SynchronizationState::Waiting => 2,
        SynchronizationState::Idle => 1,
        SynchronizationState::Stopped => 0,
    };
    let mut selected: Option<(String, SynchronizationStatus)> = None;
    for part in parts {
        if selected
            .as_ref()
            .is_none_or(|(_, known)| rank(&part.1) > rank(known))
        {
            selected = Some(part);
        }
    }
    let Some((name, mut status)) = selected else {
        return SynchronizationStatus::new(account.clone(), SynchronizationState::Stopped);
    };
    status.account_id = account.clone();
    status.current_item = status.current_item.map(|value| item(&name, &value));
    status.pending = status.pending.map(|mut value| {
        value.item = item(&name, &value.item);
        value
    });
    status.work.analysis = status.work.analysis.map(|mut value| {
        value.item = item(&name, &value.item);
        value
    });
    status
}

/// Every folder together: converged only when all of them are.
pub(super) fn audits(
    account: &AccountId,
    root: PathBuf,
    parts: Vec<SynchronizationAudit>,
) -> Option<SynchronizationAudit> {
    let mut joined = parts.into_iter().reduce(|a, b| SynchronizationAudit {
        initial_complete: a.initial_complete && b.initial_complete,
        coverage_complete: a.coverage_complete && b.coverage_complete,
        epoch: a.epoch + b.epoch,
        local_entries: a.local_entries + b.local_entries,
        remote_entries: a.remote_entries + b.remote_entries,
        inventory_items: a.inventory_items + b.inventory_items,
        converged_items: a.converged_items + b.converged_items,
        ignored_items: a.ignored_items + b.ignored_items,
        unconfirmed_operations: a.unconfirmed_operations + b.unconfirmed_operations,
        unresolved_conflicts: a.unresolved_conflicts + b.unresolved_conflicts,
        ..a
    })?;
    joined.roots.account_id = account.clone();
    joined.roots.local_root = root;
    Some(joined)
}
