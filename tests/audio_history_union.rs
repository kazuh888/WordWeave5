//! ACOUSTIC-HISTORY-001 / AH-AC16, design-i3 §2 U01–09.
//! Independent handwritten roots and expected plans; no store, writer, engine,
//! network, default data directory, or production union used to build an oracle.
//! Reference-only tests do not establish object-byte or closure validity.
#![cfg(windows)]

use std::collections::BTreeMap;

use wordweave5::{assets, audio_history::*};

const ROOT_BYTES: usize = 8 * 1024 * 1024;

fn id(n: u64) -> TrialId {
    TrialId::parse(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
}

fn operation(n: u64) -> OperationId {
    OperationId::parse(&format!("11111111-1111-4111-8111-{n:012x}")).unwrap()
}

fn hash(n: u64) -> Sha256 {
    Sha256::parse(&format!("{n:064x}")).unwrap()
}

fn blob(n: u64) -> BlobRef {
    BlobRef {
        sha256: hash(n),
        bytes: 123,
    }
}

fn root(revision: u64, next: u64, heads: &[(u64, u64)]) -> HistoryRoot {
    HistoryRoot {
        schema_version: 1,
        revision,
        next_save_sequence: next,
        trials: heads
            .iter()
            .map(|&(n, sequence)| {
                (
                    id(n),
                    TrialHead {
                        document: blob(n),
                        admitted_sequence: sequence,
                    },
                )
            })
            .collect(),
        receipts: BTreeMap::new(),
    }
}

fn receipt(request: u64, revision: u64, affected: &[u64]) -> OperationReceipt {
    OperationReceipt {
        request: hash(request),
        committed_revision: revision,
        affected: affected.iter().copied().map(id).collect(),
    }
}

fn bytes(value: &HistoryRoot) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

fn valid(value: &HistoryRoot) {
    assert_eq!(
        value.validate(),
        Ok(()),
        "fixture must be structurally valid"
    );
}

fn expect_plan(
    current: Option<&HistoryRoot>,
    incoming: Option<&HistoryRoot>,
    expected: HistoryUnionPlan,
) {
    for value in [current, incoming].into_iter().flatten() {
        valid(value);
    }
    let before = (current.map(bytes), incoming.map(bytes));
    let actual = plan_history_union(current, incoming).expect("valid union must succeed");
    assert_eq!(actual, expected);
    if let UnionRoot::Merged(value) = &actual.root {
        valid(value);
    }
    assert_eq!(
        (current.map(bytes), incoming.map(bytes)),
        before,
        "planning must preserve both inputs"
    );
}

fn expect_error(
    current: Option<&HistoryRoot>,
    incoming: Option<&HistoryRoot>,
    kind: HistoryErrorKind,
) {
    let before = (current.map(bytes), incoming.map(bytes));
    assert_eq!(
        plan_history_union(current, incoming),
        Err(HistoryError { kind })
    );
    assert_eq!(
        (current.map(bytes), incoming.map(bytes)),
        before,
        "rejection must preserve both inputs"
    );
}

fn keep(duplicates: &[u64]) -> HistoryUnionPlan {
    HistoryUnionPlan {
        root: UnionRoot::KeepCurrent,
        added: vec![],
        duplicates: duplicates.iter().copied().map(id).collect(),
    }
}

fn merged(value: HistoryRoot, added: &[u64], duplicates: &[u64]) -> HistoryUnionPlan {
    valid(&value);
    HistoryUnionPlan {
        root: UnionRoot::Merged(value),
        added: added.iter().copied().map(id).collect(),
        duplicates: duplicates.iter().copied().map(id).collect(),
    }
}

#[test]
fn u01_both_absent_keep_current() {
    expect_plan(None, None, keep(&[]));
}

#[test]
fn u01_absent_incoming_keeps_existing_root_and_receipts() {
    let mut current = root(7, 12, &[(4, 11)]);
    current.receipts.insert(operation(8), receipt(9, 6, &[4]));
    expect_plan(Some(&current), None, keep(&[]));
}

#[test]
fn u01_absent_current_uses_even_an_empty_incoming_root() {
    let incoming = root(0, 1, &[]);
    expect_plan(
        None,
        Some(&incoming),
        HistoryUnionPlan {
            root: UnionRoot::UseIncoming,
            added: vec![],
            duplicates: vec![],
        },
    );
}

#[test]
fn u01_two_present_empty_roots_are_no_op() {
    let current = root(0, 1, &[]);
    let incoming = root(12, 500, &[]);
    expect_plan(Some(&current), Some(&incoming), keep(&[]));
}

#[test]
fn u01_present_empty_current_still_maps_incoming_sequences() {
    let current = root(0, 1, &[]);
    let incoming = root(10, 50, &[(1, 40), (2, 3)]);
    let expected = root(11, 3, &[(2, 1), (1, 2)]);
    expect_plan(
        Some(&current),
        Some(&incoming),
        merged(expected, &[2, 1], &[]),
    );
}

#[test]
fn u01_adoption_reports_sequence_order_and_preserves_receipts() {
    let mut incoming = root(91, 50, &[(1, 40), (7, 3), (3, 12)]);
    incoming
        .receipts
        .insert(operation(7), receipt(5, 89, &[7, 1, 3]));
    expect_plan(
        None,
        Some(&incoming),
        HistoryUnionPlan {
            root: UnionRoot::UseIncoming,
            added: vec![id(7), id(3), id(1)],
            duplicates: vec![],
        },
    );
}

#[test]
fn u02_identical_roots_are_no_op_with_duplicates_sorted_by_id() {
    let mut current = root(8, 20, &[(9, 1), (2, 17)]);
    current
        .receipts
        .insert(operation(8), receipt(1, 8, &[9, 2]));
    expect_plan(Some(&current), Some(&current.clone()), keep(&[2, 9]));
}

#[test]
fn u02_incoming_subset_does_not_remove_other_trials_or_receipts() {
    let mut current = root(8, 20, &[(9, 1), (2, 17)]);
    current
        .receipts
        .insert(operation(8), receipt(1, 8, &[9, 2]));
    let incoming = root(2, 8, &[(9, 7)]);
    expect_plan(Some(&current), Some(&incoming), keep(&[9]));
}

#[test]
fn u02_empty_incoming_is_no_op_even_with_higher_revision_and_next() {
    let current = root(8, 20, &[(9, 1)]);
    let incoming = root(99, 500, &[]);
    expect_plan(Some(&current), Some(&incoming), keep(&[]));
}

#[test]
fn u03_merge_preserves_existing_gaps_and_maps_only_new_trials_in_incoming_order() {
    let mut current = root(5, 40, &[(9, 2), (2, 30)]);
    current.receipts.insert(operation(1), receipt(1, 5, &[9]));
    let mut incoming = root(19, 100, &[(1, 70), (9, 80), (6, 3), (2, 1)]);
    incoming
        .receipts
        .insert(operation(2), receipt(2, 18, &[1, 9, 6, 2]));
    let mut expected = root(20, 42, &[(9, 2), (2, 30), (6, 40), (1, 41)]);
    expected.receipts.insert(operation(1), receipt(1, 5, &[9]));
    expected
        .receipts
        .insert(operation(2), receipt(2, 18, &[1, 9, 6, 2]));
    expect_plan(
        Some(&current),
        Some(&incoming),
        merged(expected, &[6, 1], &[2, 9]),
    );
}

fn digest(data: &[u8]) -> Sha256 {
    Sha256::parse(&assets::sha256(data).unwrap()).unwrap()
}

fn document(trial: &TrialRevision) -> BlobRef {
    assert_eq!(trial.validate(), Ok(()), "handwritten Trial fixture");
    let data = serde_json::to_vec(trial).unwrap();
    BlobRef {
        sha256: digest(&data),
        bytes: data.len() as u64,
    }
}

fn trial(n: u64) -> TrialRevision {
    TrialRevision {
        schema_version: 1,
        id: id(n),
        revision: 1,
        previous: None,
        created_at: RecordedAt {
            utc_millis: 1_700_000_000_000,
            offset_minutes: 540,
        },
        input: FrozenInput {
            audio: AudioSnapshot {
                original: BlobRef {
                    sha256: digest(b"shared synthetic original"),
                    bytes: 25,
                },
                format: AudioFormat::Wav,
                rate: 8_000,
                channels: 1,
                frames: 1,
                origin: Origin::Imported,
                warnings: vec![CaptureWarning::PartialRecording],
            },
            reference: ReferenceSnapshot {
                text: "Read this.".into(),
                sha256: digest(b"Read this."),
                source: None,
            },
            goal: None,
            capture: CaptureProfile {
                device: None,
                distance: None,
                gain: None,
                environment: None,
                confirmed_at: None,
                version: hash(50),
            },
        },
        claim: PracticeClaim::Reference,
        match_evidence: vec![],
        analysis: BTreeMap::new(),
        advice: BTreeMap::new(),
        reflections: vec![],
        trashed_at: None,
    }
}

#[test]
fn u03_distinct_trials_sharing_original_audio_remain_distinct() {
    let first = trial(1);
    let second = trial(2);
    assert_eq!(first.input.audio.original, second.input.audio.original);
    let mut current = root(1, 2, &[(1, 1)]);
    current.trials.get_mut(&id(1)).unwrap().document = document(&first);
    let mut incoming = root(1, 2, &[(2, 1)]);
    incoming.trials.get_mut(&id(2)).unwrap().document = document(&second);
    let mut expected = current.clone();
    expected.revision = 2;
    expected.next_save_sequence = 3;
    expected.trials.insert(
        id(2),
        TrialHead {
            document: document(&second),
            admitted_sequence: 2,
        },
    );
    expect_plan(Some(&current), Some(&incoming), merged(expected, &[2], &[]));
}

#[test]
fn u04_same_trial_hash_conflict_rejects_unrelated_addition_in_both_directions() {
    let current = root(9, 2, &[(2, 1)]);
    let mut incoming = root(3, 4, &[(1, 1), (2, 3)]);
    incoming.trials.get_mut(&id(2)).unwrap().document.sha256 = hash(999);
    valid(&current);
    valid(&incoming);
    expect_error(Some(&current), Some(&incoming), HistoryErrorKind::Conflict);
    expect_error(Some(&incoming), Some(&current), HistoryErrorKind::Conflict);
}

#[test]
fn u04_same_hash_with_different_document_length_is_conflict() {
    let current = root(1, 2, &[(2, 1)]);
    let mut incoming = current.clone();
    incoming.trials.get_mut(&id(2)).unwrap().document.bytes += 1;
    valid(&current);
    valid(&incoming);
    expect_error(Some(&current), Some(&incoming), HistoryErrorKind::Conflict);
}

#[test]
fn u04_active_and_trash_revisions_conflict_without_selecting_a_winner() {
    let active = trial(1);
    let mut trash = active.clone();
    trash.revision = 2;
    trash.previous = Some(document(&active));
    trash.trashed_at = Some(RecordedAt {
        utc_millis: 1_700_000_001_000,
        offset_minutes: 540,
    });
    let mut current = root(10, 2, &[(1, 1)]);
    current.trials.get_mut(&id(1)).unwrap().document = document(&active);
    let mut incoming = root(11, 4, &[(1, 2), (2, 3)]);
    incoming.trials.get_mut(&id(1)).unwrap().document = document(&trash);
    valid(&current);
    valid(&incoming);
    expect_error(Some(&current), Some(&incoming), HistoryErrorKind::Conflict);
    expect_error(Some(&incoming), Some(&current), HistoryErrorKind::Conflict);
}

#[test]
fn u04_same_trial_with_added_reflection_is_conflict() {
    let original = trial(1);
    let mut annotated = original.clone();
    annotated.revision = 2;
    annotated.previous = Some(document(&original));
    annotated.reflections.push(blob(77));
    let mut current = root(1, 2, &[(1, 1)]);
    current.trials.get_mut(&id(1)).unwrap().document = document(&original);
    let mut incoming = root(2, 2, &[(1, 1)]);
    incoming.trials.get_mut(&id(1)).unwrap().document = document(&annotated);
    valid(&current);
    valid(&incoming);
    expect_error(Some(&current), Some(&incoming), HistoryErrorKind::Conflict);
}

#[test]
fn u05_only_root_revision_next_and_admitted_sequences_differ_is_no_op() {
    let current = root(5, 40, &[(1, 39), (2, 3)]);
    let incoming = root(99, 900, &[(1, 2), (2, 800)]);
    expect_plan(Some(&current), Some(&incoming), keep(&[1, 2]));
}

fn receipt_pair() -> (HistoryRoot, HistoryRoot) {
    let mut current = root(10, 3, &[(1, 1), (2, 2)]);
    current
        .receipts
        .insert(operation(5), receipt(7, 4, &[2, 1]));
    let mut incoming = current.clone();
    // An otherwise valid new Trial must not survive a receipt conflict.
    incoming.trials.insert(
        id(3),
        TrialHead {
            document: blob(3),
            admitted_sequence: 3,
        },
    );
    incoming.next_save_sequence = 4;
    (current, incoming)
}

#[test]
fn u06_identical_receipt_is_retained_once_during_trial_addition() {
    let (current, incoming) = receipt_pair();
    let mut expected = incoming.clone();
    expected.revision = 11;
    expect_plan(
        Some(&current),
        Some(&incoming),
        merged(expected, &[3], &[1, 2]),
    );
}

#[test]
fn u06_receipt_request_conflict_rejects_whole_plan() {
    let (current, mut incoming) = receipt_pair();
    incoming.receipts.get_mut(&operation(5)).unwrap().request = hash(99);
    valid(&current);
    valid(&incoming);
    expect_error(Some(&current), Some(&incoming), HistoryErrorKind::Conflict);
}

#[test]
fn u06_receipt_committed_revision_conflict_rejects_whole_plan() {
    let (current, mut incoming) = receipt_pair();
    incoming
        .receipts
        .get_mut(&operation(5))
        .unwrap()
        .committed_revision = 5;
    valid(&current);
    valid(&incoming);
    expect_error(Some(&current), Some(&incoming), HistoryErrorKind::Conflict);
}

#[test]
fn u06_receipt_affected_content_conflict_rejects_whole_plan() {
    let (current, mut incoming) = receipt_pair();
    incoming.receipts.get_mut(&operation(5)).unwrap().affected = vec![id(2), id(3)];
    valid(&current);
    valid(&incoming);
    expect_error(Some(&current), Some(&incoming), HistoryErrorKind::Conflict);
}

#[test]
fn u06_receipt_affected_order_conflict_rejects_whole_plan() {
    let (current, mut incoming) = receipt_pair();
    incoming
        .receipts
        .get_mut(&operation(5))
        .unwrap()
        .affected
        .reverse();
    valid(&current);
    valid(&incoming);
    expect_error(Some(&current), Some(&incoming), HistoryErrorKind::Conflict);
}

#[test]
fn u06_receipt_affected_length_conflict_rejects_whole_plan() {
    let (current, mut incoming) = receipt_pair();
    incoming
        .receipts
        .get_mut(&operation(5))
        .unwrap()
        .affected
        .pop();
    valid(&current);
    valid(&incoming);
    expect_error(Some(&current), Some(&incoming), HistoryErrorKind::Conflict);
}

#[test]
fn u06_receipt_only_addition_preserves_original_values_and_uses_max_revision() {
    let mut current = root(7, 50, &[(1, 4), (2, 20)]);
    current.receipts.insert(operation(8), receipt(8, 6, &[2]));
    let mut incoming = root(90, 10, &[(1, 2), (2, 3)]);
    incoming
        .receipts
        .insert(operation(9), receipt(9, 90, &[2, 1]));
    let mut expected = current.clone();
    expected.revision = 91;
    expected
        .receipts
        .insert(operation(9), receipt(9, 90, &[2, 1]));
    expect_plan(
        Some(&current),
        Some(&incoming),
        merged(expected, &[], &[1, 2]),
    );
}

#[test]
fn u06_different_operation_ids_with_identical_receipt_contents_are_both_retained() {
    let mut current = root(10, 3, &[(1, 1)]);
    current.receipts.insert(operation(1), receipt(7, 4, &[1]));
    let mut incoming = root(10, 3, &[(1, 1)]);
    incoming.receipts.insert(operation(2), receipt(7, 4, &[1]));
    let mut expected = current.clone();
    expected.revision = 11;
    expected.receipts.insert(operation(2), receipt(7, 4, &[1]));
    expect_plan(Some(&current), Some(&incoming), merged(expected, &[], &[1]));
}

#[test]
fn u07_next_sequence_overflow_rejects_plan() {
    let current = root(1, u64::MAX, &[(1, 1)]);
    let incoming = root(1, 2, &[(2, 1)]);
    valid(&current);
    valid(&incoming);
    expect_error(
        Some(&current),
        Some(&incoming),
        HistoryErrorKind::LimitExceeded,
    );
}

#[test]
fn u07_next_sequence_exact_maximum_is_permitted() {
    let current = root(1, u64::MAX - 1, &[(1, 1)]);
    let incoming = root(1, 2, &[(2, 1)]);
    let expected = root(2, u64::MAX, &[(1, 1), (2, u64::MAX - 1)]);
    expect_plan(Some(&current), Some(&incoming), merged(expected, &[2], &[]));
}

#[test]
fn u07_second_addition_overflow_rejects_whole_plan() {
    let current = root(1, u64::MAX - 1, &[(1, 1)]);
    let incoming = root(1, 3, &[(2, 1), (3, 2)]);
    valid(&current);
    valid(&incoming);
    expect_error(
        Some(&current),
        Some(&incoming),
        HistoryErrorKind::LimitExceeded,
    );
}

#[test]
fn u07_revision_overflow_in_either_input_rejects_new_trial() {
    for (current_revision, incoming_revision) in [(u64::MAX, 1), (1, u64::MAX)] {
        let current = root(current_revision, 2, &[(1, 1)]);
        let incoming = root(incoming_revision, 2, &[(2, 1)]);
        valid(&current);
        valid(&incoming);
        expect_error(
            Some(&current),
            Some(&incoming),
            HistoryErrorKind::LimitExceeded,
        );
    }
}

#[test]
fn u07_revision_exact_maximum_is_permitted() {
    let current = root(u64::MAX - 1, 2, &[(1, 1)]);
    let incoming = root(1, 2, &[(2, 1)]);
    let expected = root(u64::MAX, 3, &[(1, 1), (2, 2)]);
    expect_plan(Some(&current), Some(&incoming), merged(expected, &[2], &[]));
}

#[test]
fn u07_no_op_does_not_increment_maximum_revision_or_sequence() {
    let current = root(u64::MAX, u64::MAX, &[(1, u64::MAX - 1)]);
    let incoming = root(u64::MAX, u64::MAX, &[(1, 1)]);
    expect_plan(Some(&current), Some(&incoming), keep(&[1]));
}

#[test]
fn u07_receipt_only_addition_at_maximum_revision_still_overflows() {
    let current = root(u64::MAX, u64::MAX, &[(1, 1)]);
    let mut incoming = root(1, 2, &[(1, 1)]);
    incoming.receipts.insert(operation(1), receipt(1, 1, &[1]));
    valid(&current);
    valid(&incoming);
    expect_error(
        Some(&current),
        Some(&incoming),
        HistoryErrorKind::LimitExceeded,
    );
}

#[test]
fn u07_receipt_only_addition_does_not_increment_maximum_sequence() {
    let current = root(5, u64::MAX, &[(1, 1)]);
    let mut incoming = root(2, 2, &[(1, 1)]);
    incoming.receipts.insert(operation(1), receipt(1, 2, &[1]));
    let mut expected = current.clone();
    expected.revision = 6;
    expected.receipts.insert(operation(1), receipt(1, 2, &[1]));
    expect_plan(Some(&current), Some(&incoming), merged(expected, &[], &[1]));
}

#[test]
fn u08_unknown_schema_is_rejected_even_on_absence_and_no_op_paths() {
    let mut invalid = root(1, 2, &[(1, 1)]);
    invalid.schema_version = 2;
    assert_eq!(
        invalid.validate().unwrap_err().code,
        ContractErrorCode::UnknownVersion
    );
    expect_error(Some(&invalid), None, HistoryErrorKind::UnsupportedVersion);
    expect_error(None, Some(&invalid), HistoryErrorKind::UnsupportedVersion);
    expect_error(
        Some(&invalid),
        Some(&invalid),
        HistoryErrorKind::UnsupportedVersion,
    );
}

#[test]
fn u08_invalid_sequences_are_rejected_on_both_sides() {
    let valid_root = root(1, 2, &[(1, 1)]);
    for invalid in [
        root(1, 0, &[]),
        root(1, 2, &[(1, 0)]),
        root(1, 2, &[(1, 2)]),
    ] {
        assert_eq!(
            invalid.validate().unwrap_err().code,
            ContractErrorCode::InvalidValue
        );
        expect_error(
            Some(&invalid),
            Some(&valid_root),
            HistoryErrorKind::InvalidDocument,
        );
        expect_error(
            Some(&valid_root),
            Some(&invalid),
            HistoryErrorKind::InvalidDocument,
        );
    }
}

#[test]
fn u08_duplicate_admitted_sequence_is_a_structural_conflict() {
    let invalid = root(1, 2, &[(1, 1), (2, 1)]);
    assert_eq!(
        invalid.validate().unwrap_err().code,
        ContractErrorCode::Conflict
    );
    expect_error(None, Some(&invalid), HistoryErrorKind::Conflict);
}

#[test]
fn u08_missing_receipt_affected_trial_cannot_be_repaired_by_other_root() {
    let current = root(1, 2, &[(2, 1)]);
    let mut incoming = root(1, 2, &[(1, 1)]);
    incoming.receipts.insert(operation(1), receipt(1, 1, &[2]));
    valid(&current);
    assert_eq!(
        incoming.validate().unwrap_err().code,
        ContractErrorCode::ReferenceMismatch
    );
    expect_error(
        Some(&current),
        Some(&incoming),
        HistoryErrorKind::RelationshipMismatch,
    );
    expect_error(
        Some(&incoming),
        Some(&current),
        HistoryErrorKind::RelationshipMismatch,
    );
}

#[test]
fn u08_receipt_revision_above_its_own_root_cannot_be_repaired_by_merge() {
    let current = root(20, 2, &[(1, 1)]);
    let mut incoming = root(1, 2, &[(1, 1)]);
    incoming.receipts.insert(operation(1), receipt(1, 2, &[1]));
    valid(&current);
    assert_eq!(
        incoming.validate().unwrap_err().code,
        ContractErrorCode::InvalidValue
    );
    expect_error(
        Some(&current),
        Some(&incoming),
        HistoryErrorKind::InvalidDocument,
    );
}

#[test]
fn u08_current_is_validated_before_incoming() {
    let mut current = root(1, 2, &[(1, 1)]);
    current.schema_version = 2;
    let incoming = root(1, 2, &[(1, 1), (2, 1)]);
    expect_error(
        Some(&current),
        Some(&incoming),
        HistoryErrorKind::UnsupportedVersion,
    );
    expect_error(Some(&incoming), Some(&current), HistoryErrorKind::Conflict);
}

// Handwritten large roots use distinct heads, not duplicate affected IDs or
// invalid oversized text. Fixed-width UUID/hash values give regular growth;
// adjusting legal numeric widths closes the final sub-head-size byte gap.
fn root_with_encoded_size(target: usize) -> HistoryRoot {
    let mut value = root(1, 100_000, &[]);
    let mut length = bytes(&value).len();
    let mut n = 1;
    loop {
        let head = TrialHead {
            document: BlobRef {
                sha256: hash(n),
                bytes: 1,
            },
            admitted_sequence: n,
        };
        let entry_length = serde_json::to_vec(&id(n)).unwrap().len()
            + 1
            + serde_json::to_vec(&head).unwrap().len()
            + usize::from(!value.trials.is_empty());
        if length + entry_length > target {
            break;
        }
        value.trials.insert(id(n), head);
        length += entry_length;
        n += 1;
    }
    let mut remaining = target - length;
    for head in value.trials.values_mut() {
        let digits = remaining.min(7);
        head.document.bytes = 10_u64.pow(digits as u32);
        remaining -= digits;
        if remaining == 0 {
            break;
        }
    }
    assert_eq!(remaining, 0, "enough legal numeric-width padding");
    assert_eq!(
        bytes(&value).len(),
        target,
        "independent exact JSON byte budget"
    );
    value
}

#[test]
fn u08_exact_eight_mib_root_is_accepted_on_adoption_and_no_op() {
    let value = root_with_encoded_size(ROOT_BYTES);
    valid(&value);
    let added = value.trials.keys().cloned().collect();
    expect_plan(
        None,
        Some(&value),
        HistoryUnionPlan {
            root: UnionRoot::UseIncoming,
            added,
            duplicates: vec![],
        },
    );
    expect_plan(Some(&value), None, keep(&[]));
}

#[test]
fn u08_one_byte_over_eight_mib_is_rejected_before_adoption_or_keep() {
    let invalid = root_with_encoded_size(ROOT_BYTES + 1);
    assert_eq!(
        invalid.validate().unwrap_err().code,
        ContractErrorCode::LimitExceeded
    );
    expect_error(None, Some(&invalid), HistoryErrorKind::LimitExceeded);
    expect_error(Some(&invalid), None, HistoryErrorKind::LimitExceeded);
}

#[test]
fn u08_merge_rejects_oversized_output_even_when_both_inputs_are_valid() {
    let current = root_with_encoded_size(ROOT_BYTES);
    let incoming = root(1, 2, &[(90_000, 1)]);
    valid(&current);
    valid(&incoming);
    let mut expected_oversized = current.clone();
    expected_oversized.revision = 2;
    expected_oversized.next_save_sequence = 100_001;
    expected_oversized.trials.insert(
        id(90_000),
        TrialHead {
            document: blob(90_000),
            admitted_sequence: 100_000,
        },
    );
    assert!(bytes(&expected_oversized).len() > ROOT_BYTES);
    assert_eq!(
        expected_oversized.validate().unwrap_err().code,
        ContractErrorCode::LimitExceeded
    );
    expect_error(
        Some(&current),
        Some(&incoming),
        HistoryErrorKind::LimitExceeded,
    );
}

#[test]
fn u08_merge_allows_output_exactly_eight_mib() {
    let extra = TrialHead {
        document: blob(90_000),
        admitted_sequence: 100_000,
    };
    let addition_bytes = serde_json::to_vec(&id(90_000)).unwrap().len()
        + 1
        + serde_json::to_vec(&extra).unwrap().len()
        + 1;
    let current = root_with_encoded_size(ROOT_BYTES - addition_bytes);
    let incoming = root(1, 2, &[(90_000, 1)]);
    let mut expected = current.clone();
    expected.revision = 2;
    expected.next_save_sequence = 100_001;
    expected.trials.insert(id(90_000), extra);
    assert_eq!(bytes(&expected).len(), ROOT_BYTES);
    expect_plan(
        Some(&current),
        Some(&incoming),
        merged(expected, &[90_000], &[]),
    );
}

#[test]
fn u09_repeated_planning_is_deterministic_and_retry_after_merge_is_no_op() {
    let current = root(7, 20, &[(9, 3)]);
    let mut incoming = root(10, 40, &[(9, 30), (1, 20), (5, 2)]);
    incoming
        .receipts
        .insert(operation(3), receipt(3, 9, &[1, 5]));
    let mut expected = root(11, 22, &[(9, 3), (5, 20), (1, 21)]);
    expected
        .receipts
        .insert(operation(3), receipt(3, 9, &[1, 5]));
    let expected_plan = merged(expected.clone(), &[5, 1], &[9]);
    for _ in 0..3 {
        expect_plan(Some(&current), Some(&incoming), expected_plan.clone());
    }
    expect_plan(Some(&expected), Some(&incoming), keep(&[1, 5, 9]));
}

#[test]
fn u09_rejected_plan_does_not_prevent_retry_with_corrected_input() {
    let current = root(1, 2, &[(1, 1)]);
    let mut conflicting = root(1, 3, &[(1, 1), (2, 2)]);
    conflicting.trials.get_mut(&id(1)).unwrap().document = blob(99);
    valid(&current);
    valid(&conflicting);
    expect_error(
        Some(&current),
        Some(&conflicting),
        HistoryErrorKind::Conflict,
    );
    let corrected = root(1, 3, &[(1, 1), (2, 2)]);
    expect_plan(
        Some(&current),
        Some(&corrected),
        merged(root(2, 3, &[(1, 1), (2, 2)]), &[2], &[1]),
    );
}
