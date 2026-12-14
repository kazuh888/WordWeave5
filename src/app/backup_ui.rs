use super::*;
use wordweave5::backup;

use super::qwen_reading_ui::{QwenRetirementObservation, QwenRuntimeSnapshot};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};
use wordweave5::qwen_reading::{
    ReadingPhase, ReadingRetirementState, ReadingRuntimeSnapshot, ReadingRuntimeWitness,
};

#[derive(Clone, Copy)]
pub(super) enum RestoreRuntimeDecision {
    Ready,
    Blocked,
    Unknown,
}
// Display and comparison evidence only. No apply capability is attached to a snapshot.
#[derive(Clone)]
pub(super) struct RestoreRuntimeSnapshot {
    decision: RestoreRuntimeDecision,
    busy_reasons: Vec<&'static str>,
    unknown_reasons: Vec<&'static str>,
    unsaved_reasons: Vec<&'static str>,
    evidence: RuntimeEvidenceSnapshot,
    qwen: Option<QwenRuntimeSnapshot>,
    progress_drafts_in_preservation_scope: bool,
    i6_not_installed: bool,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum RuntimeOwnerState {
    NeverStarted,
    Live,
    Retiring,
    Quiesced,
    Unknown,
}
#[derive(Clone)]
struct RuntimeOwnerSnapshot {
    generation: u64,
    lifecycle: RuntimeOwnerState,
    adoption_revoked: bool,
    retirement: Option<QwenRetirementObservation>,
    runtime_shutdown_unobserved: bool,
    media_owner_lost: [bool; 3],
    media_present: [bool; 3],
    runtime_created: bool,
    task_state: ReadingRetirementState,
}
struct RuntimeOwnerRecord {
    observation: RuntimeOwnerSnapshot,
}
struct RuntimeEvidenceState {
    epoch: u64,
    owners: BTreeMap<u64, RuntimeOwnerRecord>,
    // Actual custody awaiting collection. Completed owner history remains in
    // owners, but does not participate in the per-frame collection scan.
    witnesses: BTreeMap<u64, ReadingRuntimeWitness>,
}
pub(super) struct RestoreRuntimeEvidence {
    scope: Rc<()>,
    state: RefCell<RuntimeEvidenceState>,
    coverage_lost: Cell<bool>,
    last_epoch: Cell<u64>,
}
#[derive(Clone)]
pub(super) struct RuntimeEvidenceSnapshot {
    scope: Rc<()>,
    epoch: u64,
    coverage_lost: bool,
    qwen_never_started: bool,
    owners: BTreeMap<u64, RuntimeOwnerSnapshot>,
}
pub(super) enum RuntimeTransition {
    ControllerChanged,
    SendStarted,
    ResultAdopted,
    LocalTaskCollected,
    MediaOwnerChanged {
        kind: MediaOwnerKind,
        present: bool,
        lost: bool,
    },
    RuntimeCreated,
}
#[derive(Clone, Copy)]
pub(super) enum MediaOwnerKind {
    Recorder,
    AudioLoad,
    Speaker,
}
impl MediaOwnerKind {
    fn index(self) -> usize {
        match self {
            Self::Recorder => 0,
            Self::AudioLoad => 1,
            Self::Speaker => 2,
        }
    }
}
pub(super) enum RetirementRecordOutcome {
    Recorded,
    AlreadyRecorded,
    Lost,
}
impl RestoreRuntimeEvidence {
    pub(super) fn new_qwen_scope() -> Self {
        Self {
            scope: Rc::new(()),
            state: RefCell::new(RuntimeEvidenceState {
                epoch: 0,
                owners: BTreeMap::new(),
                witnesses: BTreeMap::new(),
            }),
            coverage_lost: Cell::new(false),
            last_epoch: Cell::new(0),
        }
    }
    pub(super) fn mark_lost(&self) {
        self.coverage_lost.set(true);
    }
    fn advance(&self, state: &mut RuntimeEvidenceState) -> bool {
        let Some(next) = state.epoch.checked_add(1) else {
            self.mark_lost();
            return false;
        };
        state.epoch = next;
        self.last_epoch.set(next);
        true
    }
    pub(super) fn register_qwen(
        &self,
        snapshot: &ReadingRuntimeSnapshot,
        witness: ReadingRuntimeWitness,
    ) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        let stopped = witness.snapshot();
        if state.owners.contains_key(&snapshot.owner())
            || stopped.owner() != snapshot.owner()
            || stopped.generation() != snapshot.generation()
            || stopped.state() != ReadingRetirementState::OwnerAlive
            || snapshot.generation() != 1
            || snapshot.serial() != 0
            || snapshot.phase() != ReadingPhase::Input
            || snapshot.worker_present()
            || snapshot.reaper_count() != 0
            || snapshot.has_audio()
            || snapshot.has_prepared()
            || snapshot.has_result()
            || snapshot.has_settings_draft()
        {
            self.mark_lost();
            return;
        }
        if !self.advance(&mut state) {
            return;
        }
        state.owners.insert(
            snapshot.owner(),
            RuntimeOwnerRecord {
                observation: RuntimeOwnerSnapshot {
                    generation: snapshot.generation(),
                    lifecycle: RuntimeOwnerState::Live,
                    adoption_revoked: false,
                    retirement: None,
                    runtime_shutdown_unobserved: false,
                    media_owner_lost: [false; 3],
                    media_present: [false; 3],
                    runtime_created: false,
                    task_state: ReadingRetirementState::OwnerAlive,
                },
            },
        );
        // Both maps change under this same mutable borrow; no separate count or
        // completion index can drift from the actual retained witness owners.
        state.witnesses.insert(snapshot.owner(), witness);
    }
    pub(super) fn note_qwen_transition(&self, owner: u64, event: RuntimeTransition) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return;
        };
        let Some(record) = state.owners.get(&owner) else {
            self.mark_lost();
            return;
        };
        // The initial DTO stays frozen even when a still-live, invalidated
        // controller collects a reaper or receives another explicit cancel.
        if record.observation.adoption_revoked {
            self.mark_lost();
            return;
        }
        if !self.advance(&mut state) {
            return;
        }
        let Some(snapshot) = state
            .witnesses
            .get(&owner)
            .map(|witness| witness.snapshot())
        else {
            self.mark_lost();
            return;
        };
        if snapshot.owner() != owner || snapshot.generation() == u64::MAX {
            self.mark_lost();
        }
        let record = state.owners.get_mut(&owner).expect("owner checked above");
        record.observation.generation = snapshot.generation();
        match event {
            RuntimeTransition::RuntimeCreated => {
                record.observation.runtime_created = true;
                record.observation.runtime_shutdown_unobserved |=
                    record.observation.retirement.is_some();
            }
            RuntimeTransition::MediaOwnerChanged {
                kind,
                present,
                lost,
            } => {
                let index = kind.index();
                record.observation.media_present[index] = present;
                record.observation.media_owner_lost[index] |=
                    lost || (present && record.observation.retirement.is_some());
            }
            _ => {}
        }
    }
    pub(super) fn retire_qwen(
        &self,
        observation: &QwenRetirementObservation,
    ) -> RetirementRecordOutcome {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            self.mark_lost();
            return RetirementRecordOutcome::Lost;
        };
        let owner = observation.controller.owner();
        let Some(record) = state.owners.get(&owner) else {
            self.mark_lost();
            return RetirementRecordOutcome::Lost;
        };
        if let Some(first) = record.observation.retirement.as_ref() {
            if first == observation {
                return RetirementRecordOutcome::AlreadyRecorded;
            }
            self.mark_lost();
            return RetirementRecordOutcome::Lost;
        }
        if observation.controller.generation() == u64::MAX
            || observation.controller.serial() == u64::MAX
            || !self.advance(&mut state)
        {
            self.mark_lost();
            return RetirementRecordOutcome::Lost;
        }
        let record = state.owners.get_mut(&owner).expect("owner checked above");
        let saved = &mut record.observation;
        saved.generation = observation.controller.generation();
        saved.lifecycle = RuntimeOwnerState::Retiring;
        saved.retirement = Some(observation.clone());
        saved.runtime_shutdown_unobserved |= saved.runtime_created || observation.runtime_present;
        saved.runtime_created |= observation.runtime_present;
        for (index, present) in [
            observation.recorder_present,
            observation.audio_job_present,
            observation.speaker_present,
        ]
        .into_iter()
        .enumerate()
        {
            saved.media_owner_lost[index] |= present || saved.media_present[index];
        }
        RetirementRecordOutcome::Recorded
    }
    pub(super) fn collect_finished(&self) {
        // A contended collection can retry: all witnesses are still retained.
        let Ok(mut state) = self.state.try_borrow_mut() else {
            return;
        };
        let finished: Vec<_> = state
            .witnesses
            .iter()
            .filter_map(|(owner, retained)| {
                let witness = retained.snapshot();
                (witness.state() == ReadingRetirementState::TasksFinished)
                    .then_some((*owner, witness))
            })
            .collect();
        for (owner, witness) in finished {
            let Some(record) = state.owners.get(&owner) else {
                self.mark_lost();
                continue;
            };
            let Some(retirement) = record.observation.retirement.as_ref() else {
                self.mark_lost();
                continue;
            };
            if witness.owner() != owner
                || witness.generation() <= retirement.controller.generation()
                || witness.generation() == u64::MAX
            {
                self.mark_lost();
                continue;
            }
            if !self.advance(&mut state) {
                return;
            }
            let record = state.owners.get_mut(&owner).expect("retained owner");
            let saved = &mut record.observation;
            saved.adoption_revoked = true;
            saved.generation = witness.generation();
            saved.task_state = ReadingRetirementState::TasksFinished;
            saved.lifecycle = if saved.runtime_shutdown_unobserved
                || saved.media_owner_lost.iter().any(|lost| *lost)
            {
                RuntimeOwnerState::Unknown
            } else {
                RuntimeOwnerState::Quiesced
            };
            state.witnesses.remove(&owner);
        }
    }
    pub(super) fn snapshot(&self) -> RuntimeEvidenceSnapshot {
        let Ok(state) = self.state.try_borrow() else {
            return RuntimeEvidenceSnapshot {
                scope: self.scope.clone(),
                epoch: self.last_epoch.get(),
                coverage_lost: true,
                qwen_never_started: false,
                owners: BTreeMap::new(),
            };
        };
        let mut lost = self.coverage_lost.get() || state.epoch == u64::MAX;
        let owners = state
            .owners
            .iter()
            .map(|(owner, record)| {
                let mut observed = record.observation.clone();
                if let Some(witness) = state.witnesses.get(owner) {
                    let snapshot = witness.snapshot();
                    observed.task_state = snapshot.state();
                    if snapshot.state() == ReadingRetirementState::Unknown
                        || snapshot.owner() != *owner
                    {
                        lost = true;
                    }
                } else if !observed.adoption_revoked {
                    lost = true;
                }
                (*owner, observed)
            })
            .collect();
        RuntimeEvidenceSnapshot {
            scope: self.scope.clone(),
            epoch: state.epoch,
            coverage_lost: lost,
            qwen_never_started: state.owners.is_empty() && !lost,
            owners,
        }
    }
}
impl WordApp {
    pub(super) fn observe_restore_runtime(&self) -> RestoreRuntimeSnapshot {
        let evidence = self.restore_runtime_evidence.snapshot();
        let mut busy = Vec::new();
        let mut unsaved = Vec::new();
        // C0-O covers only reading-dialog owners. None/false on other fields is
        // not proof that detached workers, devices or ink have stopped.
        let mut unknown = vec![
            "Other host workers and media stop acknowledgements are not covered",
            "Ink point coverage is not established",
        ];
        for (present, reason) in [
            (self.pending.is_some(), "Pending AI work"),
            (self.batch_running, "Batch work"),
            (self.session.is_some(), "Study session"),
            (self.recorder.is_some(), "Recording"),
            (self.pending_import.is_some(), "Pending import"),
            (self.pending_restore.is_some(), "Pending restore"),
            (self.backup_restore.is_some(), "Pending backup restore"),
            (self.qwen_settings.is_some(), "Qwen connection editor"),
            (self.media_preview.is_some(), "Media preview"),
            (self.file_preview.is_some(), "File preview"),
        ] {
            if present {
                busy.push(reason);
            }
        }
        for (present, reason) in [
            (self.unsaved_chat_audio.is_some(), "Unsaved chat audio"),
            (self.wav.is_some(), "Unsaved recording"),
            (
                self.annotation.frozen() || !self.annotation.text.is_empty(),
                "Unsaved annotation",
            ),
            (self.settings_changed(), "Unsaved settings"),
            (self.color_editor.is_some(), "Color editor draft"),
            (!self.answer.is_empty(), "Study answer"),
            (!self.draft_text.is_empty(), "Material draft"),
        ] {
            if present {
                unsaved.push(reason);
            }
        }
        if evidence.coverage_lost {
            unknown.push("Qwen owner evidence is unavailable or lost");
        }
        let qwen = self
            .qwen_dialog
            .as_ref()
            .map(|dialog| dialog.restore_runtime_snapshot());
        let current_owner = qwen.as_ref().map(|snapshot| snapshot.controller.owner());
        for (owner, record) in &evidence.owners {
            if record.lifecycle == RuntimeOwnerState::Live && current_owner != Some(*owner) {
                unknown.push("Registered Qwen owner has no current dialog");
            }
            if record.runtime_shutdown_unobserved {
                unknown.push("Qwen runtime shutdown is unobserved");
            }
            if record.media_owner_lost.iter().any(|lost| *lost) {
                unknown.push("Qwen media owner stop is unobserved");
            }
            if record.task_state == ReadingRetirementState::Unknown {
                unknown.push("Qwen task custody is unobserved");
            }
            if record.lifecycle == RuntimeOwnerState::Retiring && !record.adoption_revoked {
                busy.push("Qwen retirement awaits task completion and adoption revocation");
            }
            if let Some(dto) = record.retirement.as_ref() {
                if dto.controller.has_audio()
                    || dto.has_raw_audio
                    || dto.controller.has_prepared()
                    || dto.controller.has_result()
                    || dto.has_sent_preview
                    || dto.controller.has_settings_draft()
                {
                    unsaved.push("Volatile Qwen content existed at retirement");
                }
            }
        }
        if let (Some(dialog), Some(snapshot)) = (self.qwen_dialog.as_ref(), qwen.as_ref()) {
            let controller = &snapshot.controller;
            if !dialog.runtime_evidence_matches(&self.restore_runtime_evidence)
                || !evidence.owners.contains_key(&controller.owner())
            {
                unknown.push("Current Qwen dialog is not registered in this host scope");
            }
            if controller.generation() == u64::MAX
                || controller.serial() == u64::MAX
                || ((controller.phase() == ReadingPhase::Running) != controller.worker_present())
            {
                unknown.push("Qwen controller state is inconsistent or exhausted");
            }
            if evidence
                .owners
                .get(&controller.owner())
                .is_some_and(|record| {
                    record.retirement.is_none() && record.generation != controller.generation()
                })
            {
                unknown.push("Current Qwen generation has no matching transition record");
            }
            if controller.worker_present() {
                busy.push(if controller.worker_finished() == Some(true) {
                    "Qwen result awaits adoption"
                } else {
                    "Qwen task is active"
                });
            }
            if controller.unfinished_reapers() > 0 {
                busy.push("Qwen task stopping is unconfirmed");
            }
            if snapshot.recorder_present {
                busy.push("Qwen recording");
            }
            if snapshot.audio_job_present {
                busy.push("Qwen audio decoding");
            }
            if snapshot.speaker_present {
                unknown.push("Qwen speaker stop is unobserved");
            }
            if controller.has_audio()
                || controller.has_prepared()
                || controller.has_result()
                || controller.has_settings_draft()
                || snapshot.has_raw_audio
                || snapshot.has_sent_preview
            {
                unsaved.push("Volatile Qwen content");
            }
        }
        RestoreRuntimeSnapshot {
            decision: RestoreRuntimeDecision::Unknown,
            busy_reasons: busy,
            unknown_reasons: unknown,
            unsaved_reasons: unsaved,
            evidence,
            qwen,
            progress_drafts_in_preservation_scope: true,
            i6_not_installed: true,
        }
    }
}

impl WordApp {
    pub(super) fn backup_controls(&mut self, ui: &mut egui::Ui, idle: bool) {
        ui.separator();
        ui.strong("教材・学習記録・録音・筆跡をまとめて退避");
        ui.small("原本は添付から外したものも含む。実行記録・Codex認証情報・処理待ちの語彙一覧はこのバックアップに含めない。");
        ui.add_enabled_ui(idle && self.color_editor.is_none(),|ui|ui.horizontal_wrapped(|ui|{
            if ui.ww_button("媒体を含めてバックアップ").clicked() {
                if let Some(parent)=rfd::FileDialog::new().pick_folder() {
                    let dest=parent.join(format!("WordWeave5-backup-{}",chrono::Utc::now().timestamp_millis()));
                    let result=self.storage.as_ref().ok_or_else(||"保存先がありません。".to_string())
                        .and_then(|s|backup::export(&s.dir,&dest,&self.deck,&self.progress));
                    self.notify_result(result
                        .map(|()| format!("バックアップを作成した：{}", dest.display()))
                        .map_err(|e| format!("バックアップ未完了。完了マーカーのないフォルダーは復元に使用しない：{e}")));
                }
            }
            if ui.ww_button("媒体付きバックアップを復元").clicked() {
                if let Some(path)=rfd::FileDialog::new().pick_folder() {
                    match backup::prepare(path) {Ok(prepared)=>self.backup_restore=Some(prepared),Err(e)=>self.notify_error(e)}
                }
            }
        }));
    }
    pub(super) fn backup_confirmation(&mut self, ctx: &egui::Context) {
        let Some(prepared) = &self.backup_restore else {
            return;
        };
        let mut commit = false;
        let mut cancel = false;
        egui::Window::new("媒体付きバックアップの復元を確認").collapsible(false).show(ctx,|ui|{
            ux::dialog_body(ui);
            if self.color_editor.is_some() {
                ui.label("配色の保存かキャンセルを終えてから復元してください。");
            }
            if self.settings_changed() { ui.label("未保存の設定変更も破棄し、バックアップの設定へ戻す。"); }
            ui.label(format!("教材{}件・会話{}件・原本{}ファイルで、現在の教材と学習記録を置き換える。",prepared.deck.len(),prepared.progress.chats.len(),prepared.media_count()));
            ui.label("現在の教材・学習記録はbackupsへ退避する。現在の媒体原本は削除しない。Codexへの通信は発生しない。");
            let restore = ui.add_enabled(self.color_editor.is_none(),
                crate::app::controls::Button::new("内容を確認して復元する"));
            let dismiss = ui.ww_button("キャンセル");
            #[cfg(test)]
            ctx.data_mut(|data| data.insert_temp(egui::Id::new("backup-confirm-actions"), (restore.rect, dismiss.rect)));
            commit = restore.clicked();
            cancel = dismiss.clicked();
        });
        if cancel {
            self.backup_restore = None;
        }
        if commit {
            if self.color_editor.is_some() {
                self.notify_blocked("配色の保存かキャンセルを終えてから復元してください。");
                return;
            }
            if let (Some(prepared), Some(storage)) =
                (self.backup_restore.take(), self.storage.as_ref())
            {
                match prepared.restore(storage, &self.progress) {
                    Ok((deck, progress)) => {
                        self.deck = deck;
                        self.progress = progress;
                        self.dirty = false;
                        self.fatal = None;
                        self.reset_chat_view_after_restore();
                        self.message = "媒体を含む教材・学習記録を復元した。".into();
                    }
                    Err(e) => {
                        if wordweave5::commit::pending(&storage.dir) {
                            self.fatal =
                                Some("復元の保存が途中で停止した。再起動で復旧する。".into());
                        }
                        self.notify_error(e);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::harness_tests::fixture;

    #[test]
    fn feedback_ui_palette_blocks_media_restore_confirmation_and_pending_restore_blocks_editor() {
        let (ctx, mut app, root) = fixture();
        let source = app.storage.as_ref().unwrap().dir.clone();
        let destination = root.join("palette-media-restore");
        backup::export(&source, &destination, &app.deck, &app.progress).unwrap();
        let before = serde_json::to_value(&app.progress).unwrap();
        let disk_before =
            serde_json::to_value(app.storage.as_ref().unwrap().load().unwrap()).unwrap();
        let deck_before = model::deck_text(&app.deck);
        app.begin_color_editor();
        app.color_editor.as_mut().unwrap().draft.page = wordweave5::store::TintChoice {
            rgb: [0, 0, 255],
            depth: 100,
        };
        app.backup_restore = Some(backup::prepare(destination.clone()).unwrap());
        confirm(&ctx, &mut app, true);
        assert!(
            app.backup_restore.is_some(),
            "disabled restore must remain pending"
        );
        assert!(app.color_editor.is_some(), "preview must remain open");
        assert_eq!(serde_json::to_value(&app.progress).unwrap(), before);
        assert_eq!(model::deck_text(&app.deck), deck_before);
        assert_eq!(
            serde_json::to_value(app.storage.as_ref().unwrap().load().unwrap()).unwrap(),
            disk_before
        );
        app.cancel_color_editor();
        app.begin_color_editor();
        assert!(
            app.color_editor.is_none(),
            "pending media restore requires an explicit decision first"
        );
        assert!(app.backup_restore.is_some());
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn confirm(ctx: &egui::Context, app: &mut WordApp, accept: bool) {
        let mut draw = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1150.0, 950.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.backup_confirmation(ctx),
            );
        };
        for _ in 0..3 {
            draw(vec![]);
        }
        let (yes, no) = ctx
            .data(|data| {
                data.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new("backup-confirm-actions"))
            })
            .unwrap();
        let pos = if accept { yes.center() } else { no.center() };
        for pressed in [true, false] {
            draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
    }

    #[test]
    fn backup_confirmation_cancel_restore_restart_and_corruption_preserve_boundaries() {
        let (ctx, mut app, root) = fixture();
        let source = app.storage.as_ref().unwrap().dir.clone();
        let destination = root.join("roundtrip-backup");
        let assets = wordweave5::assets::AssetStore::new(source.clone());
        let original = assets
            .put(
                wordweave5::assets::AssetKind::AudioWav,
                b"RIFF\x04\0\0\0WAVE",
            )
            .unwrap();
        app.progress.settings.minutes = 7;
        app.progress.chats[0].draft = "バックアップ時の会話".into();
        app.progress.study_seconds.insert("2026-09-26".into(), 321);
        app.storage.as_ref().unwrap().save(&app.progress).unwrap();
        backup::export(&source, &destination, &app.deck, &app.progress).unwrap();
        let saved = app.progress.clone();
        let deck = model::deck_text(&app.deck);
        app.progress.chats[0].draft = "復元直前の未保存会話".into();
        app.progress.settings.minutes = 11;
        app.begin_settings_edit();
        app.settings_editor.draft.minutes = 23;
        let before = serde_json::to_value(&app.progress).unwrap();
        app.backup_restore = Some(backup::prepare(destination.clone()).unwrap());
        confirm(&ctx, &mut app, false);
        assert!(app.backup_restore.is_none());
        assert_eq!(serde_json::to_value(&app.progress).unwrap(), before);
        assert_eq!(app.settings_editor.draft.minutes, 23);
        assert_eq!(
            app.storage
                .as_ref()
                .unwrap()
                .load()
                .unwrap()
                .settings
                .minutes,
            7
        );

        app.backup_restore = Some(backup::prepare(destination.clone()).unwrap());
        confirm(&ctx, &mut app, true);
        assert!(app.backup_restore.is_none());
        assert_eq!(
            serde_json::to_value(&app.progress).unwrap(),
            serde_json::to_value(&saved).unwrap()
        );
        assert_eq!(model::deck_text(&app.deck), deck);
        app.begin_settings_edit();
        assert_eq!(app.settings_editor.draft.minutes, 7);
        assert!(!app.settings_changed());
        assert_eq!(assets.read(&original).unwrap(), b"RIFF\x04\0\0\0WAVE");
        let snapshots: Vec<_> = std::fs::read_dir(source.join("backups"))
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
        let snapshot: Progress =
            serde_json::from_slice(&std::fs::read(&snapshots[0]).unwrap()).unwrap();
        assert_eq!(snapshot.chats[0].draft, "復元直前の未保存会話");
        assert_eq!(snapshot.settings.minutes, 11); // never the uncommitted settings draft

        std::fs::write(destination.join("progress.json"), b"corrupt").unwrap();
        assert!(backup::prepare(destination).is_err());
        drop(app);
        let reopened = WordApp::new_with_storage(&egui::Context::default(), Storage::at(source));
        assert_eq!(reopened.progress.settings.minutes, 7);
        assert_eq!(reopened.progress.chats[0].draft, saved.chats[0].draft);
        assert_eq!(reopened.progress.study_seconds, saved.study_seconds);
        assert_eq!(model::deck_text(&reopened.deck), deck);
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }
}

// C0-O author-owned: private projections and independent C0-03/04/05 oracles.
#[cfg(test)]
pub(super) mod c0_evidence_tests {
    use super::super::qwen_reading_ui::{c0_qwen_owner_tests as qwen, QwenRetirementObservation};
    use super::*;
    use std::rc::Rc;

    // Only this adapter depends on unspecified private storage layout. It reads
    // production snapshots; it never repairs, collects, or manufactures evidence.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct OwnerProbe {
        pub owner: u64,
        pub generation: u64,
        pub lifecycle: &'static str,
        pub adoption_revoked: bool,
        pub retirement: Option<RetirementProbe>,
        pub runtime_unknown: bool,
        pub media_lost: [bool; 3],
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct RetirementProbe {
        pub owner: u64,
        pub generation: u64,
        pub serial: u64,
        pub phase: wordweave5::qwen_reading::ReadingPhase,
        pub worker: bool,
        pub finished: Option<bool>,
        pub reapers: (usize, usize),
        pub content: [bool; 6], // controller audio/prepared/result/draft, raw, sent
        pub owners: [bool; 4],  // runtime, recorder, decoder, speaker
    }

    pub(crate) fn retirement(dto: &QwenRetirementObservation) -> RetirementProbe {
        let c = &dto.controller;
        RetirementProbe {
            owner: c.owner(),
            generation: c.generation(),
            serial: c.serial(),
            phase: c.phase(),
            worker: c.worker_present(),
            finished: c.worker_finished(),
            reapers: (c.reaper_count(), c.unfinished_reapers()),
            content: [
                c.has_audio(),
                c.has_prepared(),
                c.has_result(),
                c.has_settings_draft(),
                dto.has_raw_audio,
                dto.has_sent_preview,
            ],
            owners: [
                dto.runtime_present,
                dto.recorder_present,
                dto.audio_job_present,
                dto.speaker_present,
            ],
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct Probe {
        pub epoch: u64,
        pub lost: bool,
        pub never_started: bool,
        pub owners: Vec<OwnerProbe>,
    }

    pub(crate) fn probe(evidence: &RestoreRuntimeEvidence) -> Probe {
        let s = evidence.snapshot();
        Probe {
            epoch: s.epoch,
            lost: s.coverage_lost,
            never_started: s.qwen_never_started,
            owners: s
                .owners
                .iter()
                .map(|(owner, record)| OwnerProbe {
                    owner: *owner,
                    generation: record.generation,
                    lifecycle: match record.lifecycle {
                        RuntimeOwnerState::NeverStarted => "NeverStarted",
                        RuntimeOwnerState::Live => "Live",
                        RuntimeOwnerState::Retiring => "Retiring",
                        RuntimeOwnerState::Quiesced => "Quiesced",
                        RuntimeOwnerState::Unknown => "Unknown",
                    },
                    adoption_revoked: record.adoption_revoked,
                    retirement: record.retirement.as_ref().map(retirement),
                    runtime_unknown: record.runtime_shutdown_unobserved,
                    media_lost: record.media_owner_lost,
                })
                .collect(),
        }
    }

    pub(crate) fn owner(evidence: &RestoreRuntimeEvidence, id: u64) -> OwnerProbe {
        probe(evidence)
            .owners
            .into_iter()
            .find(|o| o.owner == id)
            .expect("registered owner must survive dialog destruction")
    }

    pub(crate) fn observe_unknown(app: &WordApp) {
        let s = app.observe_restore_runtime();
        assert!(matches!(s.decision, RestoreRuntimeDecision::Unknown));
        assert!(
            !s.unknown_reasons.is_empty(),
            "missing media/host coverage needs a reason"
        );
    }

    pub(crate) fn observe_busy_and_unknown(app: &WordApp) {
        let s = app.observe_restore_runtime();
        assert!(matches!(s.decision, RestoreRuntimeDecision::Unknown));
        assert!(!s.unknown_reasons.is_empty());
        assert!(
            !s.busy_reasons.is_empty(),
            "Unknown must not erase positively observed busy reasons"
        );
    }

    pub(crate) fn hold_state_while(evidence: &RestoreRuntimeEvidence, action: impl FnOnce()) {
        let _guard = evidence.state.borrow_mut();
        action();
    }

    #[test]
    fn c005_initial_qwen_scope_is_known_but_distinct_per_host() {
        let a = RestoreRuntimeEvidence::new_qwen_scope();
        let b = RestoreRuntimeEvidence::new_qwen_scope();
        assert_eq!(
            probe(&a),
            Probe {
                epoch: 0,
                lost: false,
                never_started: true,
                owners: vec![]
            }
        );
        assert_eq!(probe(&b), probe(&a));
        let first = a.snapshot();
        assert!(Rc::ptr_eq(&first.scope, &a.snapshot().scope));
        assert!(
            !Rc::ptr_eq(&first.scope, &b.snapshot().scope),
            "equal counts/epoch are not equal scope"
        );
    }

    #[test]
    fn c003_retirement_records_before_drop_but_collection_requires_adoption_revoked() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let mut d = qwen::bound(evidence.clone());
        let id = d.controller.runtime_snapshot().owner();
        assert_eq!(owner(&evidence, id).lifecycle, "Live");
        let dto = qwen::dto(&d);
        assert!(matches!(
            evidence.retire_qwen(&dto),
            RetirementRecordOutcome::Recorded
        ));
        let retired = probe(&evidence);
        assert_eq!(owner(&evidence, id).lifecycle, "Retiring");
        assert!(!owner(&evidence, id).adoption_revoked);
        evidence.collect_finished();
        assert_eq!(
            probe(&evidence),
            retired,
            "a live controller can still adopt; no quiescence"
        );
        d.close();
        drop(d);
        assert_eq!(
            owner(&evidence, id).lifecycle,
            "Retiring",
            "snapshot does not collect"
        );
        evidence.collect_finished();
        let done = owner(&evidence, id);
        assert_eq!(done.lifecycle, "Quiesced");
        assert!(done.adoption_revoked);
        assert!(done.generation > dto.controller.generation());
        assert_eq!(
            done.retirement,
            Some(retirement(&dto)),
            "final generation is separate from initial DTO"
        );
        let epoch = probe(&evidence).epoch;
        assert!(epoch > retired.epoch);
        evidence.collect_finished();
        assert_eq!(
            probe(&evidence).epoch,
            epoch,
            "collect completion exactly once"
        );
    }

    #[test]
    fn c004_same_retirement_is_idempotent_but_overwrite_is_sticky_loss() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(evidence.clone());
        let dto = qwen::dto(&d);
        assert!(matches!(
            evidence.retire_qwen(&dto),
            RetirementRecordOutcome::Recorded
        ));
        let original = probe(&evidence);
        assert!(matches!(
            evidence.retire_qwen(&dto),
            RetirementRecordOutcome::AlreadyRecorded
        ));
        assert_eq!(probe(&evidence), original);
        let mut changed = dto.clone();
        changed.has_raw_audio = true;
        assert!(matches!(
            evidence.retire_qwen(&changed),
            RetirementRecordOutcome::Lost
        ));
        assert!(probe(&evidence).lost);
        assert_eq!(
            owner(&evidence, dto.controller.owner()).retirement,
            Some(retirement(&dto))
        );
        drop(d);
        evidence.collect_finished();
        assert!(probe(&evidence).lost);
    }

    #[test]
    fn c005_transient_read_conflict_does_not_equal_lost_transition() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(evidence.clone());
        let before = probe(&evidence);
        hold_state_while(&evidence, || {
            assert!(
                evidence.snapshot().coverage_lost,
                "contended observer reports Unknown"
            );
        });
        assert_eq!(
            probe(&evidence),
            before,
            "read conflict must not manufacture a sticky transition loss"
        );
        hold_state_while(&evidence, || {
            evidence.note_qwen_transition(
                d.controller.runtime_snapshot().owner(),
                RuntimeTransition::ControllerChanged,
            );
        });
        assert!(probe(&evidence).lost);
        evidence.collect_finished();
        assert!(probe(&evidence).lost);
    }

    #[test]
    fn c005_unknown_registration_duplicate_and_owner_mismatch_never_reset() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(evidence.clone());
        evidence.register_qwen(
            &d.controller.runtime_snapshot(),
            d.controller.runtime_witness(),
        );
        assert!(
            probe(&evidence).lost,
            "duplicate registration is not an idle reset"
        );
        let other = qwen::unbound();
        assert!(matches!(
            evidence.retire_qwen(&qwen::dto(&other)),
            RetirementRecordOutcome::Lost
        ));
        evidence.note_qwen_transition(
            other.controller.runtime_snapshot().owner(),
            RuntimeTransition::ControllerChanged,
        );
        drop(d);
        evidence.collect_finished();
        assert!(probe(&evidence).lost);
        assert!(!probe(&evidence).never_started);
        let fresh = RestoreRuntimeEvidence::new_qwen_scope();
        fresh.register_qwen(
            &other.controller.runtime_snapshot(),
            qwen::unbound().controller.runtime_witness(),
        );
        assert!(
            probe(&fresh).lost,
            "snapshot and witness must refer to the same owner"
        );
    }

    #[test]
    fn c005_overflow_rejects_retirement_and_cannot_reuse_saturated_stamp() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(evidence.clone());
        evidence.state.borrow_mut().epoch = u64::MAX;
        assert!(matches!(
            evidence.retire_qwen(&qwen::dto(&d)),
            RetirementRecordOutcome::Lost
        ));
        assert!(probe(&evidence).lost);
        assert!(owner(&evidence, d.controller.runtime_snapshot().owner())
            .retirement
            .is_none());
        evidence.note_qwen_transition(
            d.controller.runtime_snapshot().owner(),
            RuntimeTransition::ControllerChanged,
        );
        assert_eq!(probe(&evidence).epoch, u64::MAX);
        assert!(probe(&evidence).lost);
    }

    #[test]
    fn c005_same_count_owner_aba_and_media_aba_change_epoch_without_erasing_loss() {
        let evidence = Rc::new(RestoreRuntimeEvidence::new_qwen_scope());
        let d = qwen::bound(evidence.clone());
        let first_owner = d.controller.runtime_snapshot().owner();
        let first = probe(&evidence);
        drop(d);
        evidence.collect_finished();
        let next = qwen::bound(evidence.clone());
        let next_owner = next.controller.runtime_snapshot().owner();
        assert_ne!(first_owner, next_owner);
        assert!(probe(&evidence).epoch > first.epoch);
        for kind in [
            MediaOwnerKind::Recorder,
            MediaOwnerKind::AudioLoad,
            MediaOwnerKind::Speaker,
        ] {
            let before = probe(&evidence).epoch;
            evidence.note_qwen_transition(
                next_owner,
                RuntimeTransition::MediaOwnerChanged {
                    kind,
                    present: true,
                    lost: false,
                },
            );
            assert!(probe(&evidence).epoch > before);
            let started = probe(&evidence).epoch;
            evidence.note_qwen_transition(
                next_owner,
                RuntimeTransition::MediaOwnerChanged {
                    kind,
                    present: false,
                    lost: true,
                },
            );
            assert!(probe(&evidence).epoch > started);
        }
        assert_eq!(owner(&evidence, next_owner).media_lost, [true; 3]);
        drop(next);
        evidence.collect_finished();
        assert_eq!(owner(&evidence, next_owner).media_lost, [true; 3]);
    }
}
