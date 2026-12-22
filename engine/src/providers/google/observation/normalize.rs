//! Maps provider metadata to evidence without assuming absent attributes are false.
use super::*;
use crate::providers::time::timestamp;
fn evidence<T>(value: Option<T>) -> Evidence<T> {
    value.map(Evidence::Known).unwrap_or(Evidence::NotCollected)
}
fn number(value: Option<String>) -> Evidence<u64> {
    match value {
        Some(value) => value
            .parse()
            .map(Evidence::Known)
            .unwrap_or(Evidence::Unavailable),
        None => Evidence::NotCollected,
    }
}
fn checksum(value: Option<String>) -> Evidence<Checksum> {
    match value {
        Some(value) => CONTENT_STRATEGY
            .checksum(&value)
            .map(Evidence::Known)
            .unwrap_or(Evidence::Unavailable),
        None => Evidence::NotCollected,
    }
}
pub(super) fn observation(
    file: GoogleFile,
    config: &RemoteObserverConfig,
    coverage: ObservationCoverage,
) -> Result<RemoteObservation, RemoteObserverError> {
    let id = file
        .id
        .map(|id| RemoteId(id.0))
        .filter(|id| !id.0.is_empty())
        .ok_or(RemoteObserverError::IncompleteCoverage)?;
    let observed_at = crate::detectors::observation::scanner::now();
    let nonbinary = file.mime_type.as_ref().is_some_and(|mime| {
        crate::providers::kind(&mime.0) != crate::providers::RemoteKind::Binary
    });
    Ok(RemoteObservation {
        account_id: config.account_id.clone(),
        provider_id: config.provider_id.clone(),
        sync_root_id: config.sync_root_id.clone(),
        state: FileState::Present,
        remote_id: Some(id.clone()),
        name: evidence(file.name),
        parents: evidence(
            file.parents
                .map(|parents| parents.into_iter().map(|id| RemoteId(id.0)).collect()),
        ),
        mime_type: evidence(file.mime_type.map(|m| m.0)),
        size: if nonbinary {
            Evidence::NotApplicable
        } else {
            number(file.size)
        },
        checksum: if nonbinary {
            Evidence::NotApplicable
        } else {
            checksum(file.sha256_checksum)
        },
        version: number(file.version),
        modified_time: match file.modified_time {
            Some(value) => timestamp(&value)
                .map(Evidence::Known)
                .unwrap_or(Evidence::Unavailable),
            None => Evidence::NotCollected,
        },
        trashed: evidence(file.trashed),
        capabilities: crate::providers::google::semantics::capabilities(file.capabilities.as_ref()),
        observed_at,
        coverage,
        page_token: None,
        event: Some(ObservationEvent {
            origin: ObservationOrigin::Remote,
            kind: ObservationKind::Snapshot,
            observed_at,
            old_path: None,
            new_path: None,
            remote_id: Some(id),
            move_cookie: None,
        }),
    })
}
/// Identity-only evidence after an inconclusive specific lookup.
pub(super) fn missing(id: RemoteId, config: &RemoteObserverConfig) -> RemoteObservation {
    RemoteObservation {
        account_id: config.account_id.clone(),
        provider_id: config.provider_id.clone(),
        sync_root_id: config.sync_root_id.clone(),
        state: FileState::Unknown,
        remote_id: Some(id),
        name: Evidence::NotCollected,
        parents: Evidence::NotCollected,
        mime_type: Evidence::NotCollected,
        size: Evidence::NotCollected,
        checksum: Evidence::NotCollected,
        version: Evidence::NotCollected,
        modified_time: Evidence::NotCollected,
        trashed: Evidence::NotCollected,
        capabilities: Evidence::Unavailable,
        observed_at: crate::detectors::observation::scanner::now(),
        coverage: ObservationCoverage::Complete,
        page_token: None,
        event: None,
    }
}
