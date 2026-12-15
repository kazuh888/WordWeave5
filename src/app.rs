use crate::app::controls::UiControls as _;

#[cfg(all(test, feature = "early-trial"))]
pub(crate) mod early_trial_startup_tests {
    use super::*;
    use crate::media::{early_trial_startup_tests::isolated, watch_recording_starts};
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        fs::{self, OpenOptions},
        os::windows::fs::{MetadataExt, OpenOptionsExt},
        path::Path,
    };

    const OLD: &str = r#"{"version":2,"audio_history":null,"settings":{"topic":"synthetic old"},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{}}"#;
    const NEXT: &str = r#"{"version":2,"audio_history":null,"settings":{"topic":"synthetic recovered"},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{}}"#;
    const OLD_DECK: &str = "id\tbase\tmeaning\tlevel\tbusiness\televated\tregister\tusage\tcontext\texample\ttranslation\tanswers\tquestion\texplanation\ttag\net_old\told\t古い\t中学\told\told\t標準\t合成用法\t合成状況\tIt is ___.\t古い。\told\t合成質問\t合成解説\t合成\n";
    const NEXT_DECK: &str = "id\tbase\tmeaning\tlevel\tbusiness\televated\tregister\tusage\tcontext\texample\ttranslation\tanswers\tquestion\texplanation\ttag\net_next\tnew\t新しい\t中学\tnew\tnew\t標準\t合成用法\t合成状況\tIt is ___.\t新しい。\tnew\t合成質問\t合成解説\t合成\n";
    const RECOVERY_ERROR: &str = "試用データの回復または初期化を完了できませんでした。試用内では回復がすでに適用されている場合や、途中で停止している場合があります。";
    const RESTORE_ERROR: &str =
        "音声履歴を含むため、早期試用には復元しない。現在の記録は変更していない。";
    type Ledger = BTreeMap<PathBuf, (u32, Vec<u8>)>;

    pub(crate) fn ledger(root: &Path) -> Ledger {
        fn visit(base: &Path, dir: &Path, out: &mut Ledger) {
            for item in fs::read_dir(dir).unwrap() {
                let path = item.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                assert_eq!(
                    meta.file_attributes() & 0x400,
                    0,
                    "synthetic fixture must not contain reparse points"
                );
                let bytes = if path.file_name().unwrap() == "app.lock" {
                    meta.len().to_le_bytes().to_vec()
                } else if meta.is_file() {
                    fs::read(&path).unwrap()
                } else {
                    vec![]
                };
                out.insert(
                    path.strip_prefix(base).unwrap().to_owned(),
                    (meta.file_attributes() & 0x10, bytes),
                );
                if meta.is_dir() {
                    visit(base, &path, out);
                }
            }
        }
        let mut result = Ledger::new();
        visit(root, root, &mut result);
        result
    }

    pub(crate) fn seed_roots(base: &Path) -> PathBuf {
        let normal = base.join("local/WordWeave5");
        let trial = base.join("local/WordWeave5-EarlyTrial");
        fs::create_dir(&normal).unwrap();
        fs::create_dir(&trial).unwrap();
        for name in [
            "progress.json",
            "custom.tsv",
            "assets/original.wav",
            "ink/original.json",
            "codex-work/journal.json",
            "diagnostics/session.txt",
        ] {
            let path = normal.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("normal synthetic sentinel {name}")).unwrap();
        }
        trial
    }

    fn seed_pending(trial: &Path) -> Vec<u8> {
        assert_eq!(
            model::parse_deck(OLD_DECK).unwrap().len(),
            1,
            "FIXTURE: valid old deck"
        );
        assert_eq!(
            model::parse_deck(NEXT_DECK).unwrap().len(),
            1,
            "FIXTURE: valid next deck"
        );
        let raw = serde_json::to_vec(&serde_json::json!({"old_deck":OLD_DECK,"old_progress":OLD,"deck":NEXT_DECK,"progress":NEXT})).unwrap();
        fs::write(trial.join("custom.tsv"), OLD_DECK).unwrap();
        fs::write(trial.join("progress.json"), OLD).unwrap();
        fs::write(trial.join("pending-material-commit.json"), &raw).unwrap();
        raw
    }

    fn recovery_error(result: Result<WordApp, TrialStartupFailure>) {
        let error = match result {
            Ok(_) => panic!("fatal app must not be exposed"),
            Err(error) => error,
        };
        assert!(matches!(
            error,
            TrialStartupFailure::RecoveryOrInitializationStarted
        ));
        assert_eq!(error.to_string(), RECOVERY_ERROR);
        assert!(!error.to_string().contains("変更していません"));
    }

    fn assert_recovered(trial: &Path, raw: &[u8]) {
        assert_eq!(
            fs::read(trial.join("custom.tsv")).unwrap(),
            NEXT_DECK.as_bytes(),
            "FIXTURE_STAGE: actual next deck write must be reached"
        );
        assert_eq!(
            fs::read(trial.join("progress.json")).unwrap(),
            NEXT.as_bytes(),
            "FIXTURE_STAGE: actual next progress write must be reached"
        );
        assert!(!trial.join("pending-material-commit.json").exists());
        let archives: Vec<_> = fs::read_dir(trial.join("backups"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(archives.len(), 1, "one archive, not an invented name");
        assert_eq!(fs::read(&archives[0]).unwrap(), raw);
    }

    pub(crate) fn fresh(base: &Path) -> (egui::Context, WordApp, PathBuf) {
        let trial = seed_roots(base);
        fs::write(trial.join("progress.json"), OLD).unwrap();
        let ctx = egui::Context::default();
        let app =
            WordApp::new_early_trial_with(&ctx, Storage::open().unwrap(), Storage::load, |_| {})
                .ok()
                .expect("trial factory must succeed");
        (ctx, app, trial)
    }

    fn assert_no_history(app: &WordApp) {
        assert!(app.progress.audio_history.is_none());
        assert!(app
            .storage
            .as_ref()
            .unwrap()
            .load()
            .unwrap()
            .audio_history
            .is_none());
    }

    #[derive(Clone, Copy)]
    enum TestUi {
        Backup,
        Material,
        Chat,
        Import,
    }
    fn draw(
        ctx: &egui::Context,
        app: &mut WordApp,
        kind: TestUi,
        events: Vec<egui::Event>,
        dropped_files: Vec<egui::DroppedFile>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1250.0, 1000.0),
                )),
                events,
                dropped_files,
                ..Default::default()
            },
            |ctx| match kind {
                TestUi::Backup => app.backup_confirmation(ctx),
                TestUi::Import => app.confirmations(ctx),
                TestUi::Material => {
                    egui::CentralPanel::default().show(ctx, |ui| app.material_panel(ui));
                }
                TestUi::Chat => {
                    egui::CentralPanel::default().show(ctx, |ui| app.chat_page(ui));
                }
            },
        )
    }
    fn click(ctx: &egui::Context, app: &mut WordApp, kind: TestUi, label: &str) {
        fn find(shape: &egui::epaint::Shape, label: &str) -> Option<egui::Rect> {
            match shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == label => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                }
                egui::epaint::Shape::Vec(items) => items.iter().rev().find_map(|s| find(s, label)),
                _ => None,
            }
        }
        let mut output = draw(ctx, app, kind, vec![], vec![]);
        for _ in 0..8 {
            output = draw(ctx, app, kind, vec![], vec![]);
        }
        let pos = output
            .shapes
            .iter()
            .rev()
            .find_map(|s| find(&s.shape, label).filter(|r| s.clip_rect.contains_rect(*r)))
            .expect("FIXTURE: visible actionable text must exist")
            .center();
        for pressed in [true, false] {
            draw(
                ctx,
                app,
                kind,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                vec![],
            );
        }
    }

    #[test]
    fn et04_nonhistory_json_and_settings_survive_trial_reopen() {
        isolated("app::early_trial_startup_tests::et04_nonhistory_json_and_settings_survive_trial_reopen", |base| {
            let watch = watch_recording_starts().unwrap(); let (ctx, mut app, trial) = fresh(base);
            let normal = ledger(&base.join("local/WordWeave5"));
            let candidate: Progress = serde_json::from_str(r#"{"version":2,"audio_history":null,"settings":{"minutes":7,"topic":"manual synthetic import"},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{}}"#).expect("FIXTURE: et04_nonhistory_json_and_settings_survive_trial_reopen requires valid nonhistory v2 JSON before restore");
            app.restore(candidate).unwrap(); assert_eq!(app.progress.settings.topic, "manual synthetic import"); assert_no_history(&app);
            app.begin_settings_edit(); app.settings_editor.draft.minutes = 11; app.save_settings(&ctx).unwrap(); assert_no_history(&app);
            drop(app);
            let diagnostics = Cell::new(0); let loads = Cell::new(0);
            let app = WordApp::new_early_trial_with(&egui::Context::default(), Storage::open().unwrap(), |s| { loads.set(loads.get()+1); s.load() }, |path| { assert_eq!(path, trial.join("diagnostics")); diagnostics.set(diagnostics.get()+1); }).ok().expect("reopen saved trial");
            assert_eq!((loads.get(), diagnostics.get()), (1, 1)); assert_eq!(app.progress.settings.minutes, 11); assert_eq!(app.progress.settings.topic, "manual synthetic import"); assert!(app.page == Page::Home); assert_no_history(&app);
            assert_eq!(ledger(&base.join("local/WordWeave5")), normal); assert_eq!(watch.calls(), 0); drop(app);
        });
    }

    #[test]
    fn et04_backup_confirmation_cancel_and_approved_restore_keep_history_none() {
        isolated("app::early_trial_startup_tests::et04_backup_confirmation_cancel_and_approved_restore_keep_history_none", |base| {
            let watch = watch_recording_starts().unwrap(); let (ctx, mut app, trial) = fresh(base);
            app.progress.chats.push(wordweave5::chat::Conversation::new()); app.progress.chats[0].draft = "保存済みの合成会話".into(); app.persist(); assert_no_history(&app);
            let backup = base.join("explicit-backup"); wordweave5::backup::export(&trial, &backup, &app.deck, &app.progress).unwrap();
            app.progress.chats[0].draft = "現在の未保存会話".into(); let memory = serde_json::to_value(&app.progress).unwrap(); let before = ledger(base);
            app.prepare_restore_from(backup.clone()).unwrap();
            draw(&ctx, &mut app, TestUi::Backup, vec![], vec![]);
            assert_eq!(ledger(base), before); assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
            click(&ctx, &mut app, TestUi::Backup, "キャンセル"); assert!(app.backup_restore.is_none()); assert_eq!(ledger(base), before); assert_eq!(serde_json::to_value(&app.progress).unwrap(), memory);
            app.prepare_restore_from(backup).unwrap();
            click(&ctx, &mut app, TestUi::Backup, "内容を確認して復元する");
            assert!(app.backup_restore.is_none()); assert_eq!(app.progress.chats[0].draft, "保存済みの合成会話"); assert_no_history(&app); assert_eq!(watch.calls(), 0); drop(app);
        });
    }

    #[test]
    fn et04_material_import_cancel_then_approval_and_word_cache_keep_history_none() {
        isolated("app::early_trial_startup_tests::et04_material_import_cancel_then_approval_and_word_cache_keep_history_none", |base| {
            let watch = watch_recording_starts().unwrap(); let (ctx, mut app, _trial) = fresh(base);
            let normal = ledger(&base.join("local/WordWeave5"));
            let items = model::parse_deck(NEXT_DECK).unwrap(); let before = ledger(base); let count = app.deck.len();
            app.pending_import = Some(items.clone()); draw(&ctx, &mut app, TestUi::Import, vec![], vec![]);
            assert_eq!(app.deck.len(), count); assert_eq!(ledger(base), before);
            click(&ctx, &mut app, TestUi::Import, "キャンセル"); assert!(app.pending_import.is_none()); assert_eq!(app.deck.len(), count); assert_eq!(ledger(base), before);
            app.pending_import = Some(items); click(&ctx, &mut app, TestUi::Import, "取り込む");
            assert!(app.pending_import.is_none()); assert_eq!(app.deck.iter().filter(|e| e.id == "et_next").count(), 1); assert_no_history(&app);
            app.cache_words("syntheticword\nextraordinary\n").unwrap(); app.persist(); assert!(app.words.iter().any(|w| w == "syntheticword")); assert_no_history(&app);
            assert_eq!(ledger(&base.join("local/WordWeave5")), normal); assert_eq!(watch.calls(), 0); drop(app);
        });
    }

    #[test]
    fn et04_generated_proposal_requires_visible_approval_and_keeps_history_none() {
        isolated("app::early_trial_startup_tests::et04_generated_proposal_requires_visible_approval_and_keeps_history_none", |base| {
            let watch = watch_recording_starts().unwrap(); let (ctx, mut app, trial) = fresh(base);
            app.progress.chats.push(wordweave5::chat::Conversation::new());
            let proposal = harness_tests::material_ui_draft(&app); proposal.ready(&app.deck, false).expect("FIXTURE: valid independent synthetic proposal");
            let id = proposal.candidate.id.clone(); let old = app.deck.iter().find(|e| e.id == id).unwrap().meaning.clone();
            app.progress.material_draft = Some(proposal.clone()); app.persist();
            let disk_before = fs::read(trial.join("progress.json")).unwrap(); let custom_before = fs::read(trial.join("custom.tsv")).ok();
            draw(&ctx, &mut app, TestUi::Material, vec![], vec![]);
            assert_eq!(app.deck.iter().find(|e| e.id == id).unwrap().meaning, old); assert_eq!(fs::read(trial.join("progress.json")).unwrap(), disk_before); assert_eq!(fs::read(trial.join("custom.tsv")).ok(), custom_before);
            click(&ctx, &mut app, TestUi::Material, "教材案を破棄"); assert!(app.progress.material_draft.is_none()); assert_eq!(app.deck.iter().find(|e| e.id == id).unwrap().meaning, old); assert_eq!(fs::read(trial.join("custom.tsv")).ok(), custom_before); assert_no_history(&app);
            app.progress.material_draft = Some(proposal); click(&ctx, &mut app, TestUi::Material, "内容を確認して教材に登録");
            assert!(app.progress.material_draft.is_none()); assert_eq!(app.deck.iter().find(|e| e.id == id).unwrap().meaning, "合成の新しい意味🐈"); assert_eq!(app.progress.material_sources.len(), 1); assert_no_history(&app); assert_eq!(watch.calls(), 0); drop(app);
        });
    }

    #[test]
    fn et04_explicit_attachment_and_drop_cancel_approval_keep_history_none() {
        isolated("app::early_trial_startup_tests::et04_explicit_attachment_and_drop_cancel_approval_keep_history_none", |base| {
            let watch = watch_recording_starts().unwrap(); let (ctx, mut app, _trial) = fresh(base);
            app.progress.chats.push(wordweave5::chat::Conversation::new()); app.progress.chats[0].draft = "送信しない合成質問".into(); app.persist();
            // Q01 permits an explicitly chosen synthetic input inside normal root.
            let chosen = base.join("local/WordWeave5/chosen-note.txt"); fs::write(&chosen, "synthetic manual input").unwrap();
            let normal = ledger(&base.join("local/WordWeave5")); let id = app.progress.chats[0].id.clone(); app.attach_chat_file(&id, &chosen).unwrap(); assert_no_history(&app);
            let dropped = base.join("dropped-note.txt"); fs::write(&dropped, "synthetic drop input").unwrap();
            let before = ledger(base); let count = app.progress.chats[0].draft_attachments.len();
            let drop_file = || vec![egui::DroppedFile { path: Some(dropped.clone()), ..Default::default() }];
            draw(&ctx, &mut app, TestUi::Chat, vec![], drop_file());
            assert!(app.pending_chat_drop.is_some()); assert_eq!(app.progress.chats[0].draft_attachments.len(), count); assert_eq!(ledger(base), before);
            click(&ctx, &mut app, TestUi::Chat, "キャンセル"); assert!(app.pending_chat_drop.is_none()); assert_eq!(ledger(base), before); assert_eq!(app.progress.chats[0].draft_attachments.len(), count);
            draw(&ctx, &mut app, TestUi::Chat, vec![], drop_file()); click(&ctx, &mut app, TestUi::Chat, "メッセージに添付");
            assert!(app.pending_chat_drop.is_none()); assert_eq!(app.progress.chats[0].draft_attachments.len(), count+1); assert!(app.progress.chats[0].exchanges.is_empty()); assert_eq!(app.progress.chats[0].draft, "送信しない合成質問"); assert!(app.pending.is_none() && app.pending_chat_file_send.is_none()); assert_no_history(&app);
            assert_eq!(ledger(&base.join("local/WordWeave5")), normal); assert_eq!(watch.calls(), 0); drop(app);
        });
    }

    #[test]
    fn et_d01_real_archive_denial_after_both_writes_then_same_data_retry() {
        isolated("app::early_trial_startup_tests::et_d01_real_archive_denial_after_both_writes_then_same_data_retry", |base| {
            let watch = watch_recording_starts().unwrap();
            let trial = seed_roots(base); let raw = seed_pending(&trial);
            let normal = ledger(&base.join("local/WordWeave5"));
            let storage = Storage::open().expect("FIXTURE_STAGE: preflight must accept nonhistory pending");
            let before = ledger(&trial); // open's directory/lock creation is outside the recovery boundary.
            let held = OpenOptions::new().read(true).share_mode(3).open(trial.join("pending-material-commit.json")).unwrap();
            assert_eq!(fs::read(trial.join("pending-material-commit.json")).unwrap(), raw, "FIXTURE: lock must allow reads");
            let denied = fs::rename(trial.join("pending-material-commit.json"), trial.join("probe-must-not-exist")).unwrap_err();
            assert_eq!(denied.raw_os_error(), Some(32), "FIXTURE: real delete-sharing denial required");
            let loads = Cell::new(0); let diagnostics = Cell::new(0);
            let result = WordApp::new_early_trial_with(&egui::Context::default(), storage, |s| { loads.set(loads.get()+1); s.load() }, |_| diagnostics.set(diagnostics.get()+1));
            assert_eq!(fs::read(trial.join("custom.tsv")).unwrap(), NEXT_DECK.as_bytes(), "FIXTURE_STAGE: actual next deck write must be reached");
            assert_eq!(fs::read(trial.join("progress.json")).unwrap(), NEXT.as_bytes(), "FIXTURE_STAGE: actual next progress write must be reached");
            let mut expected = before;
            expected.insert("custom.tsv".into(), (0, NEXT_DECK.as_bytes().to_vec()));
            expected.insert("progress.json".into(), (0, NEXT.as_bytes().to_vec()));
            expected.insert("backups".into(), (0x10, vec![]));
            assert_eq!(ledger(&trial), expected, "only real recovery writes and archive directory may change");
            assert_eq!(fs::read(trial.join("pending-material-commit.json")).unwrap(), raw);
            assert_eq!((loads.get(), diagnostics.get()), (1, 0)); recovery_error(result);
            assert!(!trial.join("diagnostics").exists());
            drop(held);
            let app = WordApp::new_early_trial_with(&egui::Context::default(), Storage::open().unwrap(), Storage::load, |path| { assert_eq!(path, trial.join("diagnostics")); diagnostics.set(diagnostics.get()+1); }).ok().expect("same-data retry after unlocking must succeed");
            assert_recovered(&trial, &raw); assert_eq!(diagnostics.get(), 1);
            assert_eq!(app.progress.settings.topic, "synthetic recovered"); assert_no_history(&app);
            assert_eq!(ledger(&base.join("local/WordWeave5")), normal);
            assert_eq!(watch.calls(), 0); drop(app);
        });
    }

    #[test]
    fn et_d01_recovered_ledger_survives_actual_constructor_read_denial() {
        isolated("app::early_trial_startup_tests::et_d01_recovered_ledger_survives_actual_constructor_read_denial", |base| {
            let watch = watch_recording_starts().unwrap();
            let trial = seed_roots(base); let raw = seed_pending(&trial);
            let normal = ledger(&base.join("local/WordWeave5"));
            let held = RefCell::new(None); let recovered = RefCell::new(None);
            let loads = Cell::new(0); let diagnostics = Cell::new(0); let denied = Cell::new(false);
            let result = WordApp::new_early_trial_with(&egui::Context::default(), Storage::open().unwrap(), |s| {
                loads.set(loads.get()+1); let progress = s.load()?;
                assert_recovered(&trial, &raw); *recovered.borrow_mut() = Some(ledger(&trial));
                *held.borrow_mut() = Some(OpenOptions::new().read(true).share_mode(0).open(trial.join("custom.tsv")).unwrap());
                assert_eq!(fs::read(trial.join("custom.tsv")).unwrap_err().raw_os_error(), Some(32), "FIXTURE_STAGE: recovery succeeded before actual read denial");
                denied.set(true); Ok(progress)
            }, |_| diagnostics.set(diagnostics.get()+1));
            assert_eq!((loads.get(), diagnostics.get(), denied.get()), (1, 0, true), "FIXTURE_STAGE: loader success and real custom read denial required");
            recovery_error(result); drop(held.borrow_mut().take());
            assert_eq!(ledger(&trial), recovered.borrow().as_ref().unwrap().clone());
            assert!(!trial.join("diagnostics").exists());
            let app = WordApp::new_early_trial_with(&egui::Context::default(), Storage::open().unwrap(), |s| { loads.set(loads.get()+1); s.load() }, |_| diagnostics.set(diagnostics.get()+1)).ok().expect("unlocked constructor control");
            assert_eq!((loads.get(), diagnostics.get()), (2, 1)); assert_recovered(&trial, &raw);
            assert_eq!(ledger(&trial), recovered.borrow().as_ref().unwrap().clone());
            assert_eq!(ledger(&base.join("local/WordWeave5")), normal); assert_eq!(watch.calls(), 0); drop(app);
        });
    }

    #[test]
    fn et_d01_raw_loader_error_cannot_change_failure_stage_or_safe_text() {
        isolated("app::early_trial_startup_tests::et_d01_raw_loader_error_cannot_change_failure_stage_or_safe_text", |base| {
            let watch = watch_recording_starts().unwrap(); let trial = seed_roots(base);
            let normal = ledger(&base.join("local/WordWeave5"));
            for raw in ["synthetic-secret-key=DO-NOT-DISPLAY", "起動前の検査で停止しました。元データは変更していません。", ""] {
                let diagnostics = Cell::new(0); let loads = Cell::new(0);
                recovery_error(WordApp::new_early_trial_with(&egui::Context::default(), Storage::open().unwrap(), |_| { loads.set(loads.get()+1); Err(raw.into()) }, |_| diagnostics.set(diagnostics.get()+1)));
                assert_eq!((loads.get(), diagnostics.get()), (1, 0)); assert!(!trial.join("diagnostics").exists());
            }
            assert_eq!(ledger(&base.join("local/WordWeave5")), normal); assert_eq!(watch.calls(), 0);
        });
    }

    #[test]
    fn et04_history_json_rejected_before_backups_drafts_epoch_or_disk_change() {
        isolated("app::early_trial_startup_tests::et04_history_json_rejected_before_backups_drafts_epoch_or_disk_change", |base| {
            let watch = watch_recording_starts().unwrap(); let (_ctx, mut app, trial) = fresh(base);
            app.progress.chats.push(wordweave5::chat::Conversation::new());
            app.progress.chats[0].draft = "未保存の日本語会話".into();
            app.progress.japanese_drafts.insert(app.deck[0].id.clone(), "日本語の回答下書き".into());
            app.progress.material_draft = Some(harness_tests::material_ui_draft(&app));
            app.material_selection_epoch = 41; app.message = "既存の通知".into(); app.dirty = true;
            let mut candidate = serde_json::to_value(&app.progress).unwrap();
            candidate["audio_history"] = serde_json::json!({"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","bytes":12});
            let candidate: Progress = serde_json::from_value(candidate).expect("FIXTURE: valid structural history JSON");
            assert!(candidate.audio_history.is_some());
            let before = ledger(base); let state = serde_json::to_value(&app.progress).unwrap();
            assert_eq!(app.restore(candidate).unwrap_err(), RESTORE_ERROR);
            assert_eq!(ledger(base), before, "includes all retirement-file counts and bytes");
            assert_eq!(serde_json::to_value(&app.progress).unwrap(), state);
            assert_eq!(app.material_selection_epoch, 41); assert_eq!(app.message, "既存の通知"); assert!(app.dirty);
            assert!(app.storage.as_ref().unwrap().load().unwrap().audio_history.is_none());
            assert!(!trial.join("backups").exists()); assert_eq!(watch.calls(), 0); drop(app);
        });
    }
}

use crate::{
    ai,
    ink::Ink,
    media::{self, Recorder, Speaker},
};
use eframe::egui::{self, Color32, RichText};
mod activity;
mod chat_ui;
use activity::Activity;
mod audio_controls;
#[cfg(all(windows, not(feature = "early-trial")))]
mod audio_history_compare_ui;
#[cfg(all(windows, not(feature = "early-trial")))]
mod audio_history_ui;
mod backup_ui;
mod chat_media;
mod chrome;
mod color_theme;
mod control_settings;
pub(crate) mod controls;
mod conversation_trash;
mod dashboard;
#[cfg(test)]
mod gfm_tests;
#[cfg(test)]
mod harness_tests;
#[cfg(all(test, windows, not(feature = "early-trial")))]
mod history_job_ui_tests;
#[cfg(all(windows, not(feature = "early-trial")))]
mod history_jobs;
#[cfg(all(test, windows, not(feature = "early-trial")))]
mod history_jobs_tests;
#[cfg(all(windows, not(feature = "early-trial")))]
mod history_playback;
#[cfg(all(test, windows, not(feature = "early-trial")))]
mod history_playback_tests;
mod home_art;
#[cfg(test)]
mod home_render_tests;
#[cfg(test)]
mod home_tests;
mod home_view;
#[cfg(test)]
mod layout_tests;
mod material_review;
mod materials_ui;
mod notifications;
mod playback_panel;
#[cfg(test)]
mod qwen_reading_tests;
mod qwen_reading_ui;
mod qwen_settings;
#[cfg(test)]
mod qwen_settings_tests;
mod run_history;
mod session_end;
mod settings_edit;
mod settings_ui;
mod stats_ui;
#[cfg(test)]
mod study_tests;
mod study_ui;
mod ux;
#[cfg(test)]
mod ux_flow_tests;
#[cfg(debug_assertions)]
pub(crate) mod visual_check;
mod vocabulary_ui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};
use wordweave5::diagnostics::{
    EntryPoint as DiagnosticEntry, ErrorClass as DiagnosticError, Event as DiagnosticEvent,
    Operation as DiagnosticOperation, Stage as DiagnosticStage,
};
use wordweave5::learning::{self, Exercise};
use wordweave5::{
    model::{self, Entry, Skill},
    scheduler::{self, Grade, Task},
    store::{self, Progress, Storage},
};

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Home,
    Study,
    Deck,
    Words,
    Chat,
    Stats,
    Settings,
}
#[derive(Clone, Copy, PartialEq)]
enum Input {
    Keyboard,
    Pen,
    Voice,
}
impl Input {
    fn name(self) -> &'static str {
        match self {
            Self::Keyboard => "keyboard",
            Self::Pen => "pen",
            Self::Voice => "voice",
        }
    }
}
struct Session {
    review_start: usize,
    queue: VecDeque<Task>,
    elapsed: Duration,
    budget: Duration,
    paused: bool,
    completed: usize,
    credited: u32,
    introduced: std::collections::BTreeMap<String, Instant>,
}
enum AiResult {
    Text(String),
    Feedback(String),
    Exercise(Exercise),
    Words(String),
    Generated(Entry),
    Updated(Entry, bool),
    Connection(String),
    ModelChoices {
        path: String,
        models: Vec<wordweave5::effort::ModelEffort>,
    },
    Chat {
        id: String,
        question: String,
        reply: wordweave5::chat_action::ChatReply,
    },
    Material(wordweave5::material::Draft),
    MaterialFailure(wordweave5::material::MaterialFailure),
    Played,
    Recovered(wordweave5::run_journal::RunRecord),
    ChatRecognized {
        id: String,
        expected: String,
        asset_id: String,
        text: String,
    },
}
struct Pending {
    kind: Activity,
    key: String,
    rx: Receiver<Result<AiResult, String>>,
    cancel: Option<Arc<AtomicBool>>,
}

struct ChatFileConsent {
    chat_id: String,
    question: String,
    attachment_ids: Vec<String>,
    attachment_names: Vec<Option<String>>,
    labels: Vec<String>,
    text_names: Vec<String>,
}
struct ChatDropProposal {
    chat_id: String,
    files: Vec<std::path::PathBuf>,
    unsupported: usize,
}
impl ChatFileConsent {
    fn matches(&self, chat: &wordweave5::chat::Conversation) -> bool {
        chat.deleted_at.is_none()
            && chat.id == self.chat_id
            && chat.draft.trim() == self.question
            && chat
                .draft_attachments
                .iter()
                .map(|a| a.original.id.as_str())
                .collect::<Vec<_>>()
                == self
                    .attachment_ids
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
            && chat
                .draft_attachments
                .iter()
                .map(|a| a.file_name.as_ref())
                .collect::<Vec<_>>()
                == self
                    .attachment_names
                    .iter()
                    .map(Option::as_ref)
                    .collect::<Vec<_>>()
    }
}

fn add_chat_text_files(
    payload: &mut serde_json::Value,
    texts: &[(String, String)],
) -> Result<(), String> {
    if texts.is_empty() {
        return Ok(());
    }
    payload["current_text_files"] = serde_json::json!(texts
        .iter()
        .map(|(name, content)| serde_json::json!({"name": name, "content": content}))
        .collect::<Vec<_>>());
    if serde_json::to_vec(payload).map_or(true, |payload| {
        payload.len() > wordweave5::chat::CONTEXT_BYTES
    }) {
        return Err("添付テキストと会話の文脈が送信上限を超えました。添付または文脈の選択を減らしてください。".into());
    }
    Ok(())
}

#[cfg(feature = "early-trial")]
#[derive(Debug)]
pub(crate) enum TrialStartupFailure {
    StorageOpenRejected { safe_message: String },
    RecoveryOrInitializationStarted,
}

#[cfg(feature = "early-trial")]
impl std::fmt::Display for TrialStartupFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StorageOpenRejected { safe_message } => f.write_str(safe_message),
            Self::RecoveryOrInitializationStarted => f.write_str(
                "試用データの回復または初期化を完了できませんでした。試用内では回復がすでに適用されている場合や、途中で停止している場合があります。",
            ),
        }
    }
}

#[cfg(feature = "early-trial")]
impl std::error::Error for TrialStartupFailure {}

#[cfg(feature = "early-trial")]
fn start_early_trial_diagnostics(path: &std::path::Path) {
    wordweave5::diagnostics::initialize(path);
    let operation = DiagnosticOperation::begin(DiagnosticEntry::Application);
    operation.event(DiagnosticStage::Startup, DiagnosticEvent::Completed);
}

pub struct WordApp {
    storage: Option<Storage>,
    fatal: Option<String>,
    #[cfg(feature = "early-trial")]
    early_trial: bool,
    progress: Progress,
    deck: Vec<Entry>,
    page: Page,
    session: Option<Session>,
    session_summary: Option<session_end::SessionSummary>,
    study_end_confirm: bool,
    current: Option<Task>,
    answer: String,
    study_focus_pending: bool,
    revealed: bool,
    matched: Option<bool>,
    hints: usize,
    input: Input,
    ink: Ink,
    speaker: Speaker,
    speech_visible: bool,
    speech_selected: Option<audio_controls::SpeechButton>,
    speech_operation: Option<DiagnosticOperation>,
    recorder: Option<Recorder>,
    qwen_dialog: Option<qwen_reading_ui::QwenDialog>,
    restore_runtime_evidence: std::rc::Rc<backup_ui::RestoreRuntimeEvidence>,
    #[cfg(not(feature = "early-trial"))]
    history_owner: Option<u64>,
    #[cfg(not(feature = "early-trial"))]
    history_jobs: history_jobs::HistoryJobs,
    #[cfg(not(feature = "early-trial"))]
    history_playback: history_playback::HistoryPlayback,
    qwen_settings: Option<qwen_settings::QwenConnectionEditor>,
    qwen_probe_transport: Option<std::sync::Arc<dyn qwen_audio::ProbeTransport>>,
    qwen_store: std::sync::Arc<dyn qwen_audio::CredentialStore>,
    qwen_summary: Option<qwen_settings::Summary>,
    qwen_settings_focus: bool,
    recording_operation: Option<DiagnosticOperation>,
    recording_cancel_confirm: bool,
    wav: Option<Vec<u8>>,
    pending: Option<Pending>,
    connection_check: Option<(String, bool)>,
    effort_catalog: Option<(String, Vec<wordweave5::effort::ModelEffort>)>,
    diagnostic_export: Option<String>,
    feedback: String,
    message: String,
    notification_open: bool,
    last_notification_alerts: [String; 3],
    notification_error: String,
    notification_attention: String,
    daily_limit_notice: Option<notifications::DailyLimitNotice>,
    material_notice: Option<notifications::MaterialNotice>,
    material_registration_receipt: Option<notifications::MaterialRegistrationReceipt>,
    daily_limit_focus_pending: bool,
    daily_limit_guidance: bool,
    codex_path_guidance: bool,
    codex_path_focus_pending: bool,
    settings_section: settings_ui::SettingsSection,
    settings_editor: settings_edit::SettingsEditor,
    color_editor: Option<color_theme::ColorEditor>,
    settings_zoom_input_target: Option<f32>,
    search: String,
    selected: usize,
    last_frame: Instant,
    last_save: Instant,
    card_start: Instant,
    font_notice: String,
    dirty: bool,
    attempted: bool,
    pending_import: Option<Vec<Entry>>,
    pending_restore: Option<Progress>,
    exercise: Option<Exercise>,
    revision: bool,
    words: Vec<String>,
    word_search: String,
    selected_word: String,
    draft_text: String,
    batch_queue: VecDeque<String>,
    batch_running: bool,
    saved_generated_words: Vec<String>,
    fetch_then_generate: bool,
    provided_words: String,
    replacement_phrase: String,
    replacement_meaning: String,
    replacement_conditions: String,
    chat_selected: usize,
    material_base: String,
    material_target: String,
    material_mode: wordweave5::material::Mode,
    material_selection_epoch: u64,
    material_same_base: bool,
    chat_target: String,
    chat_material_open: bool,
    chat_context_open: bool,
    chat_trash_open: bool,
    conversation_trash_open: bool,
    pending_chat_delete: Option<String>,
    pending_chat_rename: Option<(String, String)>,
    viewed_trash_id: Option<String>,
    chat_composer_height: f32,
    about_open: bool,
    chat_media_open: bool,
    chat_media_table_height: f32,
    chat_media_focus_ink: bool,
    exit_media_requested: bool,
    exit_media_scroll_to_warning: bool,
    pending_chat_file_send: Option<ChatFileConsent>,
    pending_chat_drop: Option<ChatDropProposal>,
    chat_recording_id: Option<String>,
    annotation: crate::annotation::Annotation,
    media_preview: Option<(String, egui::TextureHandle)>,
    preview_pixels: Option<(String, egui::ColorImage)>,
    file_preview: Option<(String, String, bool)>,
    run_history_open: bool,
    run_records: Vec<wordweave5::run_journal::RunRecord>,
    backup_restore: Option<backup_ui::RestoreReservation>,
    backup_preview_error: Option<String>,
    unsaved_chat_audio: Option<(String, Vec<u8>)>,
    discard_audio_confirm: bool,
    discard_annotation_confirm: bool,
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}
fn now() -> i64 {
    chrono::Utc::now().timestamp()
}
fn shown(s: &str) -> &str {
    if s == "-" {
        "－"
    } else {
        s
    }
}

impl WordApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let storage = Storage::open();
        if let Ok(storage) = &storage {
            wordweave5::diagnostics::initialize(&storage.dir.join("diagnostics"));
        }
        let operation = DiagnosticOperation::begin(DiagnosticEntry::Application);
        let app = Self::new_with_storage(&cc.egui_ctx, storage);
        if app.fatal.is_some() {
            operation.fail(DiagnosticStage::Startup, DiagnosticError::Io);
        } else {
            operation.event(DiagnosticStage::Startup, DiagnosticEvent::Completed);
        }
        app
    }
    fn new_with_storage(ctx: &egui::Context, storage: Result<Storage, String>) -> Self {
        Self::new_with_storage_and_loader(ctx, storage, Storage::load)
    }

    #[cfg(feature = "early-trial")]
    pub(crate) fn new_early_trial(
        cc: &eframe::CreationContext<'_>,
        storage: Storage,
    ) -> Result<Self, TrialStartupFailure> {
        Self::new_early_trial_with(
            &cc.egui_ctx,
            storage,
            Storage::load,
            start_early_trial_diagnostics,
        )
    }

    #[cfg(feature = "early-trial")]
    fn new_early_trial_with<L, D>(
        ctx: &egui::Context,
        storage: Storage,
        loader: L,
        start_diagnostics: D,
    ) -> Result<Self, TrialStartupFailure>
    where
        L: FnOnce(&Storage) -> Result<Progress, String>,
        D: FnOnce(&std::path::Path),
    {
        let mut app = Self::new_with_storage_and_loader(ctx, Ok(storage), loader);
        if app.fatal.is_some() {
            return Err(TrialStartupFailure::RecoveryOrInitializationStarted);
        }
        app.early_trial = true;
        start_diagnostics(
            &app.storage
                .as_ref()
                .expect("accepted storage")
                .dir
                .join("diagnostics"),
        );
        Ok(app)
    }

    fn new_with_storage_and_loader<L>(
        ctx: &egui::Context,
        storage: Result<Storage, String>,
        loader: L,
    ) -> Self
    where
        L: FnOnce(&Storage) -> Result<Progress, String>,
    {
        let mut font_notice = String::new();
        let mut fonts = egui::FontDefinitions::default();
        let windows = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        let candidates = ["meiryo.ttc", "YuGothR.ttc", "msgothic.ttc"];
        if let Some(bytes) = candidates
            .iter()
            .find_map(|name| std::fs::read(windows.join("Fonts").join(name)).ok())
        {
            fonts
                .font_data
                .insert("japanese".into(), egui::FontData::from_owned(bytes).into());
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .push("japanese".into());
            }
        } else {
            font_notice =
                "日本語フォントが見つかりません。Windowsの日本語フォントを追加してください。"
                    .into();
        }
        let mut home_body = fonts.families[&egui::FontFamily::Proportional].clone();
        if let Ok(bytes) = std::fs::read(windows.join("Fonts").join("YuGothM.ttc")) {
            fonts
                .font_data
                .insert("home_body".into(), egui::FontData::from_owned(bytes).into());
            home_body.insert(0, "home_body".into());
        }
        fonts
            .families
            .insert(egui::FontFamily::Name("home_body".into()), home_body);
        let mut heading = fonts.families[&egui::FontFamily::Proportional].clone();
        if let Ok(bytes) = std::fs::read(windows.join("Fonts").join("YuGothB.ttc")) {
            fonts
                .font_data
                .insert("heading".into(), egui::FontData::from_owned(bytes).into());
            heading.insert(0, "heading".into());
        }
        fonts
            .families
            .insert(egui::FontFamily::Name("heading".into()), heading);
        let mut status_font = fonts.families[&egui::FontFamily::Proportional].clone();
        if let Ok(bytes) = std::fs::read(windows.join("Fonts").join("YuGothR.ttc")) {
            fonts.font_data.insert(
                "status_regular".into(),
                egui::FontData::from_owned(bytes).into(),
            );
            status_font.insert(0, "status_regular".into());
        }
        fonts
            .families
            .insert(egui::FontFamily::Name("status_regular".into()), status_font);
        ctx.set_fonts(fonts);
        ctx.set_visuals(egui::Visuals::light());
        let mut style = (*ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(10.0, 10.0);
        style.spacing.button_padding = egui::vec2(14.0, 9.0);
        style
            .text_styles
            .insert(egui::TextStyle::Body, home_art::home_font(19.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, home_art::home_font(16.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, home_art::home_font(18.0));
        style.text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::new(24.0, egui::FontFamily::Name("heading".into())),
        );
        style.visuals.selection.bg_fill = ux::ACCENT;
        style.visuals.selection.stroke.color = Color32::WHITE;
        style.visuals.panel_fill = Color32::from_rgb(247, 250, 253);
        style.visuals.window_fill = Color32::WHITE;
        style.visuals.override_text_color = Some(ux::INK);
        style.visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, ux::ACCENT);
        style.visuals.widgets.active.bg_stroke = egui::Stroke::new(2.0_f32, ux::ACCENT);
        ctx.set_style(style);
        let mut fatal = None;
        let storage = match storage {
            Ok(s) => Some(s),
            Err(e) => {
                fatal = Some(e);
                None
            }
        };
        let mut progress = match storage.as_ref().map(loader) {
            Some(Ok(p)) => p,
            Some(Err(e)) => {
                fatal = Some(e);
                Progress::default()
            }
            None => Progress::default(),
        };
        let builtin = format!("{}\n{}", model::BUILTIN_DECK, learning::EXTRA_DECK);
        let mut deck = match model::parse_deck(&builtin) {
            Ok(d) => d,
            Err(e) => {
                fatal = Some(e);
                Vec::new()
            }
        };
        if let Some(s) = &storage {
            let path = s.dir.join("custom.tsv");
            if path.exists() {
                match std::fs::read_to_string(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|t| model::parse_deck(&t))
                {
                    Ok(additional) => {
                        for e in additional {
                            if let Some(old) = deck.iter_mut().find(|x| x.id == e.id) {
                                *old = e;
                            } else {
                                deck.push(e);
                            }
                        }
                    }
                    Err(e) => {
                        fatal = Some(format!(
                            "追加教材を読み取れません（元ファイルは変更していません）: {e}"
                        ))
                    }
                }
            }
        }
        // Each launch starts at the user-requested standard display size.
        progress.settings.font_scale = 0.8;
        ctx.set_zoom_factor(0.8);
        progress.reconcile_deck(&deck);
        let words = storage
            .as_ref()
            .and_then(|s| read_limited(&s.dir.join("words.csv"), 2_000_000).ok())
            .and_then(|s| learning::parse_words(&s).ok())
            .unwrap_or_else(|| learning::parse_words(learning::BUNDLED_NGSL).unwrap_or_default());
        let batch_queue = storage
            .as_ref()
            .and_then(|s| read_limited(&s.dir.join("generation-queue.json"), 2_000_000).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let chat_selected = wordweave5::chat::ordered_indices(&progress.chats)
            .first()
            .copied()
            .unwrap_or(0);
        let mut speaker = Speaker::new();
        if let Err(error) = speaker
            .set_volume(progress.settings.speech_volume)
            .and_then(|_| speaker.set_repeat(progress.settings.speech_repeat))
        {
            fatal = Some(error);
        }
        let restore_runtime_evidence =
            std::rc::Rc::new(backup_ui::RestoreRuntimeEvidence::new_qwen_scope());
        speaker.bind_history_output(restore_runtime_evidence.history_output().clone());
        #[cfg(not(feature = "early-trial"))]
        let (history_jobs, history_owner) =
            history_jobs::HistoryJobs::register(&restore_runtime_evidence);
        Self {
            storage,
            fatal,
            #[cfg(feature = "early-trial")]
            early_trial: false,
            progress,
            deck,
            page: Page::Home,
            session: None,
            session_summary: None,
            study_end_confirm: false,
            current: None,
            answer: String::new(),
            study_focus_pending: true,
            revealed: false,
            matched: None,
            hints: 0,
            input: Input::Keyboard,
            ink: Ink::default(),
            speaker,
            speech_visible: false,
            speech_selected: None,
            speech_operation: None,
            recorder: None,
            qwen_dialog: None,
            restore_runtime_evidence,
            #[cfg(not(feature = "early-trial"))]
            history_jobs,
            #[cfg(not(feature = "early-trial"))]
            history_playback: history_playback::HistoryPlayback::default(),
            #[cfg(not(feature = "early-trial"))]
            history_owner,
            qwen_settings: None,
            qwen_probe_transport: None,
            qwen_store: qwen_settings::default_store(),
            qwen_summary: None,
            qwen_settings_focus: false,
            recording_operation: None,
            recording_cancel_confirm: false,
            wav: None,
            pending: None,
            connection_check: None,
            effort_catalog: None,
            diagnostic_export: None,
            feedback: String::new(),
            message: String::new(),
            notification_open: false,
            last_notification_alerts: Default::default(),
            notification_error: String::new(),
            notification_attention: String::new(),
            daily_limit_notice: None,
            material_notice: None,
            material_registration_receipt: None,
            daily_limit_focus_pending: false,
            daily_limit_guidance: false,
            codex_path_guidance: false,
            codex_path_focus_pending: false,
            settings_section: settings_ui::SettingsSection::Learning,
            settings_editor: settings_edit::SettingsEditor::default(),
            color_editor: None,
            settings_zoom_input_target: None,
            search: String::new(),
            selected: 0,
            last_frame: Instant::now(),
            last_save: Instant::now(),
            card_start: Instant::now(),
            font_notice,
            dirty: true,
            attempted: false,
            pending_import: None,
            pending_restore: None,
            exercise: None,
            revision: false,
            words,
            word_search: String::new(),
            selected_word: String::new(),
            draft_text: String::new(),
            batch_queue,
            batch_running: false,
            saved_generated_words: Vec::new(),
            fetch_then_generate: false,
            provided_words: String::new(),
            replacement_phrase: String::new(),
            replacement_meaning: String::new(),
            replacement_conditions: String::new(),
            chat_selected,
            material_base: String::new(),
            material_target: String::new(),
            material_mode: wordweave5::material::Mode::New,
            material_selection_epoch: 0,
            material_same_base: false,
            chat_target: String::new(),
            chat_material_open: false,
            chat_context_open: false,
            chat_trash_open: false,
            conversation_trash_open: false,
            pending_chat_delete: None,
            pending_chat_rename: None,
            viewed_trash_id: None,
            chat_composer_height: 165.0,
            about_open: false,
            chat_media_open: false,
            chat_media_table_height: 210.0,
            chat_media_focus_ink: false,
            exit_media_requested: false,
            exit_media_scroll_to_warning: false,
            pending_chat_file_send: None,
            pending_chat_drop: None,
            chat_recording_id: None,
            annotation: Default::default(),
            media_preview: None,
            preview_pixels: None,
            file_preview: None,
            run_history_open: false,
            run_records: Vec::new(),
            backup_restore: None,
            backup_preview_error: None,
            unsaved_chat_audio: None,
            discard_audio_confirm: false,
            discard_annotation_confirm: false,
        }
    }
    fn ensure_progress_writer_available(&self) -> Result<(), String> {
        #[cfg(not(feature = "early-trial"))]
        if self.history_jobs.writer_pending() {
            return Err("履歴を保存中です。完了後にもう一度操作してください".into());
        }
        Ok(())
    }

    fn refuse_progress_conflict(&mut self) -> bool {
        if let Err(error) = self.ensure_progress_writer_available() {
            self.notify_blocked(error);
            return true;
        }
        false
    }

    fn persist(&mut self) {
        if self.fatal.is_some() {
            return;
        }
        #[cfg(not(feature = "early-trial"))]
        if self.history_jobs.defer_progress_save() {
            self.dirty = true;
            return;
        }
        if let Some(storage) = &self.storage {
            let operation = DiagnosticOperation::begin(DiagnosticEntry::Storage);
            match storage.save_progress(&self.progress) {
                Ok(saved) => {
                    self.progress = saved;
                    operation.event(DiagnosticStage::Save, DiagnosticEvent::Completed);
                    #[cfg(all(test, not(feature = "early-trial")))]
                    self.history_jobs.note_progress_commit();
                    self.dirty = false;
                    self.last_save = Instant::now();
                }
                Err(e) => {
                    operation.fail(DiagnosticStage::Save, DiagnosticError::Io);
                    self.fatal=Some(format!("保存に失敗しました。これ以上の学習記録は変更しません。アプリを閉じる前に、設定画面から現在の記録をエクスポートしてください。原因: {e}"));
                }
            }
        }
    }
    fn reset_answer(&mut self) {
        self.answer.clear();
        self.study_focus_pending = true;
        self.revealed = false;
        self.matched = None;
        self.hints = 0;
        self.attempted = false;
        self.ink.clear();
        self.wav = None;
        self.feedback.clear();
        self.card_start = Instant::now();
        self.exercise = None;
        self.revision = false;
        self.stop_speech();
    }
    fn key(&self) -> String {
        self.current
            .as_ref()
            .map(|t| t.key(&self.deck))
            .unwrap_or_default()
    }
    fn study_queue(&self, minutes: u32) -> VecDeque<Task> {
        let max_new = if minutes <= 2 {
            self.progress.settings.new_per_day.min(1)
        } else {
            self.progress.settings.new_per_day
        };
        scheduler::make_queue(&self.deck, &self.progress, now(), &today(), max_new)
    }
    fn start(&mut self, minutes: u32) {
        if self.fatal.is_some()
            || self.pending.is_some()
            || self.recorder.is_some()
            || self.batch_running
        {
            return;
        }
        if self.session.is_some() {
            self.page = Page::Study;
            return;
        }
        self.session_summary = None;
        self.study_end_confirm = false;
        self.message.clear();
        let queue = self.study_queue(minutes);
        self.restore_runtime_evidence.host_transition();
        self.session = Some(Session {
            review_start: self.progress.reviews.len(),
            queue,
            elapsed: Duration::ZERO,
            budget: Duration::from_secs(minutes as u64 * 60),
            paused: false,
            completed: 0,
            credited: 0,
            introduced: Default::default(),
        });
        self.page = Page::Study;
        self.next();
    }
    fn next(&mut self) {
        self.reset_answer();
        let timed_out = self.session.as_ref().is_some_and(|s| s.elapsed >= s.budget);
        if timed_out {
            self.finish_session(session_end::EndReason::Time);
            return;
        }
        let stamp = now();
        let eligible = self.session.as_ref().and_then(|s| {
            s.queue.iter().position(|task| {
                task.introduce
                    || self
                        .progress
                        .memories
                        .get(&task.key(&self.deck))
                        .map_or(true, |m| m.due <= stamp)
            })
        });
        self.current =
            eligible.and_then(|pos| self.session.as_mut().and_then(|s| s.queue.remove(pos)));
        if let Some(task) = &self.current {
            if !task.introduce && matches!(task.skill, Skill::Recall | Skill::Listening) {
                self.hints = self
                    .progress
                    .memories
                    .get(&task.key(&self.deck))
                    .map(|m| m.cue_chars as usize)
                    .unwrap_or(0);
            }
        }
        if self.current.is_none() {
            self.finish_session(session_end::EndReason::NoTasks);
        }
    }
    fn credit_time(&mut self) {
        if let Some(s) = self.session.as_mut() {
            let whole = s.elapsed.as_secs().min(u32::MAX as u64) as u32;
            let delta = whole.saturating_sub(s.credited);
            if delta > 0 {
                *self.progress.study_seconds.entry(today()).or_default() += delta;
                s.credited = whole;
                self.dirty = true;
            }
        }
    }
    fn finish(&mut self) {
        self.finish_session(session_end::EndReason::Manual);
    }
    fn finish_session(&mut self, reason: session_end::EndReason) {
        if self.session.is_none() || self.pending.is_some() || self.recorder.is_some() {
            return;
        }
        if self.current.is_some() && self.refuse_progress_conflict() {
            return;
        }
        self.credit_time();
        self.persist();
        if self.fatal.is_some() {
            return;
        }
        if let Some(s) = self.session.take() {
            self.restore_runtime_evidence.host_transition();
            self.session_summary = Some(session_end::SessionSummary::collect(
                &s,
                &self.progress,
                &self.deck,
                reason,
            ));
            self.message = format!(
                "今日はここまで。{}項目に回答、学習時間は{}。",
                s.completed,
                ux::duration(s.elapsed.as_secs())
            );
        }
        self.current = None;
        self.stop_speech();
        self.study_end_confirm = false;
        self.page = Page::Study;
    }
    fn grade(&mut self, grade: Grade) {
        let Some(task) = self.current.clone() else {
            return;
        };
        if self.refuse_progress_conflict() {
            return;
        }
        let key = task.key(&self.deck);
        let recently_seen = self
            .session
            .as_ref()
            .and_then(|s| s.introduced.get(&key))
            .is_some_and(|t| t.elapsed() < Duration::from_secs(45));
        let assisted = self.hints > 0 || recently_seen;
        let self_assessed = matches!(task.skill, Skill::Usage | Skill::Sentence)
            || self.input != Input::Keyboard
            || self.matched != Some(true);
        let seconds = self.card_start.elapsed().as_secs().min(600) as u32;
        self.progress.record(
            key,
            grade,
            assisted,
            self.input.name(),
            now(),
            &today(),
            seconds,
            self_assessed,
        );
        if let Some(s) = self.session.as_mut() {
            s.completed += 1;
            if grade == Grade::Again
                && s.budget.saturating_sub(s.elapsed) >= Duration::from_secs(120)
            {
                s.queue.push_back(task);
            }
        }
        self.credit_time();
        self.dirty = true;
        self.persist();
        if self.fatal.is_none() {
            self.next();
        }
    }
    fn poll_recording_limit(&mut self) {
        if self
            .recorder
            .as_ref()
            .is_some_and(|r| qwen_reading_ui::recording_stop_due(r.elapsed(), r.error().is_some()))
        {
            self.stop_recording();
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let delta = self.last_frame.elapsed().min(Duration::from_secs(1));
        self.last_frame = Instant::now();
        if self.fatal.is_none()
            && self.page == Page::Study
            && !self.study_end_confirm
            && self.pending.is_none()
            && ctx.input(|i| i.focused)
        {
            if let Some(s) = self.session.as_mut() {
                if !s.paused {
                    s.elapsed += delta;
                }
            }
        }
        self.poll_recording_limit();
        if self.last_save.elapsed() > Duration::from_secs(20) {
            self.credit_time();
            if self.dirty {
                self.persist();
            }
        }
        // A generated entry is imported transactionally. Leave its completed
        // message in the existing receiver until import can run without blocking.
        let outcome = self
            .pending
            .as_ref()
            .filter(|p| {
                p.kind != Activity::Generate || self.ensure_progress_writer_available().is_ok()
            })
            .map(|p| p.rx.try_recv());
        if let Some(result) = outcome {
            match result {
                Ok(r) => {
                    let pending = self.pending.take().unwrap();
                    self.restore_runtime_evidence.host_transition();
                    if matches!(pending.kind, Activity::Connection) || pending.key == self.key() {
                        self.message.clear();
                        match r {
                            Ok(AiResult::Text(t)) => {
                                self.answer = t;
                                self.message =
                                    "認識結果を確認し、誤認識があれば直してから回答してください。"
                                        .into();
                            }
                            Ok(AiResult::ChatRecognized {
                                id,
                                expected,
                                asset_id,
                                text,
                            }) => {
                                if let Some(chat) =
                                    self.progress.chats.iter_mut().find(|c| c.id == id)
                                {
                                    if let Some(a) = chat
                                        .draft_attachments
                                        .iter_mut()
                                        .find(|a| a.original.id == asset_id)
                                    {
                                        a.transcript = Some(text.clone());
                                    }
                                    match chat.apply_recognition(&expected, &text) {
                                        Ok(()) => self.message = "認識結果を入力欄に追加した。確認・訂正してから送信する。原録音も保存している。".into(),
                                        Err(e) => self.notify_warning(format!("{e}\n認識結果：{text}")),
                                    };
                                    self.dirty = true;
                                    self.persist();
                                }
                            }
                            Ok(AiResult::Feedback(t)) => {
                                if let Some(problem) = self.exercise.clone() {
                                    self.progress.writing_logs.push(store::WritingLog {
                                        key: pending.key.clone(),
                                        at: now(),
                                        problem,
                                        answer: self.answer.clone(),
                                        feedback: t.clone(),
                                        revision: self.revision,
                                    });
                                    self.dirty = true;
                                    self.persist();
                                }
                                self.feedback = t;
                            }
                            Ok(AiResult::Exercise(e)) => {
                                self.exercise = Some(e);
                                self.answer.clear();
                                self.study_focus_pending = true;
                                self.ink.clear();
                                self.wav = None;
                                self.feedback.clear();
                                self.revision = false;
                                self.revealed = false;
                                self.matched = None;
                                self.attempted = false;
                                self.hints = 0;
                                self.card_start = Instant::now();
                            }
                            Ok(AiResult::Words(text)) => match self.cache_words(&text) {
                                Ok(()) => {
                                    if self.fetch_then_generate {
                                        self.set_fetch_then_generate(false);
                                        self.begin_batch(
                                            learning::parse_words(&text).unwrap_or_default(),
                                        );
                                    }
                                }
                                Err(e) => {
                                    self.set_fetch_then_generate(false);
                                    self.notify_error(e);
                                }
                            },
                            Ok(AiResult::Connection(t)) => {
                                if let Some((_, success)) = self.connection_check.as_mut() {
                                    *success = true;
                                }
                                self.message = t;
                            }
                            Ok(AiResult::ModelChoices { path, models }) => {
                                if path == self.settings_for_ui().codex_path.trim() {
                                    self.message = format!("Codexから{}件のモデル候補を取得した。モデルを選びeffortを指定できる。", models.len());
                                    self.effort_catalog = Some((path, models));
                                } else {
                                    self.notify_blocked("実行ファイルの設定が変わったため、候補を再取得してください。");
                                }
                            }
                            Ok(AiResult::Recovered(record)) => {
                                let has_response = record
                                    .response
                                    .as_ref()
                                    .is_some_and(|response| !response.trim().is_empty());
                                let outcome = record.outcome.label();
                                if record.outcome == wordweave5::run_journal::Outcome::Completed
                                    && has_response
                                {
                                    self.notify_result(Ok(format!(
                                        "{outcome}。保存された応答本文は実行記録で確認できる。教材・会話には自動反映していない。"
                                    )));
                                } else if has_response {
                                    self.notify_blocked(format!(
                                        "{outcome}。保存された応答は実行記録で確認できるが、完了は確認できていない。教材・会話には自動反映していない。"
                                    ));
                                } else if record.outcome
                                    == wordweave5::run_journal::Outcome::Interrupted
                                {
                                    self.notify_blocked(format!(
                                        "{outcome}。完成した本文は取得できていない。教材・会話には自動反映していない。"
                                    ));
                                } else {
                                    self.notify_blocked(format!(
                                        "{outcome}。本文は取得できていない。教材・会話には自動反映していない。"
                                    ));
                                }
                                self.refresh_runs();
                            }
                            Ok(AiResult::Material(draft)) => {
                                self.chat_material_open = true;
                                self.material_selection_epoch =
                                    self.material_selection_epoch.wrapping_add(1);
                                self.progress.material_draft = Some(draft);
                                self.material_same_base = false;
                                self.dirty = true;
                                self.persist();
                                if self.fatal.is_none() {
                                    self.message = "教材案を作成した。「教材案を確認」で差分を確認・編集して登録してください。".into();
                                }
                            }
                            Ok(AiResult::MaterialFailure(failure)) => {
                                self.set_batch_running(false);
                                self.set_fetch_then_generate(false);
                                match failure {
                                    wordweave5::material::MaterialFailure::Evidence(detail) => {
                                        self.notify_material_diagnostic(detail)
                                    }
                                    other => self.notify_error(other.legacy_message()),
                                }
                            }
                            Ok(AiResult::Chat {
                                id,
                                question,
                                reply,
                            }) => match self.progress.complete_chat(&id, question, reply) {
                                Ok(()) => {
                                    self.chat_target.clear();
                                    self.dirty = true;
                                    self.persist();
                                    if self.fatal.is_none() && !self.dirty {
                                        self.message =
                                            "回答を会話履歴に保存した。続けて質問できる。".into();
                                    } else if self.fatal.is_none() {
                                        self.message =
                                            "回答を受け取りました。会話履歴は保存待ちです。".into();
                                    }
                                }
                                Err(e) => {
                                    self.notify_error(e);
                                }
                            },
                            Ok(AiResult::Generated(e)) => {
                                let saved_word = e.base.clone();
                                if let Err(err) = self.import_deck(vec![e]) {
                                    self.set_batch_running(false);
                                    self.notify_error(err);
                                } else {
                                    if !self.saved_generated_words.contains(&saved_word) {
                                        self.saved_generated_words.push(saved_word);
                                    }
                                    self.batch_queue.pop_front();
                                    if let Err(err) = self.save_queue() {
                                        self.set_batch_running(false);
                                        self.notify_error(err);
                                    } else {
                                        self.message = format!(
                                            "生成・登録した。残り{}語。",
                                            self.batch_queue.len()
                                        );
                                    }
                                }
                            }
                            Ok(AiResult::Updated(e, translated)) => {
                                let id = e.id.clone();
                                if let Err(err) = self.import_deck(vec![e]) {
                                    self.notify_error(err);
                                } else if translated {
                                    self.progress.japanese_drafts.remove(&id);
                                    self.dirty = true;
                                    self.persist();
                                    self.message = "日本語原文と英文・解説を登録した。".into();
                                } else {
                                    self.message = "新しい例文を追加した。".into();
                                }
                            }
                            Ok(AiResult::Played) => {}
                            Err(e) => {
                                self.set_batch_running(false);
                                self.set_fetch_then_generate(false);
                                self.notify_error(e);
                            }
                        }
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.restore_runtime_evidence.host_transition();
                    self.set_batch_running(false);
                    self.set_fetch_then_generate(false);
                    self.notify_error("処理が終了したが結果を取得できなかった。入力は保持している。Codexの処理は実行記録から状態と再取得可否を確認してから再試行する。".into());
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.batch_running
            && self.pending.is_none()
            && self.fatal.is_none()
            && self.ensure_progress_writer_available().is_ok()
        {
            self.launch_next_word();
        }
    }
    fn spawn_pending(&mut self, pending: Pending, work: impl FnOnce() + Send + 'static) -> bool {
        if self.pending.is_some() {
            return false;
        }
        let spawn = if pending.kind == Activity::Playback {
            self.restore_runtime_evidence
                .spawn_recorded_playback_worker(work)
        } else {
            self.restore_runtime_evidence.spawn_host_worker(work)
        };
        if spawn.is_err() {
            // A reservation has already been persisted. Do not retry it on every tick.
            self.set_batch_running(false);
            self.set_fetch_then_generate(false);
            self.notify_error("処理を開始できなかった。入力と未処理の語は保持している。再試行するには、もう一度操作してください。".into());
            return false;
        }
        self.pending = Some(pending);
        self.restore_runtime_evidence.host_transition();
        true
    }
    fn launch_ai(&mut self, action: u8) {
        if self.pending.is_some() || self.recorder.is_some() || self.fatal.is_some() {
            return;
        }
        if self.refuse_progress_conflict() {
            return;
        }
        let config = match ai::Config::from_settings(&self.progress.settings) {
            Ok(c) => c,
            Err(e) => {
                self.notify_error(e);
                return;
            }
        };
        let count = self.progress.ai_calls.get(&today()).copied().unwrap_or(0);
        if count >= self.progress.settings.ai_daily_limit {
            self.notify_daily_limit_rejected(
                "本日のAI送信回数の上限に達しました。無料の自己評価は続けられます。",
            );
            return;
        }
        let Some(task) = self.current.clone() else {
            return;
        };
        let entry = self.deck[task.index].clone();
        let answer = self.answer.clone();
        if task.skill == Skill::Sentence && action == 0 && self.exercise.is_none() {
            self.exercise = Some(Exercise {
                japanese: entry.translation.clone(),
                situation: entry.context.clone(),
                target: learning::target(&entry).into(),
                reference: entry.completed(),
            });
        }
        let exercise = self.exercise.clone();
        let png = if action == 1 {
            match self.ink.png() {
                Ok(p) => Some(p),
                Err(e) => {
                    self.notify_error(e);
                    return;
                }
            }
        } else {
            None
        };
        let wav = if action == 2 {
            match self.wav.clone() {
                Some(w) => Some(w),
                None => {
                    self.notify_warning("先に録音してください。");
                    return;
                }
            }
        } else {
            None
        };
        if action == 0 && answer.trim().is_empty() {
            self.notify_warning("回答または自作の英文を入力してください。");
            return;
        }
        *self.progress.ai_calls.entry(today()).or_default() += 1;
        self.dirty = true;
        self.persist();
        if self.fatal.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let key = self.key();
        let cancel = config.cancel.clone();
        if !self.spawn_pending(
            Pending {
                key,
                kind: Activity::Study,
                rx,
                cancel: Some(cancel),
            },
            move || {
                let result = match action {
                    1 => config.read_ink(png.unwrap()).map(AiResult::Text),
                    2 => config.transcribe(wav.unwrap()).map(AiResult::Text),
                    3 => config.exercise(&entry).map(AiResult::Exercise),
                    _ => match exercise {
                        Some(e) => config.assess_exercise(&entry, &e, &answer),
                        None => config.feedback(&entry, task.skill.label(), &answer),
                    }
                    .map(AiResult::Feedback),
                };
                let _ = tx.send(result);
            },
        ) {
            return;
        }
        self.message = "AIに送信中…（待ち時間は学習タイマーに含めない）".into();
    }
    fn launch_recorded_playback(&mut self) {
        self.launch_recorded_playback_with(media::playback);
    }

    fn launch_recorded_playback_with(
        &mut self,
        play: impl FnOnce(Vec<u8>, PathBuf) -> Result<(), String> + Send + 'static,
    ) {
        if self.pending.is_some() {
            return;
        }
        if let Err(error) = self
            .restore_runtime_evidence
            .check_history_output_available()
        {
            self.notify_error(error);
            return;
        }
        if let (Some(wav), Some(storage)) = (self.wav.clone(), self.storage.as_ref()) {
            let dir = storage.dir.clone();
            let (tx, rx) = mpsc::channel();
            let key = self.key();
            if !self.spawn_pending(
                Pending {
                    key,
                    kind: Activity::Playback,
                    rx,
                    cancel: None,
                },
                move || {
                    let _ = tx.send(play(wav, dir).map(|_| AiResult::Played));
                },
            ) {
                return;
            }
        }
    }
    fn start_host_recording_with(
        &mut self,
        chat_id: Option<String>,
        start: impl FnOnce(media::RecorderAttempt) -> Result<Recorder, String>,
    ) {
        if let Err(error) = self
            .restore_runtime_evidence
            .check_history_output_available()
        {
            self.notify_error(error);
            return;
        }
        if self.recorder.is_some() || !self.stop_speech() {
            return;
        }
        let operation = DiagnosticOperation::begin(DiagnosticEntry::Recording);
        let attempt = media::RecorderAttempt::new();
        let witness = attempt.witness();
        let id = witness.identity();
        self.restore_runtime_evidence
            .register_host_recorder(witness);
        match start(attempt) {
            Ok(r) => {
                operation.event(DiagnosticStage::Record, DiagnosticEvent::Started);
                self.recording_operation = Some(operation);
                self.recording_cancel_confirm = false;
                self.chat_recording_id = chat_id;
                let actual = r.identity();
                if actual != id {
                    self.restore_runtime_evidence.mark_lost();
                }
                self.recorder = Some(r);
                self.restore_runtime_evidence
                    .note_host_recorder(&actual, backup_ui::RecorderDisposition::Active);
            }
            Err(e) => {
                operation.fail(DiagnosticStage::Record, DiagnosticError::Unavailable);
                self.notify_error(e);
                self.restore_runtime_evidence
                    .note_host_recorder(&id, backup_ui::RecorderDisposition::Discarded);
            }
        }
    }

    fn take_host_recording(&mut self) -> Option<(media::RecorderIdentity, Recorder)> {
        let id = self.recorder.as_ref()?.identity();
        self.restore_runtime_evidence
            .note_host_recorder(&id, backup_ui::RecorderDisposition::Handling);
        Some((id, self.recorder.take()?))
    }

    fn stop_recording(&mut self) {
        self.recording_cancel_confirm = false;
        if let Some((key, r)) = self.take_host_recording() {
            let operation = self.recording_operation.take();
            match r.finish_with_warning() {
                Ok(captured) => {
                    if let Some(operation) = &operation {
                        if captured.warning.is_some() {
                            operation.fail(DiagnosticStage::Record, DiagnosticError::Unavailable);
                        } else {
                            operation.event(DiagnosticStage::Record, DiagnosticEvent::Completed);
                        }
                    }
                    if let Some(id) = self.chat_recording_id.take() {
                        self.save_chat_recording(&id, captured.wav);
                    } else {
                        self.wav = Some(captured.wav);
                        self.message = "録音した（次の問題に進むまでメモリ内で保持）。".into();
                    }
                    if let Some(warning) = captured.warning {
                        self.message.push_str(&format!(
                            "\n録音障害が発生したため取得できた音声だけを保持した：{warning}"
                        ));
                        self.notify_warning(self.message.clone());
                    }
                    self.restore_runtime_evidence
                        .note_host_recorder(&key, backup_ui::RecorderDisposition::Adopted);
                }
                Err(e) => {
                    if let Some(operation) = operation {
                        operation.fail(DiagnosticStage::Record, DiagnosticError::Unavailable);
                    }
                    self.chat_recording_id = None;
                    self.notify_error(e);
                    self.restore_runtime_evidence
                        .note_host_recorder(&key, backup_ui::RecorderDisposition::Discarded);
                }
            }
        }
    }
    fn say(&mut self, text: &str) {
        let settings = self.progress.settings.clone();
        self.say_with_settings(text, &settings, false);
    }

    fn say_with_settings(
        &mut self,
        text: &str,
        settings: &wordweave5::store::Settings,
        preview: bool,
    ) {
        if let Err(error) = self.check_speech_start() {
            self.notify_error(error);
            return;
        }
        let operation = DiagnosticOperation::begin(DiagnosticEntry::Playback);
        if let Err(e) = self.speaker.say_at_rate(
            text,
            &settings.voice_id,
            settings
                .speech_rate
                .unwrap_or(if settings.slow_speech { 0.8 } else { 1.0 }),
        ) {
            operation.fail(DiagnosticStage::Synthesize, DiagnosticError::Unavailable);
            self.notify_error(e);
        } else {
            if let Some(previous) = self.speech_operation.replace(operation) {
                previous.event(DiagnosticStage::Play, DiagnosticEvent::Stopped);
            }
            self.speech_visible = true;
            self.speech_selected = None;
            self.settings_editor.preview_speech = preview;
        }
    }
    fn card(&mut self, ui: &mut egui::Ui, entry: &Entry) {
        ui.heading(format!("{}  ·  {}", entry.base, entry.meaning));
        ui.small(format!(
            "{} / {}水準（目安） / {}",
            learning::kind(entry),
            entry.level,
            entry.tag
        ));
        for (label, value) in [
            ("社外メール", shown(&entry.business)),
            ("格調・文体", shown(&entry.elevated)),
            ("語調・意味", &entry.register),
        ] {
            ui.label(RichText::new(label).small().color(ux::MUTED));
            ui.add(egui::Label::new(value).wrap());
        }
        ui.add_space(7.0);
        ui.label(&entry.usage);
        ui.separator();
        ui.label(RichText::new(entry.completed()).size(22.0));
        ui.label(&entry.translation);
        if !entry.replacements.is_empty() {
            ui.ww_collapsing("言い換えと使える条件", |ui| {
                for r in &entry.replacements {
                    ui.strong(&r.phrase);
                    ui.label(&r.meaning);
                    ui.label(&r.conditions);
                    ui.separator();
                }
            });
        }
        if !entry.examples.is_empty() {
            ui.ww_collapsing(
                format!("語感を掴む例文（{}件）", entry.examples.len()),
                |ui| {
                    for (i, x) in entry.examples.iter().enumerate() {
                        ui.strong(format!("{}. {}", i + 1, x.english));
                        ui.label(&x.japanese);
                        ui.label(&x.note);
                        if ui
                            .ww_small_button(format!("例文{}を読み上げ", i + 1))
                            .clicked()
                        {
                            self.say(&x.english);
                        }
                        ui.separator();
                    }
                },
            );
        }

        if ui.ww_button("例文を聞く").clicked() {
            self.say(&entry.completed());
        }
    }
    fn home(&mut self, ui: &mut egui::Ui) {
        self.home_dashboard(ui);
    }
    fn study(&mut self, ui: &mut egui::Ui) {
        if self.current.is_none() {
            self.study_content(ui);
            return;
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(16.0, 12.0);
            ui.spacing_mut().button_padding = egui::vec2(16.0, 12.0);
            for (style, size) in [
                (egui::TextStyle::Body, 19.0),
                (egui::TextStyle::Small, 16.0),
                (egui::TextStyle::Button, 18.0),
            ] {
                ui.style_mut()
                    .text_styles
                    .insert(style, home_art::home_font(size));
            }
            ui.style_mut().text_styles.insert(
                egui::TextStyle::Heading,
                egui::FontId::new(30.0, egui::FontFamily::Name("heading".into())),
            );
            ui.style_mut().visuals.override_text_color = Some(home_art::INK);
            egui::Frame::new()
                .inner_margin(16)
                .show(ui, |ui| self.study_content(ui));
        });
    }
    fn study_content(&mut self, ui: &mut egui::Ui) {
        let Some(task) = self.current.clone() else {
            if self.session_summary.is_some() {
                self.session_result(ui);
            } else {
                self.study_start(ui);
            }
            return;
        };
        let entry = self.deck[task.index].clone();
        let (elapsed, budget, paused) = self
            .session
            .as_ref()
            .map(|s| (s.elapsed.as_secs(), s.budget.as_secs(), s.paused))
            .unwrap_or((0, 300, false));
        ux::panel(ui, false, |ui| {
            ui.horizontal_wrapped(|ui| {
                home_art::badge(ui, home_art::Icon::Book, home_art::BLUE, 48.0);
                home_art::title(ui, task.skill.label(), 26.0);
                let remaining = budget.saturating_sub(elapsed);
                ui.label(format!(
                    "残り {}:{:02}  /  今回の回答 {}回",
                    remaining / 60,
                    remaining % 60,
                    self.session.as_ref().map_or(0, |s| s.completed)
                ));
                if ui
                    .ww_button(if paused { "再開" } else { "一時停止" })
                    .clicked()
                {
                    if let Some(s) = self.session.as_mut() {
                        s.paused = !paused;
                    }
                }
                if ui
                    .add_enabled(
                        self.pending.is_none() && self.recorder.is_none(),
                        crate::app::controls::Button::new("ここで終える"),
                    )
                    .clicked()
                {
                    if !self.answer.trim().is_empty()
                        || !self.ink.empty()
                        || self.wav.is_some()
                        || self.revealed
                    {
                        self.study_end_confirm = true;
                    } else {
                        self.finish();
                    }
                }
            });
        });
        if self.current.is_none() {
            return;
        }
        if self.study_end_confirm {
            self.request_study_end(ui);
            return;
        }
        ui.label(format!(
            "学習時間 {} / 目安 {}",
            ux::duration(elapsed),
            ux::duration(budget)
        ));
        ui.add(
            egui::ProgressBar::new((elapsed as f32 / budget.max(1) as f32).min(1.0))
                .desired_height(10.0)
                .fill(home_art::BLUE),
        );
        if self.session.as_ref().is_some_and(|s| s.paused) {
            ui.label("休憩中。再開するまで学習時間は増えない。");
            if self.recorder.is_some() {
                ui.label("学習の一時停止と録音の一時停止は別である。録音は以下から操作できる。");
                self.recording_controls(ui, "録音を終了");
            }
            return;
        }
        if elapsed >= budget {
            ui.colored_label(
                Color32::from_rgb(135, 90, 15),
                "目標時間に到達。この問題を終えたら終了する。",
            );
        }
        ui.add_space(12.0);
        if task.introduce {
            ux::panel(ui, true, |ui| {
                ui.heading("はじめての項目");
                ui.label("意味と使用条件を確認しましょう。");
                self.card(ui, &entry);
            });
            ui.add_space(12.0);
            if ui.ww_button("確認した・別の問題のあとで思い出す").clicked() {
                if let Some(s) = self.session.as_mut() {
                    s.introduced.insert(task.key(&self.deck), Instant::now());
                    let mut retry = task;
                    retry.introduce = false;
                    let pos = s.queue.len().min(2);
                    s.queue.insert(pos, retry);
                }
                self.next();
            }
            return;
        }
        ux::panel(ui, true, |ui| match task.skill {
            Skill::Recall => {
                if entry.accepts(&entry.base) {
                    ui.heading(format!("{} · 場面に合う表現を思い出す", entry.meaning));
                } else {
                    ui.heading(format!("{} · {}", entry.base, entry.meaning));
                }
                ui.label(format!("場面：{}", entry.context));
                ui.add_space(8.0);
                ui.label(RichText::new(&entry.example).size(23.0));
                ui.label(&entry.translation);
                ui.small("空欄に入る語句を回答する。自然な別解は、照合後に自己評価できる。");
            }
            Skill::Usage => {
                ui.heading(format!("{} の使い分け", entry.base));
                ui.label(&entry.question);
                ui.small("日本語の短い説明でもよい。違いを自分の言葉で思い出す。");
            }
            Skill::Listening => {
                ui.heading("聞こえた語句を英語で回答する");
                ui.small("表示から答えを推測せず、音を聞いて綴る練習。");
                if ui
                    .add_enabled(
                        self.recorder.is_none(),
                        crate::app::controls::Button::new("語句を聞く / もう一度"),
                    )
                    .clicked()
                {
                    self.say(entry.answer());
                }
            }
            Skill::Sentence => {
                ui.heading("日本語から英作文する");
                ui.label(format!("対象表現：{}", learning::target(&entry)));
                if let Some(problem) = &self.exercise {
                    ui.label(format!("場面：{}", problem.situation));
                    ui.label(RichText::new(&problem.japanese).size(22.0));
                } else {
                    ui.label(format!("場面：{}", entry.context));
                    ui.label(RichText::new(&entry.translation).size(22.0));
                    ui.small(
                        "現在は教材の日本語訳を出題中。AIで別の場面の問題を作ることもできる。",
                    );
                    if ui
                        .add_enabled(
                            !self.revealed
                                && self.answer.trim().is_empty()
                                && self.ink.empty()
                                && self.wav.is_none()
                                && self.pending.is_none()
                                && self.recorder.is_none(),
                            crate::app::controls::Button::new(
                                "新しい日本語の問題を生成（Codexへ送信）",
                            ),
                        )
                        .clicked()
                    {
                        self.launch_ai(3);
                    }
                }
                ui.small("意味の一致・文法・自然さと、対象表現を使えたかを分けて確認する。");
            }
        });
        ui.add_space(12.0);
        if !self.revealed {
            ux::panel(ui, false, |ui| {
                let previous_input = self.input;
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled_ui(self.recorder.is_none() && self.pending.is_none(), |ui| {
                        ui.ww_selectable_value(&mut self.input, Input::Keyboard, "キーボード入力");
                        ui.ww_selectable_value(&mut self.input, Input::Pen, "手書き入力");
                        ui.ww_selectable_value(&mut self.input, Input::Voice, "音声入力");
                    });
                });
                if previous_input != self.input && self.input == Input::Keyboard {
                    self.study_focus_pending = true;
                }
                ui.add_enabled_ui(self.pending.is_none(), |ui| {
                    if self.input == Input::Pen {
                        self.ink.ui(ui);
                    }
                    if self.input == Input::Voice {
                        if self.recorder.is_some() {
                            self.recording_controls(ui, "録音を終了");
                        } else {
                            ui.horizontal(|ui| {
                                if ui.ww_button("録音する（英語）").clicked() {
                                    self.start_host_recording_with(
                                        None,
                                        media::RecorderAttempt::start,
                                    );
                                }
                                if ui
                                    .add_enabled(
                                        self.wav.is_some(),
                                        crate::app::controls::Button::new("自分の声を聞く"),
                                    )
                                    .clicked()
                                {
                                    self.launch_recorded_playback();
                                }
                            });
                        }
                    }
                    let check_with_key = self.study_answer_input(ui, task.skill);
                    egui::Frame::new()
                        .fill(Color32::from_rgb(255, 251, 240))
                        .corner_radius(8)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                if matches!(task.skill, Skill::Recall | Skill::Listening)
                                    && ui.ww_button("文字のヒント").clicked()
                                {
                                    self.hints =
                                        (self.hints + 1).min(entry.answer().chars().count());
                                }
                                if self.hints > 0
                                    && matches!(task.skill, Skill::Recall | Skill::Listening)
                                {
                                    ui.label(format!("ヒント：{}", entry.hint(self.hints)));
                                }
                            });
                        });
                    ui.add_enabled_ui(self.recorder.is_none(), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if self.input == Input::Pen
                                && ui
                                    .ww_button("手書き英語をAIで文字起こし（Codexへ送信）")
                                    .clicked()
                            {
                                self.launch_ai(1);
                            }
                            if self.input == Input::Voice
                                && ui
                                    .ww_button("録音をAIで文字起こし（Codexへ送信）")
                                    .clicked()
                            {
                                self.launch_ai(2);
                            }
                            let can_answer = !self.answer.trim().is_empty()
                                || (self.input == Input::Pen && !self.ink.empty())
                                || (self.input == Input::Voice && self.wav.is_some());
                            if ux::primary(ui, "回答を確認", can_answer).clicked()
                                || (check_with_key && !self.answer.trim().is_empty())
                                || ui
                                    .add(
                                        crate::app::controls::Button::new(
                                            "わからないので答えを見る",
                                        )
                                        .wrap(),
                                    )
                                    .clicked()
                            {
                                self.check_study_answer(&entry, task.skill);
                            }
                        });
                    });
                });
            });
        } else {
            ux::panel(ui, false, |ui| self.study_feedback(ui, &entry, task.skill));
        }
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("処理中…");
            });
        }
        ui.small(format!(
            "Codex（ChatGPT認証） / 本日の送信試行 {} / {}回",
            self.progress.ai_calls.get(&today()).unwrap_or(&0),
            self.progress.settings.ai_daily_limit
        ));
    }
    fn cache_words(&mut self, text: &str) -> Result<(), String> {
        let incoming = learning::parse_words(text)?;
        let mut combined = self.words.clone();
        combined.extend(incoming);
        let words = learning::parse_words(&combined.join("\n"))?;
        let storage = self.storage.as_ref().ok_or("保存先がありません。")?;
        store::atomic_write(&storage.dir.join("words.csv"), words.join("\n").as_bytes())?;
        self.words = words;
        self.message = format!("候補{}語を保存した。", self.words.len());
        Ok(())
    }
    fn save_queue(&self) -> Result<(), String> {
        let storage = self.storage.as_ref().ok_or("保存先がありません。")?;
        store::atomic_write(
            &storage.dir.join("generation-queue.json"),
            &serde_json::to_vec(&self.batch_queue).map_err(|e| e.to_string())?,
        )
    }
    fn set_batch_running(&mut self, running: bool) {
        if self.batch_running != running {
            self.batch_running = running;
            self.restore_runtime_evidence.host_transition();
        }
    }
    fn set_fetch_then_generate(&mut self, enabled: bool) {
        if self.fetch_then_generate != enabled {
            self.fetch_then_generate = enabled;
            self.restore_runtime_evidence.host_transition();
        }
    }
    fn begin_batch(&mut self, words: Vec<String>) {
        if self.pending.is_some() || self.session.is_some() || self.fatal.is_some() {
            return;
        }
        if self.refuse_progress_conflict() {
            return;
        }
        let deck = &self.deck;
        let existing = |w: &str| {
            deck.iter().any(|e| {
                e.id.starts_with("web_")
                    && model::normalize(&e.base) == model::normalize(w)
                    && !e.examples.is_empty()
            })
        };
        let mut selected: VecDeque<String> = words
            .into_iter()
            .filter(|w| !existing(w))
            .take(self.progress.settings.batch_words)
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        selected.retain(|w| seen.insert(model::normalize(w)));
        // Keep an interrupted queue; new requests are appended without losing prior work.
        for word in selected {
            if !self.batch_queue.contains(&word) {
                self.batch_queue.push_back(word);
            }
        }
        self.batch_queue.retain(|w| !existing(w));
        if self.batch_queue.is_empty() {
            self.notify_blocked(
                "対象語はすべて自動生成・登録済みである。例文追加は教材画面から実行できる。",
            );
            return;
        }
        if let Err(e) = self.save_queue() {
            self.notify_error(e);
            return;
        }
        self.set_batch_running(true);
        self.message = format!("{}語の生成・登録を開始する。", self.batch_queue.len());
    }
    fn launch_next_word(&mut self) {
        if self.pending.is_some() {
            return;
        }
        let Some(word) = self.batch_queue.front().cloned() else {
            self.set_batch_running(false);
            self.message = "選択した語の生成・登録が完了した。".into();
            return;
        };
        // Recovery after a crash between deck save and queue save.
        if self.deck.iter().any(|e| {
            e.id.starts_with("web_")
                && model::normalize(&e.base) == model::normalize(&word)
                && !e.examples.is_empty()
        }) {
            self.batch_queue.pop_front();
            if let Err(e) = self.save_queue() {
                self.set_batch_running(false);
                self.notify_error(e);
            }
            return;
        }
        let config = match ai::Config::from_settings(&self.progress.settings) {
            Ok(c) => c,
            Err(e) => {
                self.set_batch_running(false);
                self.notify_error(e);
                return;
            }
        };
        if !self.reserve_generation() {
            self.set_batch_running(false);
            return;
        }
        let source = if learning::BUNDLED_NGSL.lines().any(|w| w == word) {
            "NGSL 1.2 / AI生成"
        } else {
            "提供語 / AI生成"
        }
        .to_string();
        let cancel = config.cancel.clone();
        let (tx, rx) = mpsc::channel();
        let started = format!(
            "{word}：言い換えと{}例文を生成中（残り{}語）",
            config.examples,
            self.batch_queue.len()
        );
        if !self.spawn_pending(
            Pending {
                key: String::new(),
                kind: Activity::Generate,
                rx,
                cancel: Some(cancel),
            },
            move || {
                let _ = tx.send(config.draft_word(&word).map(|mut e| {
                    e.tag = source;
                    AiResult::Generated(e)
                }));
            },
        ) {
            return;
        }
        self.message = started;
    }
    fn reserve_generation(&mut self) -> bool {
        if self.refuse_progress_conflict() {
            return false;
        }
        if self.progress.ai_calls.get(&today()).copied().unwrap_or(0)
            >= self.progress.settings.ai_daily_limit
        {
            self.notify_daily_limit_rejected("本日の生成上限に達した。設定の上限を変更するか、翌日、今回の操作を再実行してください。語彙の一括生成は「未処理の語から再開」で続けられます。");
            return false;
        }
        *self.progress.ai_calls.entry(today()).or_default() += 1;
        self.dirty = true;
        self.persist();
        self.fatal.is_none()
    }
    fn launch_content(&mut self, action: u8, entry: Option<Entry>) {
        if self.pending.is_some()
            || self.recorder.is_some()
            || (action != 0 && self.session.is_some())
            || self.fatal.is_some()
        {
            return;
        }
        if action == 2 {
            if self.refuse_progress_conflict() {
                return;
            }
            self.persist();
            if self.fatal.is_some() || self.storage.is_none() {
                return;
            }
        }
        let request_settings = if action == 0 {
            self.settings_for_ui()
        } else {
            &self.progress.settings
        }
        .clone();
        if action == 0 {
            self.connection_check = Some((request_settings.codex_path.trim().to_string(), false));
        }
        let config = match ai::Config::from_settings(&request_settings) {
            Ok(c) => c,
            Err(e) => {
                self.notify_error(e);
                return;
            }
        };
        let japanese = entry
            .as_ref()
            .and_then(|e| self.progress.japanese_drafts.get(&e.id))
            .cloned()
            .unwrap_or_default();
        if action == 2 && (japanese.trim().is_empty() || japanese.chars().count() > 2000) {
            self.notify_warning("日本語原文を1〜2,000文字で登録してください。");
            return;
        }
        if action != 0 && !self.reserve_generation() {
            return;
        }
        let cancel = config.cancel.clone();
        let (tx, rx) = mpsc::channel();
        if !self.spawn_pending(
            Pending {
                key: String::new(),
                rx,
                kind: if action == 0 {
                    Activity::Connection
                } else {
                    Activity::Generate
                },
                cancel: Some(cancel),
            },
            move || {
                let result = if action == 0 {
                    config.check().map(AiResult::Connection)
                } else if let Some(mut e) = entry {
                    if action == 1 {
                        config.more_examples(&e).map(|examples| {
                            e.examples.extend(examples);
                            AiResult::Updated(e, false)
                        })
                    } else {
                        config.translate(&e, &japanese).map(|x| {
                            e.examples.push(x);
                            AiResult::Updated(e, true)
                        })
                    }
                } else {
                    Err("教材を選択してください。".into())
                };
                let _ = tx.send(result);
            },
        ) {
            return;
        }
        self.message = "Codexで処理中…".into();
    }
    fn launch_chat(&mut self) {
        self.launch_chat_with_file_consent(false);
    }
    fn launch_chat_with_file_consent(&mut self, consented: bool) {
        if self.progress.chat_action.is_some() {
            self.notify_warning("確認中の教材操作を確定またはキャンセルしてから送信してください。");
            return;
        }
        if self.pending.is_some()
            || self.session.is_some()
            || self.batch_running
            || self.fatal.is_some()
        {
            return;
        }
        let Some(chat) = self.progress.chats.get(self.chat_selected) else {
            return;
        };
        if chat.exchanges.len() >= wordweave5::chat::MAX_EXCHANGES {
            self.notify_warning(
                "この会話は200往復に達した。引き継ぎメモをコピーして新しい会話を作成してください。",
            );
            return;
        }
        let mut context = match wordweave5::chat::prepare_with_catalog(
            chat,
            &self.deck,
            &self.progress.deleted_entries,
        ) {
            Ok(c) => c,
            Err(e) => {
                self.notify_error(e);
                return;
            }
        };
        let id = chat.id.clone();
        let question = chat.draft.trim().to_string();
        let attachments = chat.draft_attachments.clone();
        let images = match self.attachment_images(&attachments) {
            Ok(images) => images,
            Err(error) => {
                self.notify_error(error);
                return;
            }
        };
        let texts = match self.attachment_texts(&attachments) {
            Ok(texts) => texts,
            Err(error) => {
                self.notify_error(error);
                return;
            }
        };
        if !texts.is_empty() && !consented {
            let labels = attachments
                .iter()
                .map(|attachment| {
                    let kind = if attachment.image.is_some() {
                        "画像"
                    } else if attachment.original.kind == wordweave5::assets::AssetKind::AudioWav {
                        "音声"
                    } else {
                        "ファイル"
                    };
                    format!(
                        "{kind}：{}",
                        attachment
                            .file_name
                            .as_deref()
                            .unwrap_or(&attachment.source_text)
                    )
                })
                .collect();
            self.pending_chat_file_send = Some(ChatFileConsent {
                chat_id: id,
                question,
                attachment_ids: attachments.iter().map(|a| a.original.id.clone()).collect(),
                attachment_names: attachments.iter().map(|a| a.file_name.clone()).collect(),
                labels,
                text_names: texts.iter().map(|(name, _)| name.clone()).collect(),
            });
            return;
        }
        if let Err(error) = add_chat_text_files(&mut context.payload, &texts) {
            self.notify_error(error);
            return;
        }
        let config = match ai::Config::from_settings(&self.progress.settings) {
            Ok(c) => c,
            Err(e) => {
                self.notify_error(e);
                return;
            }
        };
        // This also saves the draft before sending, so retries and restarts
        // preserve it even when the child fails or the app is closed.
        if !self.reserve_generation() {
            return;
        }
        let cancel = config.cancel.clone();
        let (tx, rx) = mpsc::channel();
        if !self.spawn_pending(
            Pending {
                key: String::new(),
                rx,
                cancel: Some(cancel),
                kind: Activity::Chat,
            },
            move || {
                let result = config
                    .chat(context.payload, images)
                    .map(|reply| AiResult::Chat {
                        id,
                        question,
                        reply,
                    });
                let _ = tx.send(result);
            },
        ) {
            return;
        }
        self.message = "Codexに質問中…".into();
    }
    fn launch_material(&mut self) {
        if self.pending.is_some()
            || self.session.is_some()
            || self.batch_running
            || self.recorder.is_some()
            || self.fatal.is_some()
            || self.progress.material_draft.is_some()
        {
            return;
        }
        let Some(chat) = self.progress.chats.get(self.chat_selected) else {
            return;
        };
        let baseline = if self.material_mode == wordweave5::material::Mode::New {
            None
        } else {
            self.deck
                .iter()
                .find(|e| {
                    e.id == self.material_target && !self.progress.deleted_entries.contains(&e.id)
                })
                .cloned()
        };
        let request = match wordweave5::material::Request::new(
            chat,
            &self.material_base,
            self.material_mode,
            baseline,
        ) {
            Ok(r) => r,
            Err(e) => {
                self.notify_error(e);
                return;
            }
        };
        let config = match ai::Config::from_settings(&self.progress.settings) {
            Ok(c) => c,
            Err(e) => {
                self.notify_error(e);
                return;
            }
        };
        let attachments: Vec<_> = request
            .source
            .snapshots
            .iter()
            .flat_map(|s| s.exchange.attachments.clone())
            .collect();
        let images = match self.attachment_images(&attachments) {
            Ok(images) => images,
            Err(error) => {
                self.notify_error(error);
                return;
            }
        };
        if !self.reserve_generation() {
            return;
        }
        let cancel = config.cancel.clone();
        let (tx, rx) = mpsc::channel();
        if !self.spawn_pending(
            Pending {
                key: String::new(),
                rx,
                cancel: Some(cancel),
                kind: Activity::Material,
            },
            move || {
                let result = match config.material_detailed(request, images) {
                    Ok(draft) => AiResult::Material(draft),
                    Err(failure) => AiResult::MaterialFailure(failure),
                };
                let _ = tx.send(Ok(result));
            },
        ) {
            return;
        }
        self.message = "選択したチャットから教材案を作成中…".into();
    }
    fn material_panel(&mut self, ui: &mut egui::Ui) {
        use wordweave5::material::Mode;
        let idle = self.pending.is_none()
            && self.session.is_none()
            && !self.batch_running
            && self.recorder.is_none();
        if self.progress.material_draft.is_none() {
            ui.strong("チャットを教材に反映");
            ui.add_enabled_ui(idle, |ui| {
                ui.horizontal(|ui| {
                    ui.label("対象の基本語・熟語");
                    let input_tint = self.effective_tint().input;
                    if color_theme::editable_input(ui, input_tint, Color32::WHITE, |ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.material_base).char_limit(100))
                    }).changed() {
                        self.material_target.clear();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for mode in [Mode::New, Mode::Append, Mode::Correct] {
                        ui.ww_selectable_value(&mut self.material_mode, mode, mode.ui_label());
                    }
                });
                let matches: Vec<_> = self.deck.iter().filter(|e| !self.progress.deleted_entries.contains(&e.id)
                    && model::normalize(&e.base) == model::normalize(&self.material_base)).collect();
                if self.material_mode != Mode::New {
                    if matches.len() == 1 && self.material_target.is_empty() { self.material_target = matches[0].id.clone(); }
                    egui::ComboBox::from_id_salt("material-target")
                        .selected_text(matches.iter().find(|e| e.id == self.material_target)
                            .map(|e| format!("{} / {}", e.base, e.meaning)).unwrap_or_else(|| "反映先の意味・用法を選択".into()))
                        .show_ui(ui, |ui| {
                            for e in &matches {
                                ui.ww_selectable_value(&mut self.material_target, e.id.clone(), format!("{} / {} / {} [{}]", e.base, e.meaning, e.context, e.id));
                            }
                        });
                    if matches.is_empty() { ui.label("同じ基本語の教材がない。新規登録を選択するか、対象語を確認してください。"); }
                } else if !matches.is_empty() {
                    ui.label(format!("同じ基本語が{}件ある。既存教材に加える場合は追加のみ・内容を見直すを選択する。", matches.len()));
                }
                let selected = self.progress.chats.get(self.chat_selected)
                    .map(|c| c.exchanges.iter().filter(|e| e.for_material).count()).unwrap_or(0);
                ui.label(format!("教材化の対象：{selected}往復"));
                if ui.add_enabled(selected > 0, crate::app::controls::Button::new("教材案を作成")).clicked() { self.launch_material(); }
                ui.small(format!("追加のみ：{} 内容を見直す：{}",
                    Mode::Append.ui_description(), Mode::Correct.ui_description()));
            });
            return;
        }
        let mut draft = self.progress.material_draft.clone().unwrap();
        ui.label(RichText::new("チャットを教材に反映").strong());
        let proposal_title = format!("{}：{}", draft.mode.ui_label(), draft.candidate.base);
        ui.add(egui::Label::new(RichText::new(&proposal_title).strong()).truncate())
            .on_hover_text(&proposal_title);
        let source = draft.source.clone();
        let before = model::deck_text(&[draft.candidate.clone()]);
        let narrow_actions = ui.available_width() < 420.0;
        let gap = ui.spacing().item_spacing.y;
        let button_height = (ui.text_style_height(&egui::TextStyle::Button)
            + 2.0 * ui.spacing().button_padding.y)
            .max(ui.spacing().interact_size.y);
        let button_rows = if narrow_actions { 2.0 } else { 1.0 };
        let helper_height = (ui.available_height() * 0.26)
            .max(button_height + gap)
            .min(150.0)
            .min((ui.available_height() * 0.45).max(1.0));
        egui::ScrollArea::vertical()
            .id_salt("material-proposal-help")
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .max_height(helper_height)
            .show(ui, |ui| {
                for notice in &draft.notices {
                    ui.label(notice);
                }
                if ui.ww_button("元の会話を表示").clicked() {
                    self.open_material_source(&source);
                }
                ui.ww_collapsing("教材案を編集", |ui| {
                    let input_tint = self.effective_tint().input;
                    ui.add_enabled_ui(idle, |ui| edit_material(ui, &mut draft, input_tint));
                });
                if draft.mode == Mode::New
                    && self.deck.iter().any(|e| {
                        model::normalize(&e.base) == model::normalize(&draft.candidate.base)
                    })
                {
                    ui.add_enabled(
                        idle,
                        egui::Checkbox::new(
                            &mut self.material_same_base,
                            "同じ基本語の別用法として新規登録する",
                        ),
                    );
                }
                ui.label(if draft.resets_learning() {
                    "基本の説明・問題・正解等が変わるため、この教材の復習状態は再学習に戻る。"
                } else if draft.baseline.is_some() {
                    "補足の例文・言い換えの変更であるため、既存の復習成績は維持する。"
                } else {
                    "新しい教材として登録する。"
                });
            });
        let changed = before != model::deck_text(&[draft.candidate.clone()]);
        let ready = if draft
            .baseline
            .as_ref()
            .is_some_and(|e| self.progress.deleted_entries.contains(&e.id))
        {
            Err("対象教材は削除済みである。復元してから登録する。".into())
        } else {
            draft.ready(&self.deck, self.material_same_base)
        };
        let footer_rows = button_rows + if ready.is_err() { 1.0 } else { 0.0 };
        let footer_height = footer_rows * button_height + (footer_rows + 1.0) * gap;
        let comparison_height = (ui.available_height() - footer_height - gap).max(1.0);
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), comparison_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| self.material_comparison(ui, &draft),
        );
        let mut commit = false;
        let mut discard = false;
        let mut explain_failure = false;
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), footer_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                if let Err(e) = &ready {
                    let row_width = ui.available_width().max(1.0);
                    ui.horizontal(|ui| {
                        let explain = ui.ww_button("理由を詳しく確認");
                        explain_failure = explain.clicked();
                        let reason_width =
                            (row_width - explain.rect.width() - ui.spacing().item_spacing.x)
                                .max(1.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(reason_width, button_height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("material-ready-reason")
                                    .max_width(reason_width)
                                    .min_scrolled_width(0.0)
                                    .min_scrolled_height(0.0)
                                    .auto_shrink([false, false])
                                    .scroll_bar_visibility(
                                        egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                                    )
                                    .max_height(button_height)
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(RichText::new(e).color(Color32::RED))
                                                .wrap()
                                                .selectable(true),
                                        );
                                    });
                            },
                        );
                    });
                }
                ui.add_enabled_ui(idle, |ui| {
                    let mut draw_actions = |ui: &mut egui::Ui| {
                        commit = ui
                            .add_enabled(
                                ready.is_ok(),
                                crate::app::controls::Button::new("内容を確認して教材に登録"),
                            )
                            .clicked();
                        discard = ui.ww_button("教材案を破棄").clicked();
                    };
                    if narrow_actions {
                        ui.vertical(|ui| draw_actions(ui));
                    } else {
                        ui.horizontal(|ui| draw_actions(ui));
                    }
                });
            },
        );
        if changed {
            self.progress.material_draft = Some(draft.clone());
            self.dirty = true;
        }
        if explain_failure {
            if let Err(reason) = &ready {
                let deleted_target = draft
                    .baseline
                    .as_ref()
                    .is_some_and(|entry| self.progress.deleted_entries.contains(&entry.id));
                if deleted_target {
                    self.notify_error(reason.clone());
                } else {
                    match draft.validate_evidence_detailed() {
                        Err(wordweave5::material::MaterialFailure::Evidence(detail))
                            if detail.legacy_text == *reason =>
                        {
                            self.notify_material_diagnostic(detail)
                        }
                        _ => self.notify_error(reason.clone()),
                    }
                }
            }
        }
        if commit && self.refuse_progress_conflict() {
            return;
        }
        if discard {
            self.progress.material_draft = None;
            self.material_selection_epoch = self.material_selection_epoch.wrapping_add(1);
            self.dirty = true;
            self.persist();
        } else if commit {
            if let Ok(entry) = ready {
                self.material_registration_receipt = None;
                let target_base = entry.base.clone();
                let old_progress = self.progress.clone();
                let old_deck = model::deck_text(&self.deck);
                self.progress.material_sources.push(source);
                self.progress.material_draft = None;
                self.material_selection_epoch = self.material_selection_epoch.wrapping_add(1);
                if let Err(e) = self.progress.validate() {
                    self.progress = old_progress;
                    self.notify_error(e);
                    return;
                }
                match self.import_deck(vec![entry]) {
                    Ok(()) => self.notify_material_registered(target_base.clone()),
                    Err(e) => {
                        // If the deck write succeeded but progress save failed,
                        // preserve matching source metadata for recovery/export.
                        if model::deck_text(&self.deck) == old_deck {
                            self.progress = old_progress;
                        }
                        self.notify_error(format!("{target_base} の登録処理に失敗した。{e}"));
                    }
                }
            }
        }
    }
    fn open_material_source(&mut self, source: &wordweave5::material::Source) {
        if let Some(index) = self
            .progress
            .chats
            .iter()
            .position(|c| c.id == source.conversation_id)
        {
            if self.progress.chats[index].deleted_at.is_some() {
                self.viewed_trash_id = Some(source.conversation_id.clone());
                self.message = "根拠の会話はごみ箱にある。読み取り専用で表示する。".into();
                return;
            }
            self.chat_selected = index;
            self.page = Page::Chat;
            self.message = format!(
                "元の会話を表示した。参照したやり取り番号：{}",
                source
                    .exchange_indices
                    .iter()
                    .map(|i| (i + 1).to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        } else {
            self.notify_warning("元の会話は現在の学習記録にありません。");
        }
    }
    fn import_deck(&mut self, items: Vec<Entry>) -> Result<(), String> {
        self.ensure_progress_writer_available()?;
        if self.session.is_some() || self.pending.is_some() || self.recorder.is_some() {
            return Err("学習・録音・通信を終了してから取り込んでください。".into());
        }
        let storage = self.storage.as_ref().ok_or("保存先がありません。")?;
        let mut merged = self.deck.clone();
        for entry in items {
            if let Some(old) = merged.iter_mut().find(|x| x.id == entry.id) {
                *old = entry;
            } else {
                merged.push(entry);
            }
        }
        let text = model::deck_text(&merged);
        model::parse_deck(&text)?;
        let mut next = self.progress.clone();
        let changed = next.reconcile_deck(&merged);
        let saved = match wordweave5::commit::save_progress(&storage.dir, &text, &next) {
            Ok(saved) => saved,
            Err(e) => {
                if wordweave5::commit::pending(&storage.dir) {
                    self.fatal = Some(format!(
                        "教材保存が途中で停止した。再起動時に復旧する。原因：{e}"
                    ));
                }
                return Err(e);
            }
        };
        self.progress = saved;
        self.deck = merged;
        self.dirty = false;
        self.message = format!("教材を取り込んだ。{changed}項目の復習状態を更新した。");
        Ok(())
    }
    fn restore(&mut self, mut progress: Progress) -> Result<(), String> {
        self.ensure_progress_writer_available()?;
        #[cfg(feature = "early-trial")]
        if self.early_trial && progress.audio_history.is_some() {
            return Err(
                "音声履歴を含むため、早期試用には復元しない。現在の記録は変更していない。".into(),
            );
        }
        if self.color_editor.is_some() {
            return Err("配色の保存かキャンセルを終えてから復元してください。".into());
        }
        if self.session.is_some() || self.pending.is_some() || self.recorder.is_some() {
            return Err("学習・録音・通信を終了してから復元してください。".into());
        }
        let storage = self.storage.as_ref().ok_or("保存先がありません。")?;
        wordweave5::backup::verify_references(&storage.dir, &progress)?;
        wordweave5::backup::preserve_current_progress(storage, &self.progress)?;
        let current = storage.dir.join("progress.json");
        if current.exists() {
            std::fs::copy(
                &current,
                storage.dir.join(format!(
                    "progress-before-restore-{}.json",
                    chrono::Utc::now().timestamp_millis()
                )),
            )
            .map_err(|e| e.to_string())?;
        }
        // Restoring an older backup must not reset today's paid-request counter.
        let used = self.progress.ai_calls.get(&today()).copied().unwrap_or(0);
        let restored = progress.ai_calls.entry(today()).or_default();
        *restored = (*restored).max(used);
        progress.reconcile_deck(&self.deck);
        self.progress = storage.save_progress(&progress)?;
        self.material_selection_epoch = self.material_selection_epoch.wrapping_add(1);
        self.reset_chat_view_after_restore();
        self.fatal = None;
        self.dirty = false;
        self.message =
            "学習記録を復元した。必要に応じて設定画面でCodex接続を確認してください。".into();
        Ok(())
    }
    fn confirmations(&mut self, ctx: &egui::Context) {
        if let Some(items) = self.pending_import.as_ref() {
            let added = items
                .iter()
                .filter(|x| !self.deck.iter().any(|e| e.id == x.id))
                .count();
            let updated = items
                .iter()
                .filter(|x| {
                    self.deck
                        .iter()
                        .any(|e| e.id == x.id && e.to_tsv() != x.to_tsv())
                })
                .count();
            let (mut apply, mut cancel) = (false, false);
            egui::Window::new("教材の取り込みを確認")
                .collapsible(false)
                .default_width(680.0)
                .max_width((ctx.screen_rect().width() - 32.0).max(240.0))
                .show(ctx, |ui| {
                    ux::dialog_body(ui);
                    ui.label(format!("追加：{added}項目 / 内容の変更：{updated}項目"));
                    egui::ScrollArea::vertical().id_salt("import-material-diff")
                        .max_height((ctx.screen_rect().height() * 0.35).min(320.0))
                        .show(ui, |ui| {
                            ui.label("問題・解答・用法を変更した項目は再学習に戻す。追加例文・言い換えだけの変更では成績を保持する。以前の教材は退避する。");
                            for item in items {
                                let old = self.deck.iter().find(|entry| entry.id == item.id);
                                if old.is_some_and(|entry| entry.to_tsv() == item.to_tsv()) { continue; }
                                ui.push_id(&item.id, |ui| {
                                    if old.is_some() {
                                        let rows = wordweave5::material_diff::rows(old, item);
                                        let labels = rows.iter().take(6).map(|row| row.label.as_str()).collect::<Vec<_>>().join("・");
                                        ui.add(egui::Label::new(format!("変更項目：{labels}{}", if rows.len() > 6 { " ほか（詳細を展開）" } else { "" })).wrap());
                                    } else {
                                        ui.add(egui::Label::new(format!("新しい教材：{}", item.meaning)).wrap());
                                    }
                                    ui.ww_collapsing(format!("{}：{}", if old.is_some() { "変更" } else { "追加" },
                                        item.base.chars().take(40).collect::<String>()), |ui| {
                                        ui.add(egui::Label::new(format!("ID：{}", item.id)).wrap());
                                        for row in wordweave5::material_diff::rows(old, item) {
                                            ui.strong(format!("{}：{}", row.kind, row.label));
                                            if old.is_some() {
                                                ui.add(egui::Label::new(format!("変更前：{}", row.before)).wrap());
                                            }
                                            ui.add(egui::Label::new(format!("取り込み後：{}", row.after)).wrap());
                                        }
                                    });
                                });
                            }
                        });
                    ui.horizontal_wrapped(|ui| {
                        let apply_response = ui.ww_button("取り込む");
                        let cancel_response = ui.ww_button("キャンセル");
                        #[cfg(test)]
                        ui.ctx().data_mut(|data| {
                            data.insert_temp(egui::Id::new("material-import-apply"), apply_response.rect);
                            data.insert_temp(egui::Id::new("material-import-cancel"), cancel_response.rect);
                        });
                        apply = apply_response.clicked();
                        cancel = cancel_response.clicked();
                    });
                });
            if apply {
                if self.refuse_progress_conflict() {
                    return;
                }
                let items = self.pending_import.take().unwrap();
                if let Err(e) = self.import_deck(items) {
                    self.notify_error(e);
                }
            } else if cancel {
                self.pending_import = None;
            }
        }
        if self.pending_restore.is_some() {
            let (mut apply, mut cancel) = (false, false);
            egui::Window::new("学習記録の復元を確認").collapsible(false).resizable(false).show(ctx,|ui|{
                ux::dialog_body(ui);
                if self.color_editor.is_some() {
                    ui.label("配色の保存かキャンセルを終えてから復元してください。");
                }
                if self.settings_changed() { ui.label("未保存の設定変更も破棄し、バックアップの設定へ戻す。"); }
                ui.label("現在の記録を退避し、選択した記録に戻す。現在の教材と内容が異なる項目は再学習にする。");
                ui.horizontal(|ui|{
                    apply=ui.add_enabled(self.color_editor.is_none(), crate::app::controls::Button::new("復元する")).clicked();
                    cancel=ui.ww_button("キャンセル").clicked();
                });
            });
            if apply {
                if self.refuse_progress_conflict() {
                    return;
                }
                let p = self.pending_restore.take().unwrap();
                if let Err(e) = self.restore(p) {
                    self.notify_error(e);
                }
            } else if cancel {
                self.pending_restore = None;
            }
        }
    }
}

impl WordApp {
    // Host transition bookkeeping, deliberately separate from read-only snapshots.
    // This runs before a dialog can be removed or a frame can return early.
    fn note_qwen_host_coverage(&mut self) {
        if self
            .qwen_settings
            .as_ref()
            .is_some_and(|editor| !editor.runtime_evidence_matches(&self.restore_runtime_evidence))
        {
            self.restore_runtime_evidence.mark_lost();
        }
        if self
            .qwen_dialog
            .as_ref()
            .is_some_and(|dialog| !dialog.runtime_evidence_matches(&self.restore_runtime_evidence))
        {
            self.restore_runtime_evidence.mark_lost();
        }
    }
    fn update_ui(&mut self, ctx: &egui::Context) {
        #[cfg(all(test, not(feature = "early-trial")))]
        {
            history_jobs::ui_test_support::begin_frame(ctx);
            audio_history_ui::test_support::clear_frame(ctx);
        }
        #[cfg(not(feature = "early-trial"))]
        {
            self.poll_history_jobs();
            self.poll_history_browse();
            if self.history_playback.take_deferred_close_if_ready() {
                self.reissue_close(ctx);
                return;
            }
            if self.history_jobs.needs_repaint() || self.history_playback.busy() {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        if self.backup_confirmation_open() {
            self.backup_confirmation(ctx);
            return;
        }
        self.speaker.collect_retired();
        self.note_qwen_host_coverage();
        self.restore_runtime_evidence.collect_finished();
        let page_tint = self.effective_tint().page;
        let mut style = (*ctx.style()).clone();
        style.visuals.panel_fill = color_theme::blend(Color32::from_rgb(247, 250, 253), page_tint);
        style.visuals.window_fill = color_theme::blend(Color32::WHITE, page_tint);
        ctx.set_style(style);
        if self.page == Page::Settings {
            self.begin_settings_edit();
        }
        #[cfg(not(feature = "early-trial"))]
        if self.history_close_frame(ctx) {
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.handle_close(ctx) {
            return;
        }
        self.render_app(ctx);
    }

    // Reissued Close commands can bypass a native close event. Check all
    // remaining editors and live history before sending the command.
    fn reissue_close(&mut self, ctx: &egui::Context) {
        #[cfg(not(feature = "early-trial"))]
        if self.history_jobs.intercept_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.request_repaint();
            return;
        }
        if self.handle_close(ctx) {
            #[cfg(not(feature = "early-trial"))]
            if !self.history_jobs.release_close() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.request_repaint();
                return;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn handle_close(&mut self, ctx: &egui::Context) -> bool {
        #[cfg(not(feature = "early-trial"))]
        if self.history_playback.busy() {
            self.cancel_history_playback();
            self.poll_history_playback();
            if self.history_playback.needs_close_drain() {
                self.history_playback.defer_close();
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.request_repaint_after(Duration::from_millis(20));
                return false;
            }
        }
        if let Some(dialog) = self.qwen_dialog.as_mut() {
            dialog.close();
        }
        self.qwen_dialog = None;
        if self.qwen_settings.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self
                .qwen_settings
                .as_mut()
                .is_some_and(|editor| editor.request_close())
            {
                self.finish_qwen_settings();
            }
        } else if self
            .color_editor
            .as_ref()
            .is_some_and(|editor| editor.dirty())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if let Some(editor) = &mut self.color_editor {
                editor.leave_close = true;
            }
        } else if self.settings_changed() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.settings_editor.leave = Some(settings_edit::Destination::Close);
        } else {
            if self.chat_recording_id.is_some() {
                self.stop_recording();
            }
            if self.unsaved_chat_audio.is_some()
                || self.annotation.frozen()
                || !self.annotation.text.is_empty()
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.page = Page::Chat;
                self.chat_media_open = true;
                self.exit_media_requested = true;
                self.exit_media_scroll_to_warning = true;
                self.notify_blocked("終了前に未保存の録音・手書き注釈を確認してください。");
            } else {
                return true;
            }
        }
        false
    }

    fn render_app(&mut self, ctx: &egui::Context) {
        if self.qwen_settings.is_some()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            && self
                .qwen_settings
                .as_mut()
                .is_some_and(|editor| editor.request_close())
        {
            self.finish_qwen_settings();
        }
        self.tick(ctx);
        let modal_open = self.qwen_dialog.is_some()
            || self.pending_import.is_some()
            || self.pending_restore.is_some()
            || self.settings_editor.leave.is_some()
            || self
                .color_editor
                .as_ref()
                .is_some_and(|editor| editor.leave_close);
        #[cfg(not(feature = "early-trial"))]
        let history_modal =
            !modal_open && self.qwen_settings.is_none() && self.history_jobs.showing_details();
        #[cfg(not(feature = "early-trial"))]
        let modal_open = modal_open || history_modal;
        let confirming = modal_open || self.qwen_settings.is_some();
        if !confirming {
            self.handle_zoom_input(ctx);
        }
        self.navigation_chrome(ctx, confirming);
        self.guard_settings_navigation(ctx);
        self.operation_notice(ctx);
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_enabled_ui(self.qwen_settings.is_none(), |ui| {
                #[cfg(feature = "early-trial")]
                self.status_summary(ui);
                #[cfg(not(feature = "early-trial"))]
                if confirming || self.chat_material_open {
                    self.status_summary(ui);
                } else {
                    ui.horizontal(|ui| {
                        self.history_entry(ui);
                        self.status_summary(ui);
                    });
                }
            });
        });
        self.speech_controls(ctx);
        egui::CentralPanel::default().show(ctx,|ui|{
            ui.add_enabled_ui(!modal_open,|ui|{
            // Raw chat shortcuts and native drops are handled inside chat_page, outside widget enabled state.
            #[cfg(not(feature = "early-trial"))]
            if history_modal && self.page == Page::Chat { return; }
            if self.qwen_dialog.is_some() && self.page == Page::Chat { ui.label("音声評価の画面を閉じてから会話を操作してください。"); return; }
            if self.page == Page::Chat && self.fatal.is_none() {
                self.chat_page(ui);
                return;
            }
            if self.page == Page::Deck && self.fatal.is_none() {
                self.deck_page(ui);
                return;
            }
            if self.page == Page::Settings {
                self.settings(ui, ctx);
                return;
            }
            egui::ScrollArea::vertical().id_salt(format!("page-{}",self.page as u8)).show(ui,|ui|{
                if self.fatal.is_some()&&self.page!=Page::Settings {
                    ui.heading("学習を停止している");ui.label("設定画面で記録のエクスポート・復元を確認してください。元の保存ファイルは自動で初期化しない。");return;
                }
                match self.page{Page::Home=>self.home(ui),Page::Study=>self.study(ui),Page::Deck=>self.deck_page(ui),Page::Words=>self.words_page(ui),Page::Chat=>{},Page::Stats=>self.stats(ui),Page::Settings=>self.settings(ui,ctx)}
            });
            });
        });
        if self.backup_confirmation_open() {
            // Opening the picker cannot also accept the resulting preview.
            ctx.request_repaint();
            return;
        }
        self.confirmations(ctx);
        self.guard_settings_navigation(ctx);
        self.notification_window(ctx);
        self.version_dialog(ctx);
        self.run_history(ctx);
        self.conversation_trash_windows(ctx);
        self.recording_cancel_dialog(ctx);
        let media_idle = self.pending.is_none()
            && self.recorder.is_none()
            && self.session.is_none()
            && !self.batch_running
            && !confirming;
        self.chat_media_windows(ctx, media_idle);
        #[cfg(not(feature = "early-trial"))]
        if self.history_jobs.closing() {
            return;
        }
        self.chat_file_send_confirmation(ctx);
        self.media_preview_window(ctx);
        self.file_preview_window(ctx);
        self.settings_leave_dialog(ctx);
        #[cfg(not(feature = "early-trial"))]
        if self.history_jobs.closing() {
            return;
        }
        self.color_editor_window(ctx);
        #[cfg(not(feature = "early-trial"))]
        if self.history_jobs.closing() {
            return;
        }
        self.qwen_reading_window(ctx);
        #[cfg(not(feature = "early-trial"))]
        if history_modal || !confirming {
            self.history_details(ctx);
        }
        if !confirming && self.color_editor.is_none() {
            self.settings_zoom_panel(ctx);
        }
        ctx.request_repaint_after(Duration::from_millis(200));
    }
}
impl eframe::App for WordApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.backup_confirmation_open() {
            input.dropped_files.clear();
            input.hovered_files.clear();
            input.events.retain(|event| match event {
                egui::Event::Zoom(_) => false,
                egui::Event::MouseWheel { modifiers, .. } => !modifiers.ctrl && !modifiers.command,
                egui::Event::Key { key, modifiers, .. } if modifiers.ctrl || modifiers.command => {
                    !matches!(
                        key,
                        egui::Key::Plus | egui::Key::Equals | egui::Key::Minus | egui::Key::Num0
                    )
                }
                _ => true,
            });
        } else if self.qwen_dialog.is_none() && self.qwen_settings.is_none() {
            self.settings_zoom_input(ctx, input);
        }
    }
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_ui(ctx);
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        #[cfg(not(feature = "early-trial"))]
        {
            self.stop_history_playback_on_exit();
            self.history_jobs.stop_on_exit();
        }
        self.note_qwen_host_coverage();
        if let Some(dialog) = self.qwen_dialog.as_mut() {
            dialog.close();
        }
        self.qwen_dialog = None;
        self.restore_runtime_evidence.collect_finished();
        if let Some(p) = self.pending.as_ref() {
            if let Some(c) = p.cancel.as_ref() {
                c.store(true, Ordering::Relaxed);
                let _ = p.rx.recv_timeout(Duration::from_secs(2));
            }
        }
        if self.chat_recording_id.is_some() {
            self.stop_recording();
        } else if let Some((key, recorder)) = self.take_host_recording() {
            drop(recorder);
            self.restore_runtime_evidence
                .note_host_recorder(&key, backup_ui::RecorderDisposition::Discarded);
        }
        self.stop_speech();
        self.credit_time();
        if self.dirty {
            self.persist();
        }
    }
}

fn edit_material(
    ui: &mut egui::Ui,
    draft: &mut wordweave5::material::Draft,
    input_tint: wordweave5::store::TintChoice,
) {
    let append = draft.mode == wordweave5::material::Mode::Append;
    let baseline_replacements = draft
        .baseline
        .as_ref()
        .map(|e| e.replacements.len())
        .unwrap_or(0);
    let baseline_examples = draft
        .baseline
        .as_ref()
        .map(|e| e.examples.len())
        .unwrap_or(0);
    let entry = &mut draft.candidate;
    ui.ww_collapsing("基本の説明・問題を確認／編集", |ui| {
        if append { ui.small("追加モードでは既存の基本項目は変更しない。語感・文法の補足は追加例文の説明に記入する。"); }
        ui.add_enabled_ui(!append, |ui| {
            for (label, text) in [
                ("基本語の意味", &mut entry.meaning), ("学習水準", &mut entry.level),
                ("社外メールの表現", &mut entry.business), ("格調の高い表現", &mut entry.elevated),
                ("語調", &mut entry.register), ("用法・使用条件", &mut entry.usage),
                ("場面", &mut entry.context), ("空欄問題（___を1個）", &mut entry.example),
                ("完成英文の訳", &mut entry.translation), ("用法の質問", &mut entry.question),
                ("質問の解説", &mut entry.explanation), ("分類", &mut entry.tag),
            ] {
                ui.label(label);
                color_theme::editable_input(ui, input_tint, Color32::WHITE, |ui| {
                    ui.add(egui::TextEdit::multiline(text).desired_width(f32::INFINITY).desired_rows(2).char_limit(1000))
                });
            }
            let mut answers = entry.answers.join("|");
            ui.label("空欄の正解（別解は | で区切る）");
            if color_theme::editable_input(ui, input_tint, Color32::WHITE, |ui| {
                ui.add(egui::TextEdit::singleline(&mut answers).desired_width(f32::INFINITY).char_limit(1000))
            }).changed() {
                entry.answers = answers.split('|').map(|s| s.trim().to_string()).collect();
            }
        });
    });
    ui.ww_collapsing(
        format!("言い換えを確認／編集（{}件）", entry.replacements.len()),
        |ui| {
            let mut remove = None;
            for (i, r) in entry.replacements.iter_mut().enumerate() {
                ui.push_id(("material-replacement", i), |ui| {
                    ui.group(|ui| {
                        ui.add_enabled_ui(!append || i >= baseline_replacements, |ui| {
                            for (label, text) in [
                                ("語句", &mut r.phrase),
                                ("意味", &mut r.meaning),
                                ("使用条件・違い", &mut r.conditions),
                            ] {
                                ui.label(label);
                                color_theme::editable_input(ui, input_tint, Color32::WHITE, |ui| {
                                    ui.add(
                                        egui::TextEdit::multiline(text)
                                            .desired_rows(2)
                                            .desired_width(f32::INFINITY)
                                            .char_limit(1000),
                                    )
                                });
                            }
                            if ui.ww_button("この言い換えを案から除く").clicked() {
                                remove = Some(i);
                            }
                        });
                    })
                });
            }
            if let Some(i) = remove {
                entry.replacements.remove(i);
            }
            if ui
                .add_enabled(
                    entry.replacements.len() < 30,
                    crate::app::controls::Button::new("言い換え欄を追加"),
                )
                .clicked()
            {
                entry.replacements.push(model::Replacement {
                    phrase: String::new(),
                    meaning: String::new(),
                    conditions: String::new(),
                });
            }
        },
    );
    ui.ww_collapsing(
        format!("完成例文を確認／編集（{}件）", entry.examples.len()),
        |ui| {
            let mut remove = None;
            for (i, e) in entry.examples.iter_mut().enumerate() {
                ui.push_id(("material-example", i), |ui| {
                    ui.group(|ui| {
                        ui.add_enabled_ui(!append || i >= baseline_examples, |ui| {
                            for (label, text) in [
                                ("英文", &mut e.english),
                                ("日本語訳", &mut e.japanese),
                                ("語感・文法・使い方の説明", &mut e.note),
                            ] {
                                ui.label(label);
                                color_theme::editable_input(ui, input_tint, Color32::WHITE, |ui| {
                                    ui.add(
                                        egui::TextEdit::multiline(text)
                                            .desired_rows(2)
                                            .desired_width(f32::INFINITY)
                                            .char_limit(1000),
                                    )
                                });
                            }
                            if ui.ww_button("この例文を案から除く").clicked() {
                                remove = Some(i);
                            }
                        });
                    })
                });
            }
            if let Some(i) = remove {
                entry.examples.remove(i);
            }
            if ui
                .add_enabled(
                    entry.examples.len() < 200,
                    crate::app::controls::Button::new("例文欄を追加"),
                )
                .clicked()
            {
                entry.examples.push(model::Example {
                    english: String::new(),
                    japanese: String::new(),
                    note: String::new(),
                });
            }
        },
    );
}

fn read_limited(path: &std::path::Path, max: u64) -> Result<String, String> {
    if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > max {
        return Err("ファイルが大きすぎます。".into());
    }
    std::fs::read_to_string(path).map_err(|e| format!("UTF-8のファイルを読み取れません: {e}"))
}

#[cfg(test)]
mod i2_history_main_consumer {
    use super::*;
    use std::{collections::BTreeMap, fs, path::Path};
    use wordweave5::audio_history::{BlobRef, HistoryReader, RootRef, Sha256};

    const ROOT_A: &[u8] =
        br#"{"schema_version":1,"revision":0,"next_save_sequence":1,"trials":{},"receipts":{}}"#;
    const SHA_A: &str = "ad4eb5ad867a175c2c85b92de9486ce9a68e76af08b36e1a5e44433670f7f7f0";
    const SHA_B: &str = "7852cc9a55f3f85fdfba7b2edb9ecdf814cf35787df7fe13fd6ac2b85b73af97";
    const PENDING: &str = "pending-material-commit.json";

    // Drop releases the real Storage lock and cleans up even when a RED assertion unwinds.
    struct Fixture {
        app: WordApp,
        root: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let (_, mut app, root) = harness_tests::fixture();
            eprintln!("I2b-A fixture-created: {}", root.display());
            let dir = root.join("data");
            fs::create_dir_all(dir.join("audio-history/assets")).unwrap();
            fs::write(
                dir.join(format!("audio-history/assets/{SHA_A}.bin")),
                ROOT_A,
            )
            .unwrap();
            let mut disk = app.progress.clone();
            disk.audio_history = Some(history(SHA_A));
            disk.settings.topic = "disk-settings".into();
            disk.chats[0].draft = "disk-draft".into();
            fs::write(
                dir.join("progress.json"),
                serde_json::to_vec(&disk).unwrap(),
            )
            .unwrap();
            fs::write(dir.join("custom.tsv"), model::deck_text(&app.deck)).unwrap();
            let closure = HistoryReader::new(app.storage.as_ref().unwrap())
                .verify_closure(&history(SHA_A))
                .expect(
                    "the handwritten A fixture must be a valid closure before testing consumers",
                );
            assert_eq!(closure.total_bytes, 82);
            assert_eq!(closure.objects, vec![history(SHA_A).as_blob().clone()]);
            app.progress.settings.topic = "unsaved-current-settings".into();
            app.progress.chats[0].draft = "未保存の現在の下書き".into();
            app.progress
                .japanese_drafts
                .insert("i2-preserved".into(), "未保存の日本語".into());
            app.progress.material_draft = Some(harness_tests::material_ui_draft(&app));
            app.progress
                .validate()
                .expect("synthetic unsaved candidate is valid");
            app.dirty = true;
            app.message = "operation-not-completed".into();
            app.last_save = Instant::now() - Duration::from_secs(60);
            Self { app, root }
        }

        fn dir(&self) -> PathBuf {
            self.root.join("data")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            drop(self.app.storage.take());
            match fs::remove_dir_all(&self.root) {
                Ok(()) => eprintln!("I2b-A fixture-removed: {}", self.root.display()),
                Err(error) if std::thread::panicking() => {
                    eprintln!("I2b-A fixture-retained: {}: {error}", self.root.display());
                }
                Err(error) => panic!("owned fixture cleanup failed: {error}"),
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Route {
        Persist,
        Import,
        Restore,
    }

    fn history(sha: &str) -> RootRef {
        RootRef::new(BlobRef {
            sha256: Sha256::parse(sha).unwrap(),
            bytes: 82,
        })
    }

    fn imported(app: &WordApp) -> Entry {
        let mut entry = app.deck[0].clone();
        entry.id = "i2-main-consumer-import".into();
        entry.meaning = "隔離した追加教材".into();
        entry
    }

    fn restore_candidate(app: &WordApp) -> Progress {
        let mut candidate = app.progress.clone();
        candidate.settings.topic = "restored-settings".into();
        candidate.chats[0].draft = "復元する下書き".into();
        candidate
            .japanese_drafts
            .insert("i2-preserved".into(), "復元する日本語".into());
        candidate.ai_calls.insert(today(), 1);
        candidate
    }

    fn invoke(app: &mut WordApp, route: Route, candidate: Progress) -> Result<(), String> {
        match route {
            Route::Persist => {
                app.persist();
                app.fatal.clone().map_or(Ok(()), Err)
            }
            Route::Import => app.import_deck(vec![imported(app)]),
            Route::Restore => app.restore(candidate),
        }
    }

    fn value(progress: &Progress) -> serde_json::Value {
        serde_json::to_value(progress).unwrap()
    }

    fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.file_name().unwrap() == "app.lock" {
                    continue;
                }
                let relative = path.strip_prefix(base).unwrap().to_owned();
                if path.is_dir() {
                    out.insert(relative, Vec::new());
                    walk(base, &path, out);
                } else {
                    out.insert(relative, fs::read(path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(dir, dir, &mut out);
        out
    }

    fn success(route: Route, stale: Option<RootRef>) {
        let mut fixture = Fixture::new();
        let dir = fixture.dir();
        let app = &mut fixture.app;
        app.progress.audio_history = stale;
        app.progress.ai_calls.insert(today(), 7);
        let current = app.progress.clone();
        let candidate = restore_candidate(app);
        let mut expected = match route {
            Route::Restore => candidate.clone(),
            _ => current.clone(),
        };
        expected.audio_history = Some(history(SHA_A));
        expected.ai_calls.insert(today(), 7);
        if matches!(route, Route::Import) {
            let entry = imported(app);
            expected
                .deck_versions
                .insert(entry.id.clone(), entry.fingerprint());
        }
        let old_epoch = app.material_selection_epoch;
        let old_save = app.last_save;
        let history_before = tree(&dir.join("audio-history"));

        invoke(app, route, candidate).expect("the healthy root permits the requested save");

        let disk = app.storage.as_ref().unwrap().read_progress().unwrap();
        assert_eq!(
            value(&disk),
            value(&expected),
            "{route:?}: disk keeps A and candidate fields"
        );
        assert!(!app.dirty);
        assert!(app.fatal.is_none());
        assert!(!dir.join(PENDING).exists());
        assert_eq!(tree(&dir.join("audio-history")), history_before);
        match route {
            Route::Persist => assert!(app.last_save > old_save),
            Route::Import => {
                assert!(app
                    .deck
                    .iter()
                    .any(|entry| entry.id == "i2-main-consumer-import"));
                assert_eq!(app.material_selection_epoch, old_epoch);
            }
            Route::Restore => {
                assert_eq!(app.material_selection_epoch, old_epoch.wrapping_add(1));
                let snapshots: Vec<_> = fs::read_dir(dir.join("backups"))
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .filter(|path| {
                        path.file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with("progress-memory-before-restore-")
                    })
                    .collect();
                assert_eq!(snapshots.len(), 1);
                let backup: Progress =
                    serde_json::from_slice(&fs::read(&snapshots[0]).unwrap()).unwrap();
                // b-B owns backup root normalization; b-A requires preservation of the unsaved fields.
                assert_eq!(backup.chats[0].draft, current.chats[0].draft);
                assert_eq!(backup.settings.topic, current.settings.topic);
                assert_eq!(backup.japanese_drafts, current.japanese_drafts);
            }
        }
        assert_eq!(
            value(&app.progress),
            value(&expected),
            "{route:?}: UI must adopt the persisted A, not its stale candidate"
        );
    }

    #[test]
    fn t02_persist_stale_none_adopts_a_and_preserves_drafts() {
        success(Route::Persist, None);
    }
    #[test]
    fn t02_persist_stale_b_adopts_a_and_preserves_drafts() {
        success(Route::Persist, Some(history(SHA_B)));
    }
    #[test]
    fn t02_import_stale_none_adopts_a_and_preserves_drafts() {
        success(Route::Import, None);
    }
    #[test]
    fn t02_import_stale_b_adopts_a_and_preserves_drafts() {
        success(Route::Import, Some(history(SHA_B)));
    }
    #[test]
    fn t02_restore_stale_none_adopts_a_and_snapshots_unsaved_drafts() {
        success(Route::Restore, None);
    }
    #[test]
    fn t02_restore_stale_b_adopts_a_and_snapshots_unsaved_drafts() {
        success(Route::Restore, Some(history(SHA_B)));
    }

    #[derive(Clone, Copy)]
    enum Refusal {
        CorruptRoot,
        UnknownRoot,
        Pending,
    }

    fn refuse(route: Route, refusal: Refusal) {
        let mut fixture = Fixture::new();
        let dir = fixture.dir();
        let app = &mut fixture.app;
        let candidate = restore_candidate(app);
        candidate
            .validate()
            .expect("refusal is not caused by an invalid candidate");
        match refusal {
            Refusal::CorruptRoot => {
                fs::write(
                    dir.join(format!("audio-history/assets/{SHA_A}.bin")),
                    b"corrupt-history-root",
                )
                .unwrap();
            }
            Refusal::UnknownRoot => {
                let unknown = br#"{"schema_version":999,"revision":0,"next_save_sequence":1,"trials":{},"receipts":{}}"#;
                let sha = wordweave5::assets::sha256(unknown).unwrap();
                fs::write(dir.join(format!("audio-history/assets/{sha}.bin")), unknown).unwrap();
                let mut disk = app.storage.as_ref().unwrap().read_progress().unwrap();
                disk.audio_history = Some(RootRef::new(BlobRef {
                    sha256: Sha256::parse(&sha).unwrap(),
                    bytes: unknown.len() as u64,
                }));
                fs::write(
                    dir.join("progress.json"),
                    serde_json::to_vec(&disk).unwrap(),
                )
                .unwrap();
            }
            Refusal::Pending => {
                let mut recovered = app.storage.as_ref().unwrap().read_progress().unwrap();
                recovered.settings.topic = "pending-must-not-be-recovered-by-consumer".into();
                let mut next_deck = app.deck.clone();
                next_deck.push(imported(app));
                let pending = serde_json::json!({
                    "old_deck": fs::read_to_string(dir.join("custom.tsv")).unwrap(),
                    "old_progress": fs::read_to_string(dir.join("progress.json")).unwrap(),
                    "deck": model::deck_text(&next_deck),
                    "progress": serde_json::to_string(&recovered).unwrap(),
                });
                fs::write(dir.join(PENDING), serde_json::to_vec(&pending).unwrap()).unwrap();
            }
        }
        let before = tree(&dir);
        let old_ui = value(&app.progress);
        let old_deck = model::deck_text(&app.deck);
        let old_epoch = app.material_selection_epoch;
        let old_save = app.last_save;
        let old_message = app.message.clone();

        assert!(
            invoke(app, route, candidate).is_err(),
            "{route:?}: unsafe disk state must refuse the save"
        );

        assert_eq!(value(&app.progress), old_ui);
        assert_eq!(model::deck_text(&app.deck), old_deck);
        assert_eq!(app.material_selection_epoch, old_epoch);
        assert_eq!(app.last_save, old_save);
        assert_eq!(app.message, old_message);
        assert!(app.dirty);
        let after = tree(&dir);
        for (path, bytes) in &before {
            assert_eq!(
                after.get(path),
                Some(bytes),
                "{route:?}: existing {} must be preserved",
                path.display()
            );
        }
        for path in after.keys().filter(|path| !before.contains_key(*path)) {
            let name = path.file_name().unwrap().to_string_lossy();
            assert!(
                matches!(route, Route::Restore)
                    && (path == Path::new("backups")
                        || (path.parent() == Some(Path::new("backups"))
                            && name.starts_with("progress-memory-before-restore-")
                            && name.ends_with(".json"))
                        || (path.parent() == Some(Path::new(""))
                            && name.starts_with("progress-before-restore-")
                            && name.ends_with(".json"))),
                "unexpected save artifact: {}",
                path.display()
            );
        }
        if matches!(refusal, Refusal::Pending) {
            assert!(dir.join(PENDING).exists());
        }
    }

    #[test]
    fn t02_persist_corrupt_root_preserves_state() {
        refuse(Route::Persist, Refusal::CorruptRoot);
    }
    #[test]
    fn t02_import_corrupt_root_preserves_state() {
        refuse(Route::Import, Refusal::CorruptRoot);
    }
    #[test]
    fn t02_restore_corrupt_root_preserves_state() {
        refuse(Route::Restore, Refusal::CorruptRoot);
    }
    #[test]
    fn t02_persist_unknown_root_preserves_state() {
        refuse(Route::Persist, Refusal::UnknownRoot);
    }
    #[test]
    fn t02_import_unknown_root_preserves_state() {
        refuse(Route::Import, Refusal::UnknownRoot);
    }
    #[test]
    fn t02_restore_unknown_root_preserves_state() {
        refuse(Route::Restore, Refusal::UnknownRoot);
    }
    #[test]
    fn t02_persist_pending_refuses_without_recovery() {
        refuse(Route::Persist, Refusal::Pending);
    }
    #[test]
    fn t02_import_pending_refuses_without_recovery() {
        refuse(Route::Import, Refusal::Pending);
    }
    #[test]
    fn t02_restore_pending_refuses_without_recovery() {
        refuse(Route::Restore, Refusal::Pending);
    }

    #[test]
    fn t02_import_pending_creation_failure_and_later_persist_never_rollback() {
        let mut fixture = Fixture::new();
        let dir = fixture.dir();
        let app = &mut fixture.app;
        fs::write(dir.join("backups"), b"synthetic archive-directory blocker").unwrap();
        let before = tree(&dir);
        let old_ui = value(&app.progress);
        let old_deck = model::deck_text(&app.deck);
        let old_message = app.message.clone();
        let old_save = app.last_save;

        assert!(app.import_deck(vec![imported(app)]).is_err());

        // This real I/O failure is after pending publication but BEFORE metadata writes:
        // recovery preflights the archive directory. It does not simulate a finish checkpoint.
        assert!(app.fatal.is_some());
        assert!(app.dirty);
        assert_eq!(app.message, old_message);
        assert_eq!(value(&app.progress), old_ui);
        assert_eq!(model::deck_text(&app.deck), old_deck);
        let mut after = tree(&dir);
        let pending = after
            .remove(Path::new(PENDING))
            .expect("failed import retains a recovery intent");
        assert_eq!(after, before);
        let intent: serde_json::Value = serde_json::from_slice(&pending).unwrap();
        let next: Progress = serde_json::from_str(intent["progress"].as_str().unwrap()).unwrap();
        assert_eq!(next.audio_history, Some(history(SHA_A)));
        assert_eq!(next.chats[0].draft, app.progress.chats[0].draft);
        assert_eq!(
            intent["old_progress"].as_str().unwrap().as_bytes(),
            before[Path::new("progress.json")]
        );
        assert!(intent["deck"]
            .as_str()
            .unwrap()
            .contains("i2-main-consumer-import"));
        let retained = tree(&dir);
        app.persist();
        app.persist();
        assert_eq!(
            tree(&dir),
            retained,
            "later persistence must not roll the pending save back"
        );
        assert_eq!(value(&app.progress), old_ui);
        assert_eq!(app.last_save, old_save);
        assert!(app.dirty && app.fatal.is_some());
    }
}

// C0-O author-owned: actual app lifetime entries with isolated synthetic storage.
#[cfg(test)]
pub(super) mod c0_app_lifetime_tests {
    use super::backup_ui::{c0_evidence_tests as evidence_test, RestoreRuntimeEvidence};
    use super::qwen_reading_ui::c0_qwen_owner_tests as qwen;
    use super::*;
    use std::{collections::BTreeMap, fs, os::windows::fs::MetadataExt, path::Path, rc::Rc};

    struct Fixture {
        ctx: egui::Context,
        app: WordApp,
        root: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let (ctx, app, root) = harness_tests::fixture();
            Self { ctx, app, root }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.app.qwen_dialog = None;
            drop(self.app.storage.take());
            if let Err(e) = fs::remove_dir_all(&self.root) {
                if !std::thread::panicking() {
                    panic!("C0 fixture cleanup: {e}");
                }
            }
        }
    }
    #[derive(Debug, PartialEq, Eq)]
    struct DiskMetadata {
        attributes: u32,
        created: u64,
        written: u64,
        bytes: u64,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum DiskItem {
        Directory(DiskMetadata),
        File(DiskMetadata, Vec<u8>),
        HeldEmptyLock(DiskMetadata),
    }

    fn disk_tree(root: &Path, storage: &Storage) -> BTreeMap<PathBuf, DiskItem> {
        // The harness creates one fresh Storage at this exact synthetic path.
        // Borrowing it keeps the exclusive lock alive for the whole observation.
        assert!(root.is_absolute());
        assert_eq!(storage.dir, root.join("data"));
        let held_lock = storage.dir.join("app.lock");
        fn visit(
            base: &Path,
            path: &Path,
            held_lock: &Path,
            out: &mut BTreeMap<PathBuf, DiskItem>,
        ) {
            let meta = fs::symlink_metadata(path).unwrap_or_else(|e| {
                panic!("C0 fixture metadata failed at {}: {e}", path.display())
            });
            assert_eq!(
                meta.file_attributes() & 0x400,
                0,
                "C0 fixture must not traverse a reparse point: {}",
                path.display()
            );
            let observed = DiskMetadata {
                attributes: meta.file_attributes(),
                created: meta.creation_time(),
                written: meta.last_write_time(),
                bytes: meta.len(),
            };
            let relative = path.strip_prefix(base).unwrap().to_owned();
            if path == held_lock {
                // Storage::at creates this empty ordinary file and keeps its
                // exclusive fs2 lock. Zero length proves its exact empty bytes
                // without reading locked ranges or releasing the live Storage.
                assert!(meta.is_file(), "C0 held app.lock must be an ordinary file");
                assert_eq!(meta.len(), 0, "C0 held app.lock must remain empty");
                out.insert(relative, DiskItem::HeldEmptyLock(observed));
            } else if meta.is_dir() {
                out.insert(relative, DiskItem::Directory(observed));
                for item in fs::read_dir(path).unwrap() {
                    visit(base, &item.unwrap().path(), held_lock, out);
                }
            } else {
                assert!(meta.is_file(), "C0 fixture leaf must be an ordinary file");
                // No filename-only exception and no read-error-to-success fallback.
                let bytes = fs::read(path).unwrap_or_else(|e| {
                    panic!("C0 fixture read failed at {}: {e}", path.display())
                });
                assert_eq!(bytes.len() as u64, meta.len());
                out.insert(relative, DiskItem::File(observed, bytes));
            }
        }
        let mut out = BTreeMap::new();
        visit(root, root, &held_lock, &mut out);
        assert!(matches!(
            out.get(Path::new("data/app.lock")),
            Some(DiskItem::HeldEmptyLock(_))
        ));
        out
    }
    fn initial(app: &WordApp) {
        let p = evidence_test::probe(&app.restore_runtime_evidence);
        assert!(p.never_started);
        assert!(!p.lost);
        #[cfg(not(feature = "early-trial"))]
        assert_eq!(p.epoch, 1);
        #[cfg(feature = "early-trial")]
        assert_eq!(p.epoch, 0);
        assert!(p.owners.is_empty());
        evidence_test::observe_ready(app);
    }

    #[test]
    fn c005_real_storage_constructor_success_failure_and_loader_paths_initialize_evidence() {
        let f = Fixture::new();
        initial(&f.app);
        let failed = WordApp::new_with_storage(
            &egui::Context::default(),
            Err("synthetic open failure".into()),
        );
        assert!(failed.fatal.is_some());
        initial(&failed);
        let loaded = WordApp::new_with_storage_and_loader(
            &egui::Context::default(),
            Storage::at(f.root.join("loader")),
            |_| Ok(Progress::default()),
        );
        initial(&loaded);
        let load_failed = WordApp::new_with_storage_and_loader(
            &egui::Context::default(),
            Storage::at(f.root.join("failed-loader")),
            |_| Err("synthetic load failure".into()),
        );
        assert!(load_failed.fatal.is_some());
        initial(&load_failed);
    }

    #[cfg(feature = "early-trial")]
    #[test]
    fn c005_early_trial_constructor_initializes_its_own_qwen_scope() {
        let f = Fixture::new();
        let calls = std::cell::Cell::new(0);
        let app = WordApp::new_early_trial_with(
            &egui::Context::default(),
            Storage::at(f.root.join("early")).unwrap(),
            |_| Ok(Progress::default()),
            |_| calls.set(calls.get() + 1),
        )
        .ok()
        .expect("synthetic early-trial constructor succeeds");
        assert!(app.early_trial);
        assert_eq!(calls.get(), 1);
        initial(&app);
        assert!(!Rc::ptr_eq(
            &app.restore_runtime_evidence,
            &f.app.restore_runtime_evidence
        ));
    }

    #[test]
    fn c003_viewport_on_exit_and_direct_none_keep_owner_evidence_after_dialog_lifetime() {
        for route in 0..3 {
            let mut f = Fixture::new();
            f.app.deck = vec![qwen::entry()];
            let evidence = f.app.restore_runtime_evidence.clone();
            let mut d = qwen::bound(evidence.clone());
            d.raw_audio = Some(vec![71, 72, 73]);
            let first = evidence_test::retirement(&qwen::dto(&d));
            f.app.qwen_dialog = Some(d);
            match route {
                0 => {
                    harness_tests::frame(&f.ctx, &mut f.app, true);
                }
                1 => eframe::App::on_exit(&mut f.app, None),
                _ => f.app.qwen_dialog = None,
            }
            assert!(f.app.qwen_dialog.is_none());
            assert!(Rc::ptr_eq(&evidence, &f.app.restore_runtime_evidence));
            let record = evidence_test::owner(&evidence, first.owner);
            assert_eq!(record.retirement, Some(first));
            assert_ne!(record.lifecycle, "NeverStarted");
            evidence_test::observe_unknown(&f.app);
        }
    }

    #[test]
    fn c003_update_cycle_collects_but_read_only_observation_does_not() {
        let mut f = Fixture::new();
        let evidence = f.app.restore_runtime_evidence.clone();
        let d = qwen::bound(evidence.clone());
        let id = d.controller.runtime_snapshot().owner();
        f.app.qwen_dialog = Some(d);
        f.app.qwen_dialog = None;
        let before = evidence_test::probe(&evidence);
        assert_eq!(evidence_test::owner(&evidence, id).lifecycle, "Retiring");
        for _ in 0..3 {
            evidence_test::observe_blocked(&f.app);
        }
        assert_eq!(evidence_test::probe(&evidence), before);
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert_eq!(evidence_test::owner(&evidence, id).lifecycle, "Quiesced");
        assert!(evidence_test::probe(&evidence).epoch > before.epoch);
        evidence_test::observe_ready(&f.app);
    }

    #[test]
    fn c005_unbound_live_dialog_is_unknown_without_silently_registering_it() {
        let mut f = Fixture::new();
        let before = evidence_test::probe(&f.app.restore_runtime_evidence);
        f.app.qwen_dialog = Some(qwen::unbound());
        for _ in 0..3 {
            evidence_test::observe_unknown(&f.app);
        }
        assert_eq!(
            evidence_test::probe(&f.app.restore_runtime_evidence),
            before
        );
        f.app.qwen_dialog = None;
        // The production lifetime removal path must preserve omitted-owner loss;
        // direct synthetic insertion remains outside normal initialization proof.
    }

    #[test]
    fn c004_observation_preserves_disk_ledger_unsaved_bytes_drafts_and_positive_busy_reasons() {
        let mut f = Fixture::new();
        fs::create_dir(f.root.join("other")).unwrap();
        fs::write(f.root.join("other/app.lock"), b"ordinary synthetic file").unwrap();
        fs::create_dir(f.root.join("empty-directory")).unwrap();
        f.app.progress.chats[0].draft = "未保存の会話".into();
        f.app
            .progress
            .japanese_drafts
            .insert("c0".into(), "未保存の日本語".into());
        f.app.unsaved_chat_audio = Some((f.app.progress.chats[0].id.clone(), vec![81, 82, 83]));
        f.app.annotation.text = "未保存の注釈".into();
        f.app.begin_settings_edit();
        f.app.settings_editor.draft.minutes = 23;
        f.app.batch_running = true;
        f.app.dirty = true;
        let disk = disk_tree(&f.root, f.app.storage.as_ref().unwrap());
        assert!(matches!(
            disk.get(Path::new("other/app.lock")),
            Some(DiskItem::File(_, bytes)) if bytes.as_slice() == b"ordinary synthetic file"
        ));
        assert!(matches!(
            disk.get(Path::new("empty-directory")),
            Some(DiskItem::Directory(_))
        ));
        let progress = serde_json::to_value(&f.app.progress).unwrap();
        let raw = f.app.unsaved_chat_audio.clone();
        let stamp = evidence_test::probe(&f.app.restore_runtime_evidence);
        for _ in 0..3 {
            evidence_test::observe_busy_and_blocked(&f.app);
            assert_eq!(
                disk_tree(&f.root, f.app.storage.as_ref().unwrap()),
                disk,
                "observer must not save/export/restore/delete"
            );
            assert_eq!(serde_json::to_value(&f.app.progress).unwrap(), progress);
            assert_eq!(f.app.unsaved_chat_audio, raw);
            assert_eq!(f.app.annotation.text, "未保存の注釈");
            assert_eq!(f.app.settings_editor.draft.minutes, 23);
            assert!(f.app.batch_running && f.app.dirty);
            assert_eq!(evidence_test::probe(&f.app.restore_runtime_evidence), stamp);
        }
    }

    #[test]
    fn c005_production_open_registers_before_installing_dialog_and_reopen_changes_owner() {
        let mut f = Fixture::new();
        // Credential boundary is replaced; the production factory may construct
        // its HTTP transport, but this case never prepares or sends anything.
        f.app.qwen_store = qwen::empty_store();
        f.app.open_qwen_reading(&qwen::entry());
        let first = f
            .app
            .qwen_dialog
            .as_ref()
            .expect("production open created dialog")
            .controller
            .runtime_snapshot()
            .owner();
        let evidence = f.app.restore_runtime_evidence.clone();
        assert_eq!(evidence_test::owner(&evidence, first).lifecycle, "Live");
        assert!(!evidence_test::probe(&evidence).never_started);
        assert!(!evidence_test::probe(&evidence).lost);
        let opened = evidence_test::probe(&evidence).epoch;
        f.app.open_qwen_reading(&qwen::entry());
        assert_eq!(
            evidence_test::probe(&evidence).epoch,
            opened,
            "already-open no-op"
        );
        f.app.qwen_dialog = None;
        f.app.open_qwen_reading(&qwen::entry());
        let second = f
            .app
            .qwen_dialog
            .as_ref()
            .unwrap()
            .controller
            .runtime_snapshot()
            .owner();
        assert_ne!(first, second);
        assert!(evidence_test::probe(&evidence).epoch > opened);
        assert_eq!(evidence_test::owner(&evidence, second).lifecycle, "Live");
    }

    // P2: a host transition must remember an unregistered visible owner, while
    // observation alone remains read-only. The removal is always a real host route.
    fn p2_insert_unbound_and_check_read_only_observation(f: &mut Fixture) {
        f.app.deck = vec![qwen::entry()];
        let before = evidence_test::probe(&f.app.restore_runtime_evidence);
        assert!(before.never_started && !before.lost);
        assert!(before.owners.is_empty());
        let mut dialog = qwen::unbound();
        dialog.raw_audio = Some(vec![91, 92, 93]);
        let content = evidence_test::retirement(&qwen::dto(&dialog));
        f.app.qwen_dialog = Some(dialog);
        for _ in 0..3 {
            evidence_test::observe_unknown(&f.app);
            assert_eq!(
                evidence_test::probe(&f.app.restore_runtime_evidence),
                before
            );
            let current = f.app.qwen_dialog.as_ref().unwrap();
            assert_eq!(evidence_test::retirement(&qwen::dto(current)), content);
            assert_eq!(current.raw_audio.as_deref(), Some([91, 92, 93].as_slice()));
        }
    }

    fn p2_assert_sticky_unbound_loss(app: &WordApp) {
        let lost = evidence_test::probe(&app.restore_runtime_evidence);
        assert!(
            lost.lost,
            "host transition must retain unregistered-owner coverage loss"
        );
        assert!(
            !lost.never_started,
            "lost owner must not become NeverStarted after close"
        );
        evidence_test::observe_unknown(app);
        assert_eq!(evidence_test::probe(&app.restore_runtime_evidence), lost);
    }

    fn p2_check_loss_after_close_and_later_host_updates(f: &mut Fixture) {
        assert!(
            f.app.qwen_dialog.is_none(),
            "real host close must remove the dialog"
        );
        p2_assert_sticky_unbound_loss(&f.app);
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert!(f.app.qwen_dialog.is_none());
        p2_assert_sticky_unbound_loss(&f.app);
        eframe::App::on_exit(&mut f.app, None);
        assert!(f.app.qwen_dialog.is_none());
        p2_assert_sticky_unbound_loss(&f.app);
    }

    #[test]
    fn c005_p2_unbound_normal_frame_records_loss_before_viewport_close() {
        let mut f = Fixture::new();
        p2_insert_unbound_and_check_read_only_observation(&mut f);
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert!(
            f.app.qwen_dialog.is_some(),
            "ordinary frame does not close the dialog"
        );
        p2_assert_sticky_unbound_loss(&f.app);
        harness_tests::frame(&f.ctx, &mut f.app, true);
        p2_check_loss_after_close_and_later_host_updates(&mut f);
    }

    #[test]
    fn c003_p2_unbound_viewport_close_records_loss_without_prior_frame() {
        let mut f = Fixture::new();
        p2_insert_unbound_and_check_read_only_observation(&mut f);
        harness_tests::frame(&f.ctx, &mut f.app, true);
        p2_check_loss_after_close_and_later_host_updates(&mut f);
    }

    #[test]
    fn c003_p2_unbound_on_exit_records_loss_without_prior_frame() {
        let mut f = Fixture::new();
        p2_insert_unbound_and_check_read_only_observation(&mut f);
        eframe::App::on_exit(&mut f.app, None);
        p2_check_loss_after_close_and_later_host_updates(&mut f);
    }

    #[test]
    fn c005_p2_bound_owner_frame_and_close_do_not_invent_coverage_loss() {
        for viewport_close in [true, false] {
            let mut f = Fixture::new();
            f.app.deck = vec![qwen::entry()];
            let evidence = f.app.restore_runtime_evidence.clone();
            let dialog = qwen::bound(evidence.clone());
            let id = dialog.controller.runtime_snapshot().owner();
            f.app.qwen_dialog = Some(dialog);
            assert!(!evidence_test::probe(&evidence).lost);
            harness_tests::frame(&f.ctx, &mut f.app, false);
            assert!(f.app.qwen_dialog.is_some());
            assert_eq!(evidence_test::owner(&evidence, id).lifecycle, "Live");
            assert!(!evidence_test::probe(&evidence).lost);
            if viewport_close {
                harness_tests::frame(&f.ctx, &mut f.app, true);
            } else {
                eframe::App::on_exit(&mut f.app, None);
            }
            assert!(f.app.qwen_dialog.is_none());
            assert!(evidence_test::owner(&evidence, id).retirement.is_some());
            assert!(!evidence_test::probe(&evidence).lost);
            harness_tests::frame(&f.ctx, &mut f.app, false);
            assert!(!evidence_test::probe(&evidence).lost);
            assert!(!evidence_test::probe(&evidence).never_started);
            evidence_test::observe_ready(&f.app);
        }
    }

    mod hw_pending_tests {
        use super::*;
        use std::sync::{atomic::AtomicBool, Arc};

        fn fail_spawns(f: &mut Fixture) {
            // Resolves only this inert local file; the fail-all spawn seam prevents execution.
            let exe = f.root.join("never-executed-codex.exe");
            fs::write(&exe, b"synthetic inert fixture").unwrap();
            f.app.progress.settings.codex_path = exe.to_string_lossy().into_owned();
            f.app.progress.settings.ai_daily_limit = 100;
            f.app.restore_runtime_evidence.test_fail_host_spawns(true);
        }

        #[test] // C0-03/04/05: actual tick -> reservation -> failed spawn -> repeated tick.
        fn hw_batch_spawn_failure_stops_quota_and_persistence_loop() {
            let mut f = Fixture::new();
            fail_spawns(&mut f);
            f.app.batch_queue = ["synthetic-unregistered-word".to_owned()].into();
            f.app.save_queue().unwrap();
            f.app.provided_words = "preserved source".into();
            f.app.draft_text = "preserved draft".into();
            f.app.batch_running = true;
            f.app.fetch_then_generate = true;
            let initial = f.app.progress.ai_calls.get(&today()).copied().unwrap_or(0);
            let queue = f.app.batch_queue.clone();
            let epoch = evidence_test::probe(&f.app.restore_runtime_evidence).epoch;
            f.app.tick(&f.ctx);
            assert!(!f.app.batch_running && !f.app.fetch_then_generate);
            assert!(f.app.pending.is_none());
            assert_eq!(f.app.batch_queue, queue);
            assert_eq!(f.app.progress.ai_calls[&today()], initial + 1);
            assert_eq!(
                f.app.storage.as_ref().unwrap().load().unwrap().ai_calls[&today()],
                initial + 1
            );
            assert!(!f.app.message.is_empty());
            assert!(!f.app.message.contains("生成中"));
            assert!(evidence_test::probe(&f.app.restore_runtime_evidence).epoch > epoch);
            let after = disk_tree(&f.root, f.app.storage.as_ref().unwrap());
            for _ in 0..4 {
                f.app.tick(&f.ctx);
            }
            assert_eq!(f.app.restore_runtime_evidence.test_host_spawn_attempts(), 1);
            assert_eq!(f.app.progress.ai_calls[&today()], initial + 1);
            assert_eq!(disk_tree(&f.root, f.app.storage.as_ref().unwrap()), after);
            assert_eq!(f.app.batch_queue, queue);
            assert_eq!(f.app.provided_words, "preserved source");
            assert_eq!(f.app.draft_text, "preserved draft");
            // Manual resumption is the only permitted new attempt, and retains queue on failure.
            f.app.batch_running = true;
            f.app.tick(&f.ctx);
            assert_eq!(f.app.restore_runtime_evidence.test_host_spawn_attempts(), 2);
            assert_eq!(f.app.progress.ai_calls[&today()], initial + 2);
            assert!(!f.app.batch_running);
            assert_eq!(f.app.batch_queue, queue);
        }

        #[test]
        fn hw_fetch_spawn_failure_does_not_autoretry_or_overwrite_input() {
            let mut f = Fixture::new();
            fail_spawns(&mut f);
            f.app.provided_words = "keep source".into();
            f.app.draft_text = "keep draft".into();
            let calls = f.app.progress.ai_calls.clone();
            let disk = disk_tree(&f.root, f.app.storage.as_ref().unwrap());
            f.app.start_ngsl_fetch(); // Same handler used by vocabulary_ngsl button.
            assert!(f.app.pending.is_none());
            assert!(!f.app.batch_running && !f.app.fetch_then_generate);
            assert!(!f.app.message.is_empty());
            assert!(!f.app.message.contains("取得中"));
            for _ in 0..4 {
                f.app.tick(&f.ctx);
            }
            assert_eq!(f.app.restore_runtime_evidence.test_host_spawn_attempts(), 1);
            assert_eq!(f.app.progress.ai_calls, calls);
            assert_eq!(disk_tree(&f.root, f.app.storage.as_ref().unwrap()), disk);
            assert_eq!(f.app.provided_words, "keep source");
            assert_eq!(f.app.draft_text, "keep draft");
        }

        #[test]
        fn hw_pending_is_preserved_when_another_start_is_rejected() {
            let mut f = Fixture::new();
            fail_spawns(&mut f);
            let (tx, rx) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            f.app.pending = Some(Pending {
                key: "original".into(),
                kind: Activity::Connection,
                rx,
                cancel: Some(cancel.clone()),
            });
            f.app.start_ngsl_fetch();
            f.app.launch_content(0, None);
            assert_eq!(f.app.restore_runtime_evidence.test_host_spawn_attempts(), 0);
            assert_eq!(f.app.pending.as_ref().unwrap().key, "original");
            assert!(Arc::ptr_eq(
                f.app.pending.as_ref().unwrap().cancel.as_ref().unwrap(),
                &cancel
            ));
            tx.send(Ok(AiResult::Played)).unwrap();
            f.app.tick(&f.ctx);
            assert!(f.app.pending.is_none());
        }

        #[test]
        fn hw_sent_result_does_not_prove_worker_stopped_and_observation_does_not_collect() {
            let mut f = Fixture::new();
            let evidence = f.app.restore_runtime_evidence.clone();
            let (tx, rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            evidence
                .spawn_host_worker(move || {
                    tx.send(Ok(AiResult::Played)).unwrap();
                    ready_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                })
                .unwrap();
            ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            f.app.pending = Some(Pending {
                key: String::new(),
                kind: Activity::Connection,
                rx,
                cancel: None,
            });
            f.app.tick(&f.ctx);
            assert!(f.app.pending.is_none());
            assert_eq!(evidence.test_host_workers(), (1, false));
            let before = evidence_test::probe(&evidence);
            for _ in 0..3 {
                let _ = f.app.observe_restore_runtime();
            }
            assert_eq!(evidence_test::probe(&evidence), before);
            assert_eq!(evidence.test_host_workers(), (1, false));
            release_tx.send(()).unwrap();
            let until = Instant::now() + Duration::from_secs(3);
            while evidence.test_host_workers().0 != 0 {
                assert!(
                    Instant::now() < until,
                    "worker must finish through normal collector"
                );
                evidence.collect_finished();
                std::thread::yield_now();
            }
            assert!(!evidence.test_host_workers().1);
        }

        #[test]
        fn hw_worker_finished_does_not_consume_pending_receiver() {
            let mut f = Fixture::new();
            let evidence = f.app.restore_runtime_evidence.clone();
            let (tx, rx) = mpsc::channel();
            evidence
                .spawn_host_worker(move || {
                    tx.send(Ok(AiResult::Played)).unwrap();
                })
                .unwrap();
            f.app.pending = Some(Pending {
                key: String::new(),
                kind: Activity::Connection,
                rx,
                cancel: None,
            });
            let until = Instant::now() + Duration::from_secs(3);
            while evidence.test_host_workers().0 != 0 {
                assert!(Instant::now() < until);
                evidence.collect_finished();
                std::thread::yield_now();
            }
            let _ = f.app.observe_restore_runtime();
            assert!(f.app.pending.is_some());
            f.app.tick(&f.ctx);
            assert!(f.app.pending.is_none());
        }

        #[test]
        fn hw_both_cancel_actions_advance_epoch_without_collecting_pending() {
            for generation_cancel in [true, false] {
                let mut f = Fixture::new();
                let evidence = f.app.restore_runtime_evidence.clone();
                let (release, held) = mpsc::channel();
                evidence.test_hold_host_worker(held);
                evidence.spawn_host_worker(|| {}).unwrap();
                let (tx, rx) = mpsc::channel();
                let cancel = Arc::new(AtomicBool::new(false));
                f.app.pending = Some(Pending {
                    key: "original".into(),
                    rx,
                    kind: if generation_cancel {
                        Activity::Generate
                    } else {
                        Activity::Download
                    },
                    cancel: generation_cancel.then(|| cancel.clone()),
                });
                f.app.fetch_then_generate = true;
                let before = evidence_test::probe(&f.app.restore_runtime_evidence).epoch;
                if generation_cancel {
                    f.app.request_pending_cancel();
                } else {
                    f.app.cancel_fetch_then_generate();
                }
                assert!(evidence_test::probe(&f.app.restore_runtime_evidence).epoch > before);
                assert!(!f.app.fetch_then_generate);
                assert_eq!(cancel.load(Ordering::Relaxed), generation_cancel);
                assert_eq!(f.app.pending.as_ref().unwrap().key, "original");
                // Sender still live: receiver removal would turn this into SendError.
                tx.send(Err("synthetic cancellation completion".into()))
                    .unwrap();
                f.app.tick(&f.ctx);
                assert!(f.app.pending.is_none());
                evidence.collect_finished();
                assert_eq!(evidence.test_host_workers(), (1, false));
                release.send(()).unwrap();
                let until = Instant::now() + Duration::from_secs(3);
                while evidence.test_host_workers().0 != 0 {
                    assert!(Instant::now() < until);
                    evidence.collect_finished();
                    std::thread::yield_now();
                }
            }
        }
    }

    mod hw_entry_tests {
        use super::*;
        #[derive(Clone, Copy, Debug)]
        enum Route {
            Study,
            Playback,
            Batch,
            Content,
            Chat,
            Material,
            Recognition,
            Models,
            Recovery,
            Download,
        }
        const ROUTES: [Route; 10] = [
            Route::Study,
            Route::Playback,
            Route::Batch,
            Route::Content,
            Route::Chat,
            Route::Material,
            Route::Recognition,
            Route::Models,
            Route::Recovery,
            Route::Download,
        ];

        fn setup(f: &mut Fixture) {
            let exe = f.root.join("never-executed-codex.exe");
            fs::write(&exe, b"inert local fixture").unwrap();
            f.app.progress.settings.codex_path = exe.to_string_lossy().into_owned();
            f.app.progress.settings.ai_daily_limit = 100;
            f.app.restore_runtime_evidence.test_fail_host_spawns(true);
            f.app.current = f.app.study_queue(5).into_iter().next();
            assert!(f.app.current.is_some());
            f.app.answer = "synthetic answer".into();
            f.app.wav = Some(b"RIFF\0\0\0\0WAVEsynthetic".to_vec());
            f.app.batch_queue = ["synthetic-unregistered-word".to_owned()].into();
            f.app.save_queue().unwrap();
            f.app.provided_words = "preserved source".into();
            f.app.draft_text = "preserved draft".into();
            let chat = &mut f.app.progress.chats[0];
            chat.complete(
                "synthetic question".into(),
                "synthetic answer".into(),
                wordweave5::execution::Execution::default(),
            )
            .unwrap();
            chat.exchanges[0].for_material = true;
            chat.draft = "preserved question".into();
            f.app.material_mode = wordweave5::material::Mode::New;
            f.app.material_base = "synthetic material".into();
        }
        fn launch(f: &mut Fixture, route: Route) {
            match route {
                Route::Study => f.app.launch_ai(0),
                Route::Playback => f.app.launch_recorded_playback(),
                Route::Batch => f.app.launch_next_word(),
                Route::Content => f.app.launch_content(0, None),
                Route::Chat => f.app.launch_chat(),
                Route::Material => f.app.launch_material(),
                Route::Recognition => {
                    let reference = wordweave5::assets::AssetStore::new(
                        f.app.storage.as_ref().unwrap().dir.clone(),
                    )
                    .put(
                        wordweave5::assets::AssetKind::AudioWav,
                        f.app.wav.as_ref().unwrap(),
                    )
                    .unwrap();
                    f.app.recognize_chat(
                        f.app.progress.chats[0].id.clone(),
                        reference.clone(),
                        reference.id,
                    );
                }
                Route::Models => f.app.load_effort_catalog(),
                Route::Recovery => f.app.recover_run("synthetic-unexecuted-run".into()),
                Route::Download => f.app.start_ngsl_fetch(),
            }
        }
        #[test]
        fn hw_all_ten_real_entrypoints_handle_spawn_error_without_losing_input_or_retrying() {
            for route in ROUTES {
                let mut f = Fixture::new();
                setup(&mut f);
                let queue = f.app.batch_queue.clone();
                let wav = f.app.wav.clone();
                let epoch = evidence_test::probe(&f.app.restore_runtime_evidence).epoch;
                launch(&mut f, route);
                assert_eq!(
                    f.app.restore_runtime_evidence.test_host_spawn_attempts(),
                    1,
                    "{route:?}: fixture must reach actual spawn boundary"
                );
                assert!(f.app.pending.is_none(), "{route:?}");
                assert!(
                    !f.app.batch_running && !f.app.fetch_then_generate,
                    "{route:?}"
                );
                assert!(!f.app.message.is_empty(), "{route:?}");
                assert!(evidence_test::probe(&f.app.restore_runtime_evidence).epoch > epoch);
                let calls = f.app.progress.ai_calls.clone();
                let disk = disk_tree(&f.root, f.app.storage.as_ref().unwrap());
                for _ in 0..3 {
                    f.app.tick(&f.ctx);
                }
                assert_eq!(
                    f.app.restore_runtime_evidence.test_host_spawn_attempts(),
                    1,
                    "{route:?}"
                );
                assert_eq!(f.app.progress.ai_calls, calls);
                assert_eq!(disk_tree(&f.root, f.app.storage.as_ref().unwrap()), disk);
                assert_eq!(f.app.batch_queue, queue);
                assert_eq!(f.app.wav, wav);
                assert_eq!(f.app.provided_words, "preserved source");
                assert_eq!(f.app.draft_text, "preserved draft");
                assert_eq!(f.app.progress.chats[0].draft, "preserved question");
            }
        }
        #[test]
        fn hw_all_ten_real_entrypoints_reject_existing_pending_without_replacing_receiver() {
            for route in ROUTES {
                let mut f = Fixture::new();
                setup(&mut f);
                let (tx, rx) = mpsc::channel();
                f.app.pending = Some(Pending {
                    key: "original".into(),
                    kind: Activity::Connection,
                    rx,
                    cancel: None,
                });
                let calls = f.app.progress.ai_calls.clone();
                launch(&mut f, route);
                assert_eq!(
                    f.app.restore_runtime_evidence.test_host_spawn_attempts(),
                    0,
                    "{route:?}"
                );
                assert_eq!(f.app.pending.as_ref().unwrap().key, "original");
                assert_eq!(
                    f.app.progress.ai_calls, calls,
                    "{route:?}: rejected start must not reserve quota"
                );
                tx.send(Ok(AiResult::Played)).unwrap();
                f.app.tick(&f.ctx);
                assert!(f.app.pending.is_none());
            }
        }
    }
    // Host recording uses the synthetic input backend; no microphone is accessed.
    #[test]
    fn h_r_on_exit_routes_study_discard_and_chat_save_by_actual_owner() {
        use crate::media::c0_recorder_tests::{pcm, synthetic, Case};
        for chat in [false, true] {
            let mut f = Fixture::new();
            let id = chat.then(|| f.app.progress.chats[0].id.clone());
            let mut w = None;
            f.app.start_host_recording_with(id, |a| {
                w = Some(a.witness());
                synthetic(a, Case::default())
            });
            assert!(f.app.recorder.is_some());
            eframe::App::on_exit(&mut f.app, None);
            assert!(f.app.recorder.is_none() && f.app.wav.is_none());
            assert!(f.app.chat_recording_id.is_none());
            let s = w.unwrap().snapshot();
            assert!(s.data_gone && s.error_gone);
            if chat {
                assert!(f.app.unsaved_chat_audio.is_none());
                let attachment = &f.app.progress.chats[0].draft_attachments[0];
                let bytes = wordweave5::assets::AssetStore::new(f.root.join("data"))
                    .read(&attachment.original)
                    .unwrap();
                assert_eq!(pcm(&bytes), vec![1000; 4000]);
            } else {
                assert!(f.app.progress.chats[0].draft_attachments.is_empty());
            }
        }
    }

    #[test]
    fn h_r_chat_storage_failure_retains_exact_captured_audio() {
        use crate::media::c0_recorder_tests::{pcm, synthetic, Case};
        let mut f = Fixture::new();
        let id = f.app.progress.chats[0].id.clone();
        f.app
            .start_host_recording_with(Some(id.clone()), |a| synthetic(a, Case::default()));
        // Block the real local asset directory with an ordinary fixture-owned file.
        let assets = f.root.join("data/assets");
        assert!(
            !assets.exists(),
            "fixture requires a fresh store without assets"
        );
        std::fs::write(&assets, b"synthetic directory blocker").unwrap();
        f.app.stop_recording();
        let (saved_id, bytes) = f
            .app
            .unsaved_chat_audio
            .as_ref()
            .expect("failed save retains bytes");
        assert_eq!(saved_id, &id);
        assert_eq!(pcm(bytes), vec![1000; 4000]);
        assert!(f.app.recorder.is_none());
        let bytes = bytes.clone();
        for _ in 0..3 {
            let _ = f.app.observe_restore_runtime();
        }
        assert_eq!(f.app.unsaved_chat_audio.as_ref().unwrap().1, bytes);
        assert_eq!(
            std::fs::read(assets).unwrap(),
            b"synthetic directory blocker"
        );
    }
    #[test]
    fn h_r_actual_stop_preserves_pcm_and_waits_for_each_callback() {
        use crate::media::c0_recorder_tests::{pcm, synthetic, Case};
        for guard in [0, 1] {
            let mut f = Fixture::new();
            let case = Case {
                hold_guard: Some(guard),
                ..Case::default()
            };
            let probe = case.probe.clone();
            let mut witness = None;
            f.app.start_host_recording_with(None, |a| {
                witness = Some(a.witness());
                synthetic(a, case)
            });
            let witness = witness.unwrap();
            assert_eq!(
                f.app.recorder.as_ref().unwrap().identity(),
                witness.identity()
            );
            f.app.stop_recording();
            assert!(f.app.recorder.is_none());
            assert_eq!(pcm(f.app.wav.as_ref().unwrap()), vec![1000; 4000]);
            let before = evidence_test::probe(&f.app.restore_runtime_evidence);
            let calls = probe.calls();
            for _ in 0..3 {
                let _ = f.app.observe_restore_runtime();
            }
            assert_eq!(probe.calls(), calls);
            assert_eq!(
                evidence_test::probe(&f.app.restore_runtime_evidence),
                before
            );
            let observed = witness.snapshot();
            assert_eq!(observed.data_gone, guard != 0);
            assert_eq!(observed.error_gone, guard != 1);
            probe.release();
            harness_tests::frame(&f.ctx, &mut f.app, false);
            let observed = witness.snapshot();
            assert!(observed.data_gone && observed.error_gone);
            assert_eq!(pcm(f.app.wav.as_ref().unwrap()), vec![1000; 4000]);
            assert_eq!(probe.calls(), (1, 0, 1));
        }
    }

    #[test]
    fn h_r_failed_start_then_retry_and_cancel_do_not_drop_old_callback() {
        use crate::media::c0_recorder_tests::{synthetic, Case};
        use std::sync::atomic::Ordering;
        let mut f = Fixture::new();
        let case = Case {
            hold_guard: Some(0),
            ..Case::default()
        };
        let old_probe = case.probe.clone();
        old_probe.fail_play.store(true, Ordering::SeqCst);
        let mut old = None;
        f.app.start_host_recording_with(None, |a| {
            old = Some(a.witness());
            synthetic(a, case)
        });
        assert!(f.app.recorder.is_none());
        let old = old.unwrap();
        assert!(!old.snapshot().data_gone);
        let mut next = None;
        f.app.start_host_recording_with(None, |a| {
            next = Some(a.witness());
            synthetic(a, Case::default())
        });
        let next = next.unwrap();
        assert_ne!(old.identity(), next.identity());
        f.app.cancel_recording();
        assert!(f.app.recorder.is_none() && f.app.wav.is_none());
        assert!(next.snapshot().data_gone && next.snapshot().error_gone);
        assert!(!old.snapshot().data_gone);
        old_probe.release();
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert!(old.snapshot().data_gone && old.snapshot().error_gone);
    }

    // Exercise the actual explicit-discard button, not finish() as a substitute.
    #[test]
    fn h_a_timeout_and_no_session_do_not_invent_explicit_discard() {
        for timeout in [false, true] {
            let mut f = Fixture::new();
            if timeout {
                f.app.start(5);
                assert!(f.app.session.is_some());
            }
            f.app.answer = "not explicitly discarded".into();
            f.app.ink.strokes = vec![vec![[0.1, 0.2]]];
            f.app.wav = Some(vec![51, 52]);
            if timeout {
                f.app.finish_session(super::session_end::EndReason::Time);
            } else {
                f.app.study_end_confirm = true;
                h_a_click_study_end(&mut f, "未記録の回答を破棄して終了");
            }
            assert!(f.app.session.is_none());
            assert_eq!(f.app.answer, "not explicitly discarded");
            assert_eq!(f.app.ink.strokes, vec![vec![[0.1, 0.2]]]);
            assert_eq!(f.app.wav, Some(vec![51, 52]));
        }
    }
    fn h_a_click_study_end(f: &mut Fixture, label: &str) {
        fn center(shape: &egui::epaint::Shape, label: &str) -> Option<egui::Pos2> {
            match shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                egui::epaint::Shape::Vec(v) => v.iter().find_map(|s| center(s, label)),
                _ => None,
            }
        }
        let draw = |f: &mut Fixture, events| {
            f.ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1120., 850.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| f.app.request_study_end(ui));
                },
            )
        };
        draw(f, vec![]);
        let out = draw(f, vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| center(&s.shape, label))
            .expect("actual confirmation button must be visible");
        for pressed in [true, false] {
            draw(
                f,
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
    fn h_a_explicit_study_discard_clears_only_after_successful_finish() {
        for fail_save in [false, true] {
            let mut f = Fixture::new();
            f.app.start(5);
            assert!(
                f.app.session.is_some(),
                "fixture must have a real study session"
            );
            f.app.answer = "unrecorded answer".into();
            f.app.ink.strokes = vec![vec![[0.1, 0.2]]];
            f.app.wav = Some(vec![21, 22, 23]);
            f.app.annotation.text = "unrelated annotation".into();
            f.app.draft_text = "unrelated material input".into();
            f.app.study_end_confirm = true;
            f.app.dirty = true;
            // Block real local save I/O while preserving the exact old file.
            use std::os::windows::fs::OpenOptionsExt;
            let path = f.root.join("data/progress.json");
            let saved = std::fs::read(&path).unwrap();
            let locked = fail_save.then(|| {
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(&path)
                    .unwrap()
            });
            h_a_click_study_end(&mut f, "未記録の回答を破棄して終了");
            if fail_save {
                assert!(
                    f.app.session.is_some(),
                    "fixture must demonstrate actual save failure"
                );
                assert!(
                    f.app.fatal.is_some(),
                    "failure must be reported, not a no-op"
                );
                assert_eq!(f.app.answer, "unrecorded answer");
                assert_eq!(f.app.ink.strokes, vec![vec![[0.1, 0.2]]]);
                assert_eq!(f.app.wav, Some(vec![21, 22, 23]));
            } else {
                assert!(f.app.session.is_none());
                assert!(f.app.answer.is_empty() && f.app.ink.empty() && f.app.wav.is_none());
            }
            assert_eq!(f.app.annotation.text, "unrelated annotation");
            assert_eq!(f.app.draft_text, "unrelated material input");
            drop(locked);
            if fail_save {
                assert_eq!(std::fs::read(path).unwrap(), saved);
            }
        }
    }

    #[test]
    fn h_a_return_to_question_preserves_all_unrecorded_content() {
        let mut f = Fixture::new();
        f.app.start(5);
        assert!(f.app.session.is_some());
        f.app.answer = "keep answer".into();
        f.app.ink.strokes = vec![vec![[0.1, 0.2]]];
        f.app.wav = Some(vec![31, 32]);
        f.app.study_end_confirm = true;
        let stamp = evidence_test::probe(&f.app.restore_runtime_evidence);
        h_a_click_study_end(&mut f, "問題に戻る");
        assert!(f.app.session.is_some() && !f.app.study_end_confirm);
        assert_eq!(f.app.answer, "keep answer");
        assert_eq!(f.app.ink.strokes, vec![vec![[0.1, 0.2]]]);
        assert_eq!(f.app.wav, Some(vec![31, 32]));
        assert_eq!(evidence_test::probe(&f.app.restore_runtime_evidence), stamp);
    }

    #[test]
    fn h_s_preview_stop_during_synthesis_becomes_ready_after_terminal_frame() {
        use crate::media::c0_speaker_tests::begin_shared_tts;
        let mut f = Fixture::new();
        // Open the settings page through its normal frame initialization.
        // An active editor on Home is correctly discarded by the navigation guard.
        f.app.page = Page::Settings;
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert!(f.app.page == Page::Settings && f.app.settings_editor.active);
        assert!(!f.app.settings_changed());
        evidence_test::observe_ready(&f.app);
        let settings = serde_json::to_value(&f.app.progress.settings).unwrap();
        let p = begin_shared_tts(&mut f.app.speaker);
        f.app.speech_visible = true;
        f.app.settings_editor.preview_speech = true;

        // Obtain the actual enabled stop button while synthesis is still Started.
        harness_tests::frame(&f.ctx, &mut f.app, false);
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert!(f.app.speech_visible && f.app.settings_editor.preview_speech);
        let pos = f.ctx.data(|data| {
            assert_eq!(
                data.get_temp::<bool>(egui::Id::new(("speech-control-enabled", "stop"))),
                Some(true),
                "stop must remain enabled during synthesis"
            );
            data.get_temp::<egui::Rect>(egui::Id::new(("speech-control", "stop")))
                .expect("visible synthesis stop button")
                .center()
        });
        for pressed in [true, false] {
            let _ = f.ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1120.0, 850.0),
                    )),
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ctx| f.app.update_ui(ctx),
            );
        }
        assert_eq!(
            p.calls()[1..],
            [1, 0, 0],
            "real stop requests cancellation once"
        );
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert!(!f.app.speech_visible);
        assert!(f.app.speaker.restore_observation().retiring);
        evidence_test::observe_blocked(&f.app);
        assert_eq!(p.calls()[2..], [0, 0]);

        p.terminal();
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert_eq!(
            p.calls()[2..],
            [0, 1],
            "retired preview never adopts a player"
        );
        assert!(!f.app.speaker.restore_observation().retiring);
        evidence_test::observe_ready(&f.app);
        assert!(!f.app.settings_editor.preview_speech);
        assert_eq!(
            serde_json::to_value(&f.app.progress.settings).unwrap(),
            settings
        );
    }

    #[test]
    fn h_s_hidden_frame_collects_tts_without_adopting_result() {
        use crate::media::c0_speaker_tests::begin_shared_tts;
        let mut f = Fixture::new();
        let p = begin_shared_tts(&mut f.app.speaker);
        f.app.speaker.stop().unwrap();
        f.app.speech_visible = false;
        let before = p.calls();
        for _ in 0..3 {
            let _ = f.app.observe_restore_runtime();
        }
        assert_eq!(p.calls(), before);
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert!(f.app.speaker.restore_observation().retiring);
        assert_eq!(p.calls()[2..], [0, 0]);
        p.terminal();
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert_eq!(p.calls()[2..], [0, 1]);
        assert!(!f.app.speaker.restore_observation().retiring);
        assert!(!f.app.speech_visible);
    }

    #[test]
    fn h_s_hidden_failed_wav_waits_for_handler_on_real_update() {
        use crate::media::c0_speaker_tests::{play_shared, Case, Fault, WAV};
        let mut f = Fixture::new();
        let case = Case {
            retain: true,
            ..Case::default()
        };
        let p = case.probe.clone();
        *p.fault.lock().unwrap() = Fault::Play;
        assert!(play_shared(&mut f.app.speaker, WAV, 1., case).is_err());
        assert!(!f.app.speech_visible);
        assert!(!f.app.speaker.restore_observation().active);
        let calls = p.calls();
        for _ in 0..3 {
            let _ = f.app.observe_restore_runtime();
        }
        assert_eq!(p.calls(), calls);
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert!(f.app.speaker.restore_observation().retiring);
        p.release();
        harness_tests::frame(&f.ctx, &mut f.app, false);
        assert!(!f.app.speaker.restore_observation().retiring);
        assert_eq!(p.calls().iter().filter(|v| **v == "close").count(), 1);
        assert_eq!(p.calls().iter().filter(|v| **v == "snapshot").count(), 0);
    }

    #[test]
    fn h_s_panel_close_and_qwen_open_release_current_without_changing_preferences() {
        use crate::media::c0_speaker_tests::{play_shared, Case, WAV};
        for open_qwen in [false, true] {
            let mut f = Fixture::new();
            f.app.change_speech_volume(0.37).unwrap();
            f.app.change_speech_repeat(true).unwrap();
            let case = Case::default();
            let p = case.probe.clone();
            play_shared(&mut f.app.speaker, WAV, 1., case).unwrap();
            f.app.speech_visible = true;
            f.app.settings_editor.preview_speech = true;
            if open_qwen {
                f.app.qwen_store = qwen::empty_store();
                f.app.open_qwen_reading(&qwen::entry());
                assert!(f.app.qwen_dialog.is_some());
            } else {
                assert!(f.app.stop_speech());
            }
            assert!(!f.app.speech_visible);
            assert!(!f.app.settings_editor.preview_speech);
            assert!(!f.app.speaker.restore_observation().active);
            assert_eq!(p.calls().iter().filter(|v| **v == "close").count(), 1);
            assert_eq!(f.app.progress.settings.speech_volume, 0.37);
            assert!(f.app.progress.settings.speech_repeat);
        }
    }
}
