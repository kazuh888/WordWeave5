//! Independent bounded interruption navigation, using the existing W fixtures.
use super::*;
use std::collections::BTreeSet;

fn keys(page: &InterruptedPage) -> BTreeSet<(String, String)> {
    page.runs
        .iter()
        .map(|r| {
            assert!(r.kind == OpenRunKind::Analysis);
            (r.trial.as_str().to_owned(), r.run.as_str().to_owned())
        })
        .collect()
}

#[test]
fn ur_page_empty_31_32_33_have_exact_unique_coverage_and_do_not_write() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let cancel = AtomicBool::new(false);
    let empty = worker.interrupted_page(None, &cancel).unwrap();
    assert!(empty.runs.is_empty() && empty.next.is_none());
    let mut expected = BTreeSet::new();
    // Reuse one W-owned trial and the existing real writer seed. No UI loop or audio analysis.
    for n in 1..=33 {
        let run = seed_running(&store, &mut worker, n);
        expected.insert((run.trial.as_str().to_owned(), run.id.as_str().to_owned()));
        if n < 31 {
            continue;
        }
        let before = tree(&store.dir);
        let first = worker.interrupted_page(None, &cancel).unwrap();
        assert_eq!(first.runs.len(), (n as usize).min(32));
        assert_eq!(
            keys(&first).len(),
            first.runs.len(),
            "duplicate first-page targets"
        );
        if n <= 32 {
            assert!(first.next.is_none());
            assert_eq!(keys(&first), expected);
        } else {
            let cursor = first.next.as_ref().expect("33rd run requires next page");
            let second = worker.interrupted_page(Some(cursor), &cancel).unwrap();
            assert_eq!(second.runs.len(), 1);
            assert!(second.next.is_none());
            let a = keys(&first);
            let b = keys(&second);
            assert!(a.is_disjoint(&b));
            assert_eq!(a.union(&b).cloned().collect::<BTreeSet<_>>(), expected);
            // Retrying an unchanged cursor is read-only and returns the same targets.
            assert_eq!(
                keys(&worker.interrupted_page(Some(cursor), &cancel).unwrap()),
                b
            );
        }
        assert_eq!(tree(&store.dir), before);
    }
    // Reuse the same 33-run fixture for stale and foreign cursor failures.
    let cursor = worker
        .interrupted_page(None, &cancel)
        .unwrap()
        .next
        .unwrap();
    // A real committed new run changes the root after the first page was rendered.
    seed_running(&store, &mut worker, 34);
    let before = tree(&store.dir);
    assert!(worker.interrupted_page(Some(&cursor), &cancel).is_err());
    assert_eq!(tree(&store.dir), before);
    let other_temp = Temp::new();
    let other = storage(&other_temp);
    let other_worker = HistoryWorker::for_store(&other).unwrap();
    let other_before = tree(&other.dir);
    assert!(other_worker
        .interrupted_page(Some(&cursor), &cancel)
        .is_err());
    assert_eq!(tree(&other.dir), other_before);
}

#[test]
fn ur_page_cancel_preserves_runs_and_fresh_retry_lists_them() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let run = seed_running(&store, &mut worker, 1);
    let before = tree(&store.dir);
    // A read-only cancelled scan may report cancellation or an empty page.
    // It must never emit actionable rows or write an Interrupted terminal.
    if let Ok(page) = worker.interrupted_page(None, &AtomicBool::new(true)) {
        assert!(page.runs.is_empty());
    }
    assert_eq!(tree(&store.dir), before);
    let page = worker
        .interrupted_page(None, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        keys(&page),
        BTreeSet::from([(run.trial.as_str().into(), run.id.as_str().into())])
    );
    assert_eq!(read_run(&store, &run.id), run);
}

#[test]
fn ur_page_resolved_run_is_omitted_and_remaining_run_keeps_identity() {
    let temp = Temp::new();
    let store = storage(&temp);
    let mut worker = HistoryWorker::for_store(&store).unwrap();
    let first = seed_running(&store, &mut worker, 1);
    let second = seed_running(&store, &mut worker, 2);
    let plan = worker.inspect_interrupted(&first.trial, &first.id).unwrap();
    let resolution = worker
        .confirm_interrupted(plan, InterruptedChoice::ConfirmInterrupted, now())
        .unwrap();
    committed(worker.resolve_interrupted(
        &first.trial,
        &first.id,
        &resolution,
        &AtomicBool::new(false),
    ));
    let before = tree(&store.dir);
    let page = worker
        .interrupted_page(None, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        keys(&page),
        BTreeSet::from([(second.trial.as_str().into(), second.id.as_str().into())])
    );
    assert!(page.next.is_none());
    assert_eq!(read_run(&store, &second.id), second);
    assert_eq!(tree(&store.dir), before);
}
