// AH-AC16: independent UI reservation and real-backend regression tests.
use super::*;
use crate::app::harness_tests::fixture;
#[cfg(not(feature = "early-trial"))]
use crate::app::harness_tests::shape_text;
use std::{collections::BTreeMap, fs, path::Path};
#[path = "bu_history_fixture.rs"]
mod history_fixture;

thread_local! { static RESTORE_CALLS: Cell<usize> = const { Cell::new(0) }; }
pub(super) fn observe_restore_call() {
    RESTORE_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
}
fn restore_calls() -> usize {
    RESTORE_CALLS.with(Cell::get)
}

fn install_current_history(app: &mut WordApp, bundle: &history_fixture::Bundle) {
    let storage = app.storage.as_ref().unwrap();
    let target = storage.dir.join("audio-history/assets");
    fs::create_dir_all(&target).unwrap();
    for object in &bundle.objects {
        let path = bundle.object_path(object);
        fs::copy(&path, target.join(path.file_name().unwrap())).unwrap();
    }
    app.progress.audio_history =
        Some(serde_json::from_value(bundle.progress["audio_history"].clone()).unwrap());
    // Fixture seeding only; production writers must not be used to forge authority.
    fs::write(
        storage.dir.join("progress.json"),
        serde_json::to_vec_pretty(&app.progress).unwrap(),
    )
    .unwrap();
    wordweave5::audio_history::HistoryReader::new(storage)
        .verify_closure(app.progress.audio_history.as_ref().unwrap())
        .expect("FIXTURE: full current closure");
}

fn ledger(root: &Path, storage: &Storage) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn visit(
        root: &Path,
        path: &Path,
        locked_file: &Path,
        out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>,
    ) {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            use std::os::windows::fs::MetadataExt;
            assert_eq!(
                metadata.file_attributes() & 0x400,
                0,
                "fixture reparse point"
            );
            let name = path.strip_prefix(root).unwrap().to_path_buf();
            if path == locked_file {
                assert!(
                    metadata.is_file(),
                    "fixture app.lock must remain a regular file"
                );
                assert_eq!(metadata.len(), 0, "fixture app.lock must remain empty");
                out.insert(name, Some(Vec::new()));
            } else if metadata.is_dir() {
                out.insert(name, None);
                visit(root, &path, locked_file, out);
            } else {
                out.insert(name, Some(fs::read(path).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &storage.dir.join("app.lock"), &mut out);
    out
}

fn prepared(app: &WordApp, dest: &Path) -> backup::Prepared {
    let prepared = backup::prepare(dest.to_path_buf()).expect("FIXTURE: valid backup");
    #[cfg(not(feature = "early-trial"))]
    let prepared = prepared
        .preview(app.storage.as_ref().unwrap(), &app.progress)
        .expect("FIXTURE: valid bound preview");
    #[cfg(feature = "early-trial")]
    let _ = app;
    prepared
}

fn export_v1(app: &WordApp, dest: &Path) {
    backup::export(
        &app.storage.as_ref().unwrap().dir,
        dest,
        &app.deck,
        &app.progress,
    )
    .unwrap();
}

fn draw(
    ctx: &egui::Context,
    app: &mut WordApp,
    size: egui::Vec2,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        events,
        ..Default::default()
    };
    eframe::App::raw_input_hook(app, ctx, &mut input);
    ctx.run(input, |ctx| app.update_ui(ctx))
}

fn click(ctx: &egui::Context, app: &mut WordApp, accept: bool) {
    for _ in 0..3 {
        draw(ctx, app, egui::vec2(1150.0, 950.0), vec![]);
    }
    let (yes, no) = ctx
        .data(|d| d.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new("backup-confirm-actions")))
        .expect("FIXTURE: visible reservation actions");
    let pos = if accept { yes.center() } else { no.center() };
    for pressed in [true, false] {
        draw(
            ctx,
            app,
            egui::vec2(1150.0, 950.0),
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
}

#[test]
fn bu01_own_reservation_only_is_excluded_and_cancel_preserves_all_bytes() {
    let calls = restore_calls();
    let (ctx, mut app, root) = fixture();
    let dest = root.join("backup");
    export_v1(&app, &dest);
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let memory = serde_json::to_value(&app.progress).unwrap();
    app.reserve_restore(prepared(&app, &dest)).unwrap();
    assert!(matches!(
        app.observe_restore_runtime().decision,
        RestoreRuntimeDecision::Blocked
    ));
    assert!(app.recheck_reserved_restore().is_ok());
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    click(&ctx, &mut app, false);
    assert!(app.backup_restore.is_none());
    assert!(app.recheck_reserved_restore().is_err());
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    assert_eq!(restore_calls(), calls);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bu02_unexpected_owner_rejects_without_saving_or_adopting() {
    let calls = restore_calls();
    let (ctx, mut app, root) = fixture();
    let dest = root.join("backup");
    export_v1(&app, &dest);
    app.reserve_restore(prepared(&app, &dest)).unwrap();
    app.pending_import = Some(app.deck.clone());
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let memory = serde_json::to_value(&app.progress).unwrap();
    assert!(app.recheck_reserved_restore().is_err());
    click(&ctx, &mut app, true);
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    assert!(
        app.pending_import.is_some(),
        "reservation rejection does not consume another operation"
    );
    assert_eq!(restore_calls(), calls);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bu03_idle_aba_requires_a_new_selection() {
    let calls = restore_calls();
    let (ctx, mut app, root) = fixture();
    let dest = root.join("backup");
    export_v1(&app, &dest);
    app.reserve_restore(prepared(&app, &dest)).unwrap();
    app.restore_runtime_evidence.host_transition();
    app.restore_runtime_evidence.host_transition();
    let before = ledger(&root, app.storage.as_ref().unwrap());
    assert!(
        app.recheck_reserved_restore().is_err(),
        "same counts cannot renew an old stamp"
    );
    click(&ctx, &mut app, true);
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(restore_calls(), calls);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bu04_reserved_frame_suppresses_autosave_raw_zoom_and_native_drop() {
    let (ctx, mut app, root) = fixture();
    // Apply constructor-scheduled zoom before measuring reservation isolation.
    draw(&ctx, &mut app, egui::vec2(1150.0, 950.0), vec![]);
    let dest = root.join("backup");
    export_v1(&app, &dest);
    app.progress.chats[0].draft = "未保存の合成会話".into();
    app.dirty = true;
    app.last_save = Instant::now() - Duration::from_secs(60);
    app.page = Page::Chat;
    app.reserve_restore(prepared(&app, &dest)).unwrap();
    let dropped = root.join("synthetic.txt");
    fs::write(&dropped, "synthetic").unwrap();
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let memory = serde_json::to_value(&app.progress).unwrap();
    let last_save = app.last_save;
    let zoom = ctx.zoom_factor();
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1150.0, 950.0),
        )),
        events: vec![egui::Event::Zoom(1.5)],
        dropped_files: vec![egui::DroppedFile {
            path: Some(dropped),
            ..Default::default()
        }],
        ..Default::default()
    };
    eframe::App::raw_input_hook(&mut app, &ctx, &mut input);
    assert!(!input
        .events
        .iter()
        .any(|event| matches!(event, egui::Event::Zoom(_))));
    assert!(input.dropped_files.is_empty());
    let _ = ctx.run(input, |ctx| app.update_ui(ctx));
    assert_eq!(app.last_save, last_save);
    assert!(app.dirty);
    assert_eq!(ctx.zoom_factor(), zoom);
    assert!(app.pending_chat_drop.is_none());
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bu05_success_adopts_backend_ai_call_max_and_duplicate_confirmation_is_inert() {
    let calls = restore_calls();
    let (ctx, mut app, root) = fixture();
    let dest = root.join("backup");
    app.progress.ai_calls.insert("2026-12-15".into(), 2);
    app.storage.as_ref().unwrap().save(&app.progress).unwrap();
    export_v1(&app, &dest);
    app.progress.ai_calls.insert("2026-12-15".into(), 9);
    app.reserve_restore(prepared(&app, &dest)).unwrap();
    click(&ctx, &mut app, true);
    assert!(app.backup_restore.is_none());
    assert_eq!(app.progress.ai_calls["2026-12-15"], 9);
    assert_eq!(
        serde_json::to_value(&app.progress).unwrap(),
        serde_json::to_value(app.storage.as_ref().unwrap().load().unwrap()).unwrap()
    );
    let after = ledger(&root, app.storage.as_ref().unwrap());
    click(&ctx, &mut app, true);
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), after);
    assert_eq!(restore_calls(), calls + 1);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bu06_changed_source_is_not_adopted_and_fresh_retry_is_required() {
    let calls = restore_calls();
    let (ctx, mut app, root) = fixture();
    let dest = root.join("backup");
    export_v1(&app, &dest);
    app.reserve_restore(prepared(&app, &dest)).unwrap();
    let path = dest.join("progress.json");
    let original = fs::read(&path).unwrap();
    fs::write(&path, b"corrupt").unwrap();
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let memory = serde_json::to_value(&app.progress).unwrap();
    click(&ctx, &mut app, true);
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    assert!(
        app.backup_restore.is_none(),
        "a failed attempt consumes its reservation"
    );
    assert_eq!(
        restore_calls(),
        calls + 1,
        "backend source validation rejected the changed bundle"
    );
    fs::write(path, original).unwrap();
    app.reserve_restore(prepared(&app, &dest)).unwrap();
    click(&ctx, &mut app, true);
    assert!(app.backup_restore.is_none());
    assert!(app.fatal.is_none());
    assert_eq!(restore_calls(), calls + 2);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn bu07_normal_requires_preview_and_accepts_historyless_v2_as_v2() {
    let (ctx, mut app, root) = fixture();
    let dest = root.join("backup");
    backup::export_v2(
        app.storage.as_ref().unwrap(),
        &dest,
        &app.deck,
        &app.progress,
    )
    .unwrap();
    let raw = backup::prepare(dest.clone()).unwrap();
    assert!(!raw.is_legacy());
    assert!(app.reserve_restore(raw).is_err());
    assert!(app.backup_restore.is_none());
    app.reserve_restore(prepared(&app, &dest)).unwrap();
    let out = draw(&ctx, &mut app, egui::vec2(1150.0, 950.0), vec![]);
    let mut text = String::new();
    for shape in out.shapes {
        shape_text(&shape.shape, &mut text);
    }
    assert!(!text.contains("音声履歴は含まれない。現在の音声履歴は保持する"));
    click(&ctx, &mut app, true);
    assert!(app.backup_restore.is_none());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bu08_narrow_large_text_keeps_both_actions_inside_viewport() {
    for size in [egui::vec2(1150.0, 950.0), egui::vec2(420.0, 540.0)] {
        let (ctx, mut app, root) = fixture();
        let dest = root.join("backup");
        export_v1(&app, &dest);
        ctx.style_mut(|s| {
            for font in s.text_styles.values_mut() {
                font.size *= 1.6;
            }
        });
        app.reserve_restore(prepared(&app, &dest)).unwrap();
        for _ in 0..4 {
            draw(&ctx, &mut app, size, vec![]);
        }
        let (yes, no) = ctx
            .data(|d| {
                d.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new("backup-confirm-actions"))
            })
            .unwrap();
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        assert!(
            viewport.contains_rect(yes),
            "restore action clipped: {yes:?}"
        );
        assert!(viewport.contains_rect(no), "cancel action clipped: {no:?}");
        assert!(!yes.intersects(no));
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn bu09_keyboard_cancel_preserves_bytes_and_keyboard_accept_consumes_once() {
    for accept in [false, true] {
        let calls = restore_calls();
        let (ctx, mut app, root) = fixture();
        let dest = root.join("backup");
        export_v1(&app, &dest);
        app.reserve_restore(prepared(&app, &dest)).unwrap();
        for _ in 0..3 {
            draw(&ctx, &mut app, egui::vec2(1150.0, 950.0), vec![]);
        }
        // Proposed cfg(test) observation, captured from the actual Button Responses.
        let (yes, no) = ctx
            .data(|d| {
                d.get_temp::<(egui::Id, egui::Id)>(egui::Id::new("backup-confirm-action-ids"))
            })
            .expect("FIXTURE: actual accessible button ids");
        let desired = if accept { yes } else { no };
        let key = |key, pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for _ in 0..12 {
            if ctx.memory(|m| m.focused()) == Some(desired) {
                break;
            }
            draw(
                &ctx,
                &mut app,
                egui::vec2(1150.0, 950.0),
                vec![key(egui::Key::Tab, true), key(egui::Key::Tab, false)],
            );
        }
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(desired),
            "both actions must be keyboard reachable"
        );
        let before = ledger(&root, app.storage.as_ref().unwrap());
        for pressed in [true, false] {
            draw(
                &ctx,
                &mut app,
                egui::vec2(1150.0, 950.0),
                vec![key(egui::Key::Enter, pressed)],
            );
        }
        assert!(app.backup_restore.is_none());
        if !accept {
            assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
        }
        let after = ledger(&root, app.storage.as_ref().unwrap());
        for pressed in [true, false] {
            draw(
                &ctx,
                &mut app,
                egui::vec2(1150.0, 950.0),
                vec![key(egui::Key::Enter, pressed)],
            );
        }
        assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), after);
        assert_eq!(restore_calls(), calls + usize::from(accept));
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn bu10_legacy_ui_restore_preserves_current_history_and_every_previous_result_byte() {
    let (ctx, mut app, root) = fixture();
    let dest = root.join("legacy");
    export_v1(&app, &dest);
    let mut current = history_fixture::Bundle::new(root.join("synthetic-current"), 1);
    let (base, _, _) = history_fixture::full_history(&mut current);
    install_current_history(&mut app, &current);
    let history_path = app.storage.as_ref().unwrap().dir.join("audio-history");
    let before = ledger(&history_path, app.storage.as_ref().unwrap());
    app.reserve_restore(prepared(&app, &dest)).unwrap();
    let mut text = String::new();
    for _ in 0..3 {
        text.clear();
        let out = draw(&ctx, &mut app, egui::vec2(1150.0, 950.0), vec![]);
        for shape in out.shapes {
            shape_text(&shape.shape, &mut text);
        }
    }
    assert!(
        text.contains("音声履歴は含まれない。現在の音声履歴は保持する"),
        "{text}"
    );
    click(&ctx, &mut app, true);
    assert!(app.backup_restore.is_none());
    assert_eq!(app.progress.audio_history.as_ref(), Some(&base));
    assert_eq!(
        app.storage.as_ref().unwrap().load().unwrap().audio_history,
        Some(base)
    );
    assert_eq!(
        ledger(&history_path, app.storage.as_ref().unwrap()),
        before,
        "legacy restore retains all history bytes"
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn bu11_v2_ui_union_preserves_both_full_closures_and_displays_difference_capacity() {
    let (ctx, mut app, root) = fixture();
    let mut current = history_fixture::Bundle::new(root.join("synthetic-current"), 1);
    let (base, _, _) = history_fixture::full_history(&mut current);
    install_current_history(&mut app, &current);
    let mut incoming = history_fixture::Bundle::new(root.join("incoming"), 2);
    let (incoming_root, _, _) = history_fixture::full_history(&mut incoming);
    backup::verify_v2(incoming.root.clone())
        .expect("FIXTURE: independently validated incoming closure");
    assert_eq!(
        fs::metadata(app.storage.as_ref().unwrap().dir.join("custom.tsv"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
        "FIXTURE: no saved custom deck; comparison base is the empty set"
    );
    assert_eq!(
        fs::read(incoming.root.join("custom.tsv")).unwrap(),
        model::BUILTIN_DECK.as_bytes()
    );
    let incoming_ids: std::collections::BTreeSet<_> = model::parse_deck(model::BUILTIN_DECK)
        .unwrap()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    assert!(!incoming_ids.is_empty(), "FIXTURE: nonempty incoming deck");
    let plan = prepared(&app, &incoming.root);
    let summary = plan.restore_summary().unwrap();
    let added_ids: std::collections::BTreeSet<_> = summary.added_ids().iter().cloned().collect();
    assert_eq!(
        added_ids, incoming_ids,
        "all and only incoming IDs are added"
    );
    assert_eq!(
        summary.added_ids().len(),
        incoming_ids.len(),
        "no duplicate added IDs"
    );
    assert!(summary.changed_ids().is_empty());
    assert!(summary.removed_ids().is_empty());
    assert_eq!(summary.history_added().len(), 1);
    assert_eq!(summary.history_duplicates().len(), 0);
    assert_eq!(summary.history_next_count(), 2);
    assert_eq!(summary.history_trash_count(), 2);
    assert!(summary.history_quota().added_object_bytes > 0);
    assert!(summary.disk_upper_bytes() > 0);
    let required = summary.history_quota().added_object_bytes;
    let disk = summary.disk_upper_bytes();
    let before_source = ledger(&incoming.root, app.storage.as_ref().unwrap());
    app.reserve_restore(plan).unwrap();
    let mut text = String::new();
    for _ in 0..3 {
        text.clear();
        let out = draw(&ctx, &mut app, egui::vec2(1150.0, 950.0), vec![]);
        for shape in out.shapes {
            shape_text(&shape.shape, &mut text);
        }
    }
    for category in ["履歴", "追加", "重複", "容量"] {
        assert!(text.contains(category), "missing {category}: {text}");
    }
    for expected in [
        format!("教材の追加 {} 件", incoming_ids.len()),
        "教材の変更 0 件".to_owned(),
        "教材の削除 0 件".to_owned(),
        "音声履歴の追加 1 件".to_owned(),
        "音声履歴の重複 0 件".to_owned(),
        "復元後の音声履歴 2 件".to_owned(),
        "うちゴミ箱 2 件".to_owned(),
        format!("音声履歴の追加容量 {required} bytes"),
        format!("必要な空き容量の上限 {disk} bytes"),
        "進行中・未保存の件数は未確認".to_owned(),
    ] {
        assert!(
            text.contains(&expected),
            "missing rendered row {expected}: {text}"
        );
    }
    click(&ctx, &mut app, true);
    assert!(app.backup_restore.is_none());
    let saved = app.storage.as_ref().unwrap().load().unwrap();
    assert_eq!(saved.audio_history, app.progress.audio_history);
    let next = saved.audio_history.as_ref().unwrap();
    assert_ne!(next, &base);
    assert_ne!(next, &incoming_root);
    let reader = wordweave5::audio_history::HistoryReader::new(app.storage.as_ref().unwrap());
    let closure = reader.verify_closure(next).unwrap();
    let view = reader.read_snapshot(Some(next));
    assert!(view.diagnostics.is_empty());
    assert_eq!(view.trials.len(), 2);
    for bundle in [&current, &incoming] {
        for object in &bundle.objects {
            let original_path = bundle.object_path(object);
            let target_path = app
                .storage
                .as_ref()
                .unwrap()
                .dir
                .join("audio-history/assets")
                .join(original_path.file_name().unwrap());
            assert_eq!(
                fs::read(target_path).unwrap(),
                fs::read(original_path).unwrap(),
                "all saved versions retained"
            );
        }
    }
    assert!(
        closure.objects.len() > 10,
        "FIXTURE: full result/version closure, not empty roots"
    );
    assert_eq!(
        ledger(&incoming.root, app.storage.as_ref().unwrap()),
        before_source
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "early-trial")]
#[test]
fn bu12_trial_normal_constructor_refuses_valid_v2_with_or_without_history() {
    for with_history in [false, true] {
        let (_ctx, mut app, root) = fixture();
        let mut incoming = history_fixture::Bundle::new(root.join("incoming"), 2);
        if with_history {
            history_fixture::full_history(&mut incoming);
        }
        backup::verify_v2(incoming.root.clone()).expect("FIXTURE: v2 is valid, not corrupt");
        let candidate = backup::prepare(incoming.root.clone())
            .expect("FIXTURE: prepared v2 before trial UI refusal");
        assert!(!candidate.is_legacy());
        assert!(candidate.restore_summary().is_none());
        let before = ledger(&root, app.storage.as_ref().unwrap());
        let memory = serde_json::to_value(&app.progress).unwrap();
        assert!(app.reserve_restore(candidate).is_err());
        assert!(app.backup_restore.is_none());
        assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
        assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn bu13_transition_between_pointer_press_and_release_refuses_final_confirmation() {
    let calls = restore_calls();
    let (ctx, mut app, root) = fixture();
    let dest = root.join("backup");
    export_v1(&app, &dest);
    app.reserve_restore(prepared(&app, &dest)).unwrap();
    for _ in 0..3 {
        draw(&ctx, &mut app, egui::vec2(1150.0, 950.0), vec![]);
    }
    let (yes, _) = ctx
        .data(|d| d.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new("backup-confirm-actions")))
        .unwrap();
    let pos = yes.center();
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let memory = serde_json::to_value(&app.progress).unwrap();
    draw(
        &ctx,
        &mut app,
        egui::vec2(1150.0, 950.0),
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    app.restore_runtime_evidence.host_transition();
    draw(
        &ctx,
        &mut app,
        egui::vec2(1150.0, 950.0),
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    assert!(app.recheck_reserved_restore().is_err());
    assert_eq!(restore_calls(), calls);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "early-trial")]
#[test]
fn bu14_trial_rejects_history_in_legacy_input_or_current_state_without_mutation() {
    let (_ctx, mut app, root) = fixture();
    let legacy = root.join("legacy");
    export_v1(&app, &legacy);
    let mut bundle = history_fixture::Bundle::new(root.join("history-input"), 3);
    history_fixture::full_history(&mut bundle);
    backup::verify_v2(bundle.root.clone()).expect("FIXTURE: valid history before legacy envelope");
    let source_progress: Progress = serde_json::from_value(bundle.progress.clone()).unwrap();
    source_progress
        .validate()
        .expect("FIXTURE: structurally valid source progress");
    bundle.manifest["version"] = serde_json::json!(1);
    bundle.manifest.as_object_mut().unwrap().remove("history");
    bundle.manifest.as_object_mut().unwrap().remove("omissions");
    bundle.sync();
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let memory = serde_json::to_value(&app.progress).unwrap();
    assert!(
        backup::prepare(bundle.root.clone()).is_err(),
        "history-bearing v1 is refused at prepare"
    );
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    install_current_history(&mut app, &bundle);
    let candidate = backup::prepare(legacy).expect("FIXTURE: valid historyless v1");
    assert!(candidate.is_legacy());
    assert!(candidate.progress.audio_history.is_none());
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let memory = serde_json::to_value(&app.progress).unwrap();
    assert!(app.reserve_restore(candidate).is_err());
    assert!(app.backup_restore.is_none());
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bu15_real_export_and_selection_helpers_use_feature_format_and_require_confirmation() {
    let (ctx, mut app, root) = fixture();
    let source = app.storage.as_ref().unwrap().dir.clone();
    let before_source = ledger(&source, app.storage.as_ref().unwrap());
    let memory = serde_json::to_value(&app.progress).unwrap();
    let dest = root.join("actual-ui-export");
    let calls = restore_calls();
    let report = app.export_backup_to(&dest).unwrap();
    assert_eq!(
        ledger(&source, app.storage.as_ref().unwrap()),
        before_source,
        "export never saves or stops current work"
    );
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    let candidate = backup::prepare(dest.clone()).expect("UI helper exported a valid backup");
    assert_eq!(candidate.is_legacy(), cfg!(feature = "early-trial"));
    #[cfg(not(feature = "early-trial"))]
    assert!(report.contains("進行中・未保存の件数は未確認"), "{report}");
    #[cfg(feature = "early-trial")]
    assert!(report.contains("バックアップ"));
    let before = ledger(&root, app.storage.as_ref().unwrap());
    app.prepare_restore_from(dest).unwrap();
    assert!(
        app.recheck_reserved_restore().is_ok(),
        "selection helper must perform the feature-specific preview contract"
    );
    for _ in 0..3 {
        draw(&ctx, &mut app, egui::vec2(1150.0, 950.0), vec![]);
    }
    assert_eq!(restore_calls(), calls);
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    click(&ctx, &mut app, false);
    assert!(app.backup_restore.is_none());
    assert_eq!(restore_calls(), calls);
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn bu16_invalid_selection_preserves_state_and_can_retry_a_valid_bundle() {
    let (ctx, mut app, root) = fixture();
    let valid = root.join("valid");
    app.export_backup_to(&valid).unwrap();
    let invalid = root.join("invalid");
    fs::create_dir(&invalid).unwrap();
    fs::write(invalid.join("learning-backup.json"), b"corrupt").unwrap();
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let memory = serde_json::to_value(&app.progress).unwrap();
    let calls = restore_calls();
    assert!(app.prepare_restore_from(invalid).is_err());
    assert!(app.backup_restore.is_none());
    assert_eq!(restore_calls(), calls);
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    app.prepare_restore_from(valid).unwrap();
    click(&ctx, &mut app, true);
    assert!(app.backup_restore.is_none());
    assert_eq!(restore_calls(), calls + 1);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "early-trial")]
#[test]
fn bu17_trial_rejects_valid_replacement_bundle_after_confirmation_selection() {
    let (ctx, mut app, root) = fixture();
    let selected = root.join("selected");
    export_v1(&app, &selected);
    app.prepare_restore_from(selected.clone()).unwrap();
    let replacement = root.join("replacement");
    let mut next = app.progress.clone();
    next.study_seconds.insert("2026-12-15".into(), 777);
    backup::export(
        &app.storage.as_ref().unwrap().dir,
        &replacement,
        &app.deck,
        &next,
    )
    .unwrap();
    for name in ["custom.tsv", "progress.json", "learning-backup.json"] {
        fs::copy(replacement.join(name), selected.join(name)).unwrap();
    }
    let changed = backup::prepare(selected).expect("FIXTURE: replacement bundle is valid");
    assert_eq!(changed.progress.study_seconds["2026-12-15"], 777);
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let memory = serde_json::to_value(&app.progress).unwrap();
    let deck = model::deck_text(&app.deck);
    let calls = restore_calls();
    click(&ctx, &mut app, true);
    assert_eq!(restore_calls(), calls + 1);
    assert!(app.backup_restore.is_none());
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
    assert_eq!(model::deck_text(&app.deck), deck);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "early-trial")]
#[test]
fn bu18_trial_rejects_changed_public_prepared_fields_before_preservation() {
    for field in ["progress", "deck", "path"] {
        let (ctx, mut app, root) = fixture();
        let selected = root.join("selected");
        export_v1(&app, &selected);
        let other = root.join("other-valid");
        export_v1(&app, &other);
        let mut candidate = backup::prepare(selected).unwrap();
        match field {
            "progress" => {
                candidate
                    .progress
                    .study_seconds
                    .insert("2026-12-15".into(), 777);
            }
            "deck" => candidate.deck[0].meaning = "改変した合成教材".into(),
            "path" => candidate.path = other,
            _ => unreachable!(),
        }
        candidate
            .progress
            .validate()
            .expect("FIXTURE: valid changed public fields");
        app.reserve_restore(candidate).unwrap();
        let before = ledger(&root, app.storage.as_ref().unwrap());
        let memory = serde_json::to_value(&app.progress).unwrap();
        let deck = model::deck_text(&app.deck);
        let calls = restore_calls();
        click(&ctx, &mut app, true);
        assert_eq!(restore_calls(), calls + 1, "{field}");
        assert!(app.backup_restore.is_none(), "{field}");
        assert_eq!(
            ledger(&root, app.storage.as_ref().unwrap()),
            before,
            "{field}"
        );
        assert_eq!(
            serde_json::to_value(&app.progress).unwrap(),
            memory,
            "{field}"
        );
        assert_eq!(model::deck_text(&app.deck), deck, "{field}");
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(feature = "early-trial")]
#[test]
fn bu19_trial_disk_only_history_refuses_reservation_before_preservation() {
    let (_ctx, mut app, root) = fixture();
    let selected = root.join("selected");
    export_v1(&app, &selected);
    let memory = app.progress.clone();
    let mut history = history_fixture::Bundle::new(root.join("synthetic-history"), 19);
    let (history_root, _, _) = history_fixture::full_history(&mut history);
    install_current_history(&mut app, &history);
    app.progress = memory.clone();
    assert!(app.progress.audio_history.is_none());
    assert_eq!(
        app.storage
            .as_ref()
            .unwrap()
            .read_progress()
            .unwrap()
            .audio_history,
        Some(history_root)
    );
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let calls = restore_calls();
    assert!(app.prepare_restore_from(selected).is_err());
    assert!(app.backup_restore.is_none());
    assert_eq!(restore_calls(), calls);
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(
        serde_json::to_value(&app.progress).unwrap(),
        serde_json::to_value(memory).unwrap()
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "early-trial")]
#[test]
fn bu20_trial_disk_only_history_after_reservation_refuses_apply_before_preservation() {
    let (ctx, mut app, root) = fixture();
    let selected = root.join("selected");
    export_v1(&app, &selected);
    app.prepare_restore_from(selected).unwrap();
    let memory = app.progress.clone();
    let mut history = history_fixture::Bundle::new(root.join("synthetic-history"), 20);
    let (history_root, _, _) = history_fixture::full_history(&mut history);
    install_current_history(&mut app, &history);
    app.progress = memory.clone();
    assert!(app.progress.audio_history.is_none());
    assert_eq!(
        app.storage
            .as_ref()
            .unwrap()
            .read_progress()
            .unwrap()
            .audio_history,
        Some(history_root)
    );
    let before = ledger(&root, app.storage.as_ref().unwrap());
    let calls = restore_calls();
    click(&ctx, &mut app, true);
    assert_eq!(restore_calls(), calls + 1);
    assert!(app.backup_restore.is_none());
    assert_eq!(ledger(&root, app.storage.as_ref().unwrap()), before);
    assert_eq!(
        serde_json::to_value(&app.progress).unwrap(),
        serde_json::to_value(memory).unwrap()
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
