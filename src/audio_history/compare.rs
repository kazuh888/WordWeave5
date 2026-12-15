//! Projection of one immutable history root into shared comparison inputs.

use std::collections::{BTreeMap, BTreeSet};

use practice_history::compare::{
    prepare_trial, AdviceRead, AnalysisRead, DuplicateScope, EvidenceInput, PreparedTrial,
    SelectedAnalysis, TrialInput,
};

use super::closure::{contract_error, related, ReadSession, ROOT_CAP};
use super::{
    HistoryDiagnostic, HistoryError, HistoryReader, HistoryRoot, MatchEvidence, RootRef, RunId,
    TrialId, TrialRevision,
};

pub struct ComparisonLoad {
    pub root: Option<RootRef>,
    pub trials: Vec<PreparedTrial>,
    pub diagnostics: Vec<HistoryDiagnostic>,
    pub duplicate_scope: DuplicateScope,
    pub original_available: BTreeMap<TrialId, bool>,
    pub unavailable_trial_count: usize,
}

pub fn load_comparison(
    reader: &HistoryReader<'_>,
    root: Option<&RootRef>,
    selected: &BTreeMap<TrialId, RunId>,
) -> Result<ComparisonLoad, HistoryError> {
    load_comparison_observed(reader, root, selected).map(|(load, _)| load)
}

pub(super) fn load_comparison_observed(
    reader: &HistoryReader<'_>,
    root: Option<&RootRef>,
    selected: &BTreeMap<TrialId, RunId>,
) -> Result<(ComparisonLoad, bool), HistoryError> {
    let mut load = ComparisonLoad {
        root: root.cloned(),
        trials: Vec::new(),
        diagnostics: Vec::new(),
        duplicate_scope: DuplicateScope::Complete,
        original_available: BTreeMap::new(),
        unavailable_trial_count: 0,
    };
    let Some(root) = root else {
        related(selected.is_empty())?;
        return Ok((load, false));
    };
    // One immutable root and one cumulative budget cover the entire inventory.
    let mut session = ReadSession::new(reader);
    let document: HistoryRoot = session.document(root.as_blob(), ROOT_CAP)?;
    related(selected.keys().all(|id| document.trials.contains_key(id)))?;
    for (id, head) in &document.trials {
        let trial = match session.trial(&head.document, id) {
            Ok(trial) => trial,
            Err(error) => {
                record(&mut load.diagnostics, id, error);
                if session.session_budget_exhausted() {
                    break;
                }
                continue;
            }
        };
        let selection = selected.get(id);
        if let Some(run) = selection {
            // This is an invalid request, distinct from an unreadable saved run.
            related(trial.analysis.contains_key(run))?;
        }
        if let Err(error) = validate_previous(&mut session, &trial) {
            record(&mut load.diagnostics, id, error);
            if session.session_budget_exhausted() {
                break;
            }
            continue;
        }
        let original_available = match session.original(&trial.input.audio.original) {
            Ok(()) => true,
            Err(error) => {
                record(&mut load.diagnostics, id, error);
                if session.session_budget_exhausted() {
                    break;
                }
                false
            }
        };
        let analysis = match selection {
            None => None,
            Some(run) => match session.analysis(&trial, run) {
                Ok(view) => Some(view),
                Err(error) => {
                    record(&mut load.diagnostics, id, error);
                    if session.session_budget_exhausted() {
                        break;
                    }
                    None
                }
            },
        };
        let analysis_input = selection.map(|id| SelectedAnalysis {
            id,
            read: match &analysis {
                Some(view) => AnalysisRead::Available {
                    run: &view.run,
                    report: view.result.as_ref(),
                },
                None => AnalysisRead::Unavailable,
            },
        });
        // Only IDs are retained; each advice/result is read, moved into the pure
        // constructor, checked and dropped before the next item is requested.
        let evidence_ids: BTreeSet<_> = trial
            .match_evidence
            .iter()
            .filter_map(|evidence| match evidence {
                MatchEvidence::HumanConfirmed { .. } => None,
                MatchEvidence::AiAssessed { run }
                | MatchEvidence::AiMismatch { run }
                | MatchEvidence::AiUnassessable { run } => Some(run),
            })
            .collect();
        let mut session_budget_hit = false;
        let prepared = {
            let evidence = evidence_ids.into_iter().map(|run| {
                let read = if session_budget_hit {
                    AdviceRead::Unavailable
                } else {
                    match session.advice(&trial, run) {
                        Ok(view) => AdviceRead::Available {
                            run: view.run,
                            result: view.result,
                        },
                        Err(error) => {
                            session_budget_hit = session.session_budget_exhausted();
                            record(&mut load.diagnostics, id, error);
                            AdviceRead::Unavailable
                        }
                    }
                };
                EvidenceInput {
                    id: run.clone(),
                    read,
                }
            });
            prepare_trial(
                TrialInput {
                    trial: &trial,
                    admitted_sequence: head.admitted_sequence,
                    analysis: analysis_input,
                },
                evidence,
            )
        };
        if session_budget_hit {
            // Discard this in-flight summary even if the pure constructor could
            // finish with Unavailable evidence. No further heads are read.
            break;
        }
        match prepared {
            Ok(prepared) => {
                load.original_available
                    .insert(id.clone(), original_available);
                load.trials.push(prepared);
            }
            Err(error) => record(&mut load.diagnostics, id, contract_error(error)),
        }
    }
    load.unavailable_trial_count = document.trials.len() - load.trials.len();
    if load.unavailable_trial_count != 0 {
        load.duplicate_scope = DuplicateScope::Incomplete;
    }
    Ok((load, session.session_budget_exhausted()))
}

fn record(diagnostics: &mut Vec<HistoryDiagnostic>, id: &TrialId, error: HistoryError) {
    diagnostics.push(HistoryDiagnostic {
        trial: Some(id.clone()),
        error,
    });
}

fn validate_previous(
    session: &mut ReadSession<'_, '_>,
    trial: &TrialRevision,
) -> Result<(), HistoryError> {
    let mut previous = session.previous(trial)?;
    while let Some(current) = previous {
        previous = session.previous(&current)?;
    }
    Ok(())
}
