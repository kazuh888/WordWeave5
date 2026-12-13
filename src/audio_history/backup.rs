//! Pure backup union planning; a plan does not authorize history publication.

use super::{
    closure::{contract_error, error},
    HistoryError, HistoryErrorKind, HistoryRoot, TrialId,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnionRoot {
    KeepCurrent,
    UseIncoming,
    Merged(HistoryRoot),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryUnionPlan {
    pub root: UnionRoot,
    pub added: Vec<TrialId>,
    pub duplicates: Vec<TrialId>,
}

/// Plans a structurally validated union without reading objects or changing inputs.
/// Object bytes and their reference closure must be verified by the caller.
pub fn plan_history_union(
    current: Option<&HistoryRoot>,
    incoming: Option<&HistoryRoot>,
) -> Result<HistoryUnionPlan, HistoryError> {
    // Validate each root independently before even an adoption or no-op. A valid
    // peer must not repair an invalid receipt relationship or sequence.
    if let Some(current) = current {
        current.validate().map_err(contract_error)?;
    }
    if let Some(incoming) = incoming {
        incoming.validate().map_err(contract_error)?;
    }

    let Some(incoming) = incoming else {
        return Ok(HistoryUnionPlan {
            root: UnionRoot::KeepCurrent,
            added: Vec::new(),
            duplicates: Vec::new(),
        });
    };
    let mut ordered_incoming: Vec<_> = incoming.trials.iter().collect();
    ordered_incoming.sort_by_key(|(id, head)| (head.admitted_sequence, *id));
    let Some(current) = current else {
        return Ok(HistoryUnionPlan {
            root: UnionRoot::UseIncoming,
            added: ordered_incoming
                .into_iter()
                .map(|(id, _)| id.clone())
                .collect(),
            duplicates: Vec::new(),
        });
    };

    let mut additions = Vec::new();
    let mut duplicates = Vec::new();
    for (id, head) in ordered_incoming {
        match current.trials.get(id) {
            Some(existing) if existing.document != head.document => {
                return Err(error(HistoryErrorKind::Conflict));
            }
            Some(_) => duplicates.push(id.clone()),
            None => additions.push((id, head)),
        }
    }
    duplicates.sort();

    let mut new_receipts = Vec::new();
    for (id, receipt) in &incoming.receipts {
        match current.receipts.get(id) {
            Some(existing) if existing != receipt => {
                return Err(error(HistoryErrorKind::Conflict));
            }
            Some(_) => {}
            None => new_receipts.push((id, receipt)),
        }
    }

    // A no-op preserves the current reference, even at the counter limits.
    if additions.is_empty() && new_receipts.is_empty() {
        return Ok(HistoryUnionPlan {
            root: UnionRoot::KeepCurrent,
            added: Vec::new(),
            duplicates,
        });
    }

    let revision = current
        .revision
        .max(incoming.revision)
        .checked_add(1)
        .ok_or_else(|| error(HistoryErrorKind::LimitExceeded))?;
    let mut merged = current.clone();
    merged.schema_version = 1;
    merged.revision = revision;
    let mut added = Vec::with_capacity(additions.len());
    for (id, head) in additions {
        let sequence = merged.next_save_sequence;
        merged.next_save_sequence = sequence
            .checked_add(1)
            .ok_or_else(|| error(HistoryErrorKind::LimitExceeded))?;
        let mut head = head.clone();
        head.admitted_sequence = sequence;
        merged.trials.insert(id.clone(), head);
        added.push(id.clone());
    }
    for (id, receipt) in new_receipts {
        merged.receipts.insert(id.clone(), receipt.clone());
    }
    merged.validate().map_err(contract_error)?;

    Ok(HistoryUnionPlan {
        root: UnionRoot::Merged(merged),
        added,
        duplicates,
    })
}
