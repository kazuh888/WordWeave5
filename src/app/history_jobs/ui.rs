//! Local actions live on the registered owner. The reading modal borrows this
//! view for one frame only; neither closing it nor hiding details owns a job.
use super::*;
use crate::app::{controls::UiControls, qwen_reading_ui::QwenDialog};
use acoustic_analysis::{AnalysisReport, MissingReason, SampleValue};
use chrono::{DateTime, Local};
pub(super) mod advice;

type Key = (u64, u64);
const STALE: &str = "音声または教材が変わりました。もう一度選んでください。";
pub(in crate::app) const PARTIAL: &str =
    "録音機器の問題で途中までの音声を取得しました。この画面で原音を確認してください。";

pub(in crate::app) struct Selection {
    pub(in crate::app) key: Key,
    pub(in crate::app) audio: qwen_audio::AudioInput,
    pub(in crate::app) recorded: bool,
    pub(in crate::app) partial: bool,
    pub(in crate::app) entry: String,
    pub(in crate::app) reference: String,
}

impl Selection {
    fn origin(&self) -> &'static str {
        if self.recorded {
            "マイク録音"
        } else {
            "ファイル取込"
        }
    }

    fn warning(&self) -> Option<&'static str> {
        self.partial.then_some(PARTIAL)
    }

    fn draft(&self, version: &[u8], fields: &Fields, goal: &str) -> Result<InputDraft, String> {
        let version = wordweave5::assets::sha256(version).map_err(|_| STALE)?;
        let capture = CaptureProfile {
            device: field(&fields.device),
            distance: field(&fields.distance),
            gain: field(&fields.gain),
            environment: field(&fields.environment),
            confirmed_at: fields.confirmed,
            version: Sha256::parse(&version).map_err(|_| STALE)?,
        };
        let metadata = DraftMetadata {
            source: SourceTag {
                host: "wordweave5".into(),
                id: self.entry.clone(),
                version,
            },
            reference: self.reference.clone(),
            origin: if self.recorded {
                Origin::CapturedWav
            } else {
                Origin::Imported
            },
            warnings: self
                .partial
                .then_some(CaptureWarning::PartialRecording)
                .into_iter()
                .collect(),
            capture,
            claim: fields.claim()?,
        };
        Ok(InputDraft {
            key: self.key,
            audio: self.audio.clone(),
            metadata,
            goal: goal.to_owned(),
        })
    }
}

fn field(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.trim().to_owned())
}

pub(super) fn now() -> RecordedAt {
    let t = Local::now();
    RecordedAt {
        utc_millis: t.timestamp_millis(),
        offset_minutes: (t.offset().local_minus_utc() / 60) as i16,
    }
}

#[derive(Default)]
struct Fields {
    device: String,
    distance: String,
    gain: String,
    environment: String,
    performed: String,
    speaker: Option<RecordedAt>,
    time: Option<RecordedAt>,
    confirmed: Option<RecordedAt>,
}
impl Fields {
    fn claim(&self) -> Result<PracticeClaim, String> {
        let (Some(speaker), Some(time)) = (self.speaker, self.time) else {
            return Ok(PracticeClaim::Reference);
        };
        let t = DateTime::parse_from_rfc3339(self.performed.trim())
            .map_err(|_| "練習日時を時差付きで入力してください。例 2026-12-16T10:30:00+09:00")?;
        Ok(PracticeClaim::Practice {
            performed_at: RecordedAt {
                utc_millis: t.timestamp_millis(),
                offset_minutes: (t.offset().local_minus_utc() / 60) as i16,
            },
            self_speaker_confirmed_at: speaker,
            time_confirmed_at: time,
            duplicate_confirmed: false,
        })
    }

    fn edit(&mut self, ui: &mut egui::Ui) -> bool {
        fn check(
            ui: &mut egui::Ui,
            value: &mut Option<RecordedAt>,
            key: &'static str,
            label: &str,
        ) -> bool {
            let mut checked = value.is_some();
            let response = ui.push_id(key, |ui| ui.checkbox(&mut checked, label)).inner;
            #[cfg(test)]
            ui_test_support::record(ui, key, &response);
            if response.changed() {
                *value = checked.then(now);
                true
            } else {
                false
            }
        }
        ui.label("本人と練習日時の両方を確認するまで、参考音声として保存します。");
        let mut changed = check(
            ui,
            &mut self.speaker,
            "history-input-speaker",
            "自分の音読であることを確認",
        );
        ui.label("練習日時（例 2026-12-16T10:30:00+09:00）");
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.performed).id_salt("history-input-performed"),
        );
        #[cfg(test)]
        ui_test_support::record(ui, "history-input-performed", &response);
        if response.changed() {
            self.time = None;
            changed = true;
        }
        changed |= check(
            ui,
            &mut self.time,
            "history-input-time",
            "時差を含む練習日時を確認",
        );
        for (key, label, value) in [
            ("history-capture-device", "機器", &mut self.device),
            (
                "history-capture-distance",
                "マイクとの距離",
                &mut self.distance,
            ),
            ("history-capture-gain", "入力ゲイン", &mut self.gain),
            (
                "history-capture-environment",
                "収録環境",
                &mut self.environment,
            ),
        ] {
            ui.label(label);
            let response = ui.add(egui::TextEdit::singleline(value).id_salt(key));
            #[cfg(test)]
            ui_test_support::record(ui, key, &response);
            if response.changed() {
                self.confirmed = None;
                changed = true;
            }
        }
        changed
            | check(
                ui,
                &mut self.confirmed,
                "history-capture-confirm",
                "記入した収録条件を確認（空欄は不明）",
            )
    }
}

pub(super) struct InputDraft {
    key: Key,
    audio: qwen_audio::AudioInput,
    metadata: DraftMetadata,
    goal: String,
}

pub(super) struct Quote {
    key: Key,
    metadata: DraftMetadata,
    goal: String,
    before: QuotaLedger,
    additional: Result<Option<u64>, HistoryErrorKind>,
}
pub(super) fn estimate(
    worker: &mut HistoryWorker,
    input: InputDraft,
) -> Result<Quote, HistoryError> {
    let before = worker.quota()?;
    let InputDraft {
        key,
        audio,
        mut metadata,
        goal,
    } = input;
    metadata.capture.version = hash_capture(&metadata.capture)?;
    // Keep only reviewed metadata. In particular a quotation cannot keep
    // the selected recording or decoded playback alive after dialog close.
    let attempt =
        worker.freeze(SaveDraft::new(audio, metadata.clone())?.with_goal(Some(goal.clone()))?)?;
    let (before, additional) = match worker.estimate(&attempt) {
        Ok(Some(plan)) => {
            let extra = plan.projected_bytes - plan.before.retained_bytes;
            (plan.before, Ok(Some(extra)))
        }
        Ok(None) => (before, Ok(None)),
        Err(error) => (before, Err(error.kind)),
    };
    Ok(Quote {
        key,
        metadata,
        goal,
        before,
        additional,
    })
}

fn projected_warning(retained: u64, additional: u64, limit: u64) -> bool {
    (u128::from(retained) + u128::from(additional)) * 5 >= u128::from(limit) * 4
}

fn goal_issue(text: &str) -> Option<&'static str> {
    if text.chars().take(1_001).count() > 1_000 {
        Some("目標は1,000文字までです。入力を短くしてください。")
    } else if !text.is_empty() && text.trim().is_empty() {
        Some("空白だけの目標は保存できません。未設定にするには目標を解除してください。")
    } else {
        None
    }
}

struct Submission {
    key: Key,
    entry: String,
    version: String,
    goal: String,
}

#[derive(Default)]
pub(super) struct LocalView {
    confirmation_frame: Cell<Option<(PreparedId, u64)>>,
    advice_playback: Option<PreparedId>,
    pub(super) latest_quota: Option<Result<QuotaLedger, HistoryError>>,
    pub(super) issue: Option<HistoryErrorKind>,
    input: Option<Key>,
    fields: Fields,
    goal: String,
    quote: Option<Result<Quote, String>>,
    estimating: bool,
    invalidated: bool,
    destination: PathBuf,
    detail: bool,
    restore_history_entry_focus: bool,
    notice: Option<String>,
    summary: Option<(RunId, String)>,
    submitted: Option<Submission>,
    saved_input: Option<(Key, TrialId)>,
    pub(super) reveal_confirmation_duplicate: Cell<bool>,
}

impl LocalView {
    pub(super) fn goal(&self) -> &str {
        &self.goal
    }

    pub(super) fn discard_goal(&mut self) {
        self.goal.clear();
        self.invalidate();
    }

    pub(super) fn clear_advice_playback(&mut self, prepared: PreparedId) {
        if self.advice_playback == Some(prepared) {
            self.advice_playback = None;
        }
    }

    pub(super) fn show_storage(&self, ui: &mut egui::Ui) {
        if let Some(reason) = self.issue {
            ui.strong(explain(reason));
        }
        match &self.latest_quota {
            Some(Ok(q)) => {
                ui.label(format!(
                    "処理後の保持容量　{} / {} bytes（自動削除なし）",
                    q.retained_bytes, q.limit_bytes
                ));
                if q.warning {
                    ui.strong("保持容量が80%以上です。");
                }
            }
            Some(Err(e)) => {
                ui.label(format!("処理後の容量は未確認です。{}", explain(e.kind)));
            }
            None => {}
        }
    }
    fn allowed(&self) -> bool {
        matches!(
            self.quote,
            Some(Ok(Quote {
                additional: Ok(_),
                ..
            }))
        )
    }
    fn invalidate(&mut self) {
        self.quote = None;
        self.invalidated = true;
    }
    pub(super) fn quoted(&mut self, quote: Result<Quote, HistoryError>, cancelled: bool) {
        self.estimating = false;
        if !self.invalidated {
            self.quote = Some(if cancelled {
                Err("容量の確認を取り消しました。".into())
            } else {
                quote.map_err(|e| explain(e.kind).into())
            });
        }
    }
    pub(super) fn committed(&mut self, saved: &SavedTrial, write: &Write) {
        self.invalidate();
        if matches!(write, Write::Original(_)) {
            self.saved_input = self.submitted.take().map(|submission| {
                let saved_goal = saved
                    .trial()
                    .input
                    .goal
                    .as_ref()
                    .map_or("", |goal| goal.text.as_str());
                if self.goal == submission.goal && saved_goal == submission.goal {
                    self.goal.clear();
                }
                (submission.key, saved.trial_id().clone())
            });
        }
        self.summary = match write {
            Write::Terminal(t) if saved.trial_id() == &t.completion.run().trial => t
                .completion
                .report()
                .map(|r| (t.completion.run().id.clone(), summary(r))),
            _ => None,
        };
    }
}

pub(super) fn explain(kind: HistoryErrorKind) -> &'static str {
    match kind {
        HistoryErrorKind::QuotaExceeded => {
            "容量上限を超えます。既存履歴は保持します。ごみ箱への移動では容量を解放できません。"
        }
        HistoryErrorKind::LimitExceeded => "履歴の件数またはデータ量の上限を超えます。",
        HistoryErrorKind::Busy | HistoryErrorKind::PendingMaterial => {
            "別の処理が使用中です。終了後に再試行してください。"
        }
        HistoryErrorKind::Conflict => {
            "保存内容が競合しています。最新の保存状態を確認してください。"
        }
        HistoryErrorKind::Io => {
            "読み書きに失敗しました。保存先の空き容量と権限を確認してください。"
        }
        HistoryErrorKind::UnsafePath => "安全に読み書きできる保存先を確認してください。",
        _ => "音声履歴の形式・版・内容を確認できません。保存済みの記録を確認してください。",
    }
}

fn sample(value: &SampleValue, unit: &str) -> String {
    match value {
        SampleValue::Finite(n) => format!("{n:.2} {unit}"),
        SampleValue::DigitalSilence => "デジタル無音".into(),
        SampleValue::Missing(reason) => format!(
            "欠測（{}）",
            match reason {
                MissingReason::Unvoiced => "有声区間なし",
                MissingReason::TooShort => "音声が短すぎます",
                MissingReason::BackendUnavailable => "Praat 利用不可",
                MissingReason::BackendFailed => "Praat 実行失敗",
                MissingReason::InvalidOutput => "出力不正",
            }
        ),
    }
}

pub(super) fn summary(report: &AnalysisReport) -> String {
    let m = &report.measures;
    let pitch = match &m.pitch.median_hz {
        SampleValue::Missing(reason) => format!(
            "声の高さ（F0）は利用不可。{}",
            match reason {
                MissingReason::Unvoiced => "有声区間がありません。",
                MissingReason::TooShort => "音声が短すぎます。",
                MissingReason::BackendUnavailable => "Praatを使用できません。",
                MissingReason::BackendFailed => "Praatの実行に失敗しました。",
                MissingReason::InvalidOutput => "Praatの出力を確認できません。",
            }
        ),
        value => format!("声の高さ（F0）中央値 {}", sample(value, "Hz")),
    };
    let mut text = format!(
        "{pitch}\nRMS（dBFS） {}　長さ {:.2} 秒　低エネルギー区間候補 {:.2} 秒（{:.1}%）\nF0 第10 / 90百分位 {} / {}　有効フレーム比 {}\n指標版 {}",
        sample(&m.rms_dbfs,"dBFS"),
        m.duration_seconds, m.low_total_seconds, m.low_fraction * 100.,
        sample(&m.pitch.p10_hz,"Hz"), sample(&m.pitch.p90_hz,"Hz"),
        sample(&m.pitch.valid_frame_fraction,"（0〜1）"), report.metrics_version
    );
    for q in &report.quality {
        use acoustic_analysis::QualityKind::*;
        text.push_str(match q.kind {
            StereoMixed => "・ステレオ混合",
            ClipCandidate => "・クリップ候補",
            NoVoicedFrames => "・有声フレームなし",
            ShortInput => "・短い入力",
            BackendWarning => "・F0 解析に警告あり",
        });
    }
    text
}

pub(in crate::app) enum Action {
    AdvicePrepare,
    AdvicePlay(PreparedId),
    AdviceStop,
    AdviceSend(PreparedId),
    AdviceCancel,
    Save(Key, bool),
    Refresh,
    Choose,
    ClearPraat,
    Cancel,
    Retry,
    Confirm,
    Decline,
    Page(Option<OperationId>),
    Recover(RecoveryApproval),
    OpenExpiredConfirmation(OperationId),
    Interrupted(Option<InterruptedCursor>),
    Inspect(TrialId, RunId),
    KeepPending,
    Resolve(InterruptedChoice),
}

fn button(ui: &mut egui::Ui, id: &'static str, label: &str, enabled: bool) -> bool {
    button_for(ui, id, label, enabled, None)
}

pub(super) fn browser_exit_button(
    ui: &mut egui::Ui,
    key: &'static str,
    label: &str,
    enabled: bool,
) -> bool {
    let response = ui
        .push_id(key, |ui| ui.add_enabled(enabled, Button::new(label).wrap()))
        .inner;
    #[cfg(test)]
    audio_history_ui::test_support::record(ui, key, &response, None, None, None);
    response.clicked()
}

fn button_for(
    ui: &mut egui::Ui,
    id: &'static str,
    label: &str,
    enabled: bool,
    _run: Option<&OpenRun>,
) -> bool {
    let response = history_button_response(ui, id, label, enabled, _run);
    history_button_activated(ui, &response)
}

fn history_button_response(
    ui: &mut egui::Ui,
    id: &'static str,
    label: &str,
    enabled: bool,
    _run: Option<&OpenRun>,
) -> egui::Response {
    let mut control = if id == "history-save-analyze" {
        Button::new(egui::RichText::new(label).strong())
    } else {
        Button::new(label)
    };
    if id != "history-show" || !ui.layout().is_horizontal() {
        control = control.min_size(egui::vec2(90.0, 40.0));
    }
    let r = ui
        .push_id(id, |ui| ui.add_enabled(enabled, control.wrap()))
        .inner;
    if r.gained_focus() {
        r.scroll_to_me_animation(
            Some(egui::Align::Center),
            egui::style::ScrollAnimation::none(),
        );
    }
    #[cfg(test)]
    ui_test_support::record(ui, id, &r);
    #[cfg(test)]
    if let Some(run) = _run {
        ui_test_support::record_run(ui, &r, run);
    }
    r
}

fn history_button_activated(ui: &egui::Ui, response: &egui::Response) -> bool {
    response.clicked()
        && !ui.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::Enter | egui::Key::Space,
                        repeat: true,
                        ..
                    }
                )
            })
        })
}

fn inspect_button(
    ui: &mut egui::Ui,
    id: &'static str,
    run: &OpenRun,
    ready: bool,
    action: &mut Option<Action>,
) {
    ui.label(format!(
        "試行　{}\n実行　{}",
        run.trial.as_str(),
        run.run.as_str()
    ));
    match run.kind {
        OpenRunKind::Analysis => {
            if button_for(
                ui,
                id,
                "中断（未確定）の解析と保存候補を確認",
                ready,
                Some(run),
            ) {
                *action = Some(Action::Inspect(run.trial.clone(), run.run.clone()));
            }
        }
        OpenRunKind::Advice => {
            ui.strong("送信・結果不明。再送信は行いません。");
            if button_for(
                ui,
                id,
                "中断（未確定）のQwen評価と保存候補を確認",
                ready,
                Some(run),
            ) {
                *action = Some(Action::Inspect(run.trial.clone(), run.run.clone()));
            }
        }
    }
}

impl HistoryJobs {
    pub(in crate::app) fn goal(&self) -> &str {
        self.local.goal()
    }

    pub(in crate::app) fn set_goal(&mut self, goal: String) -> Result<(), String> {
        if self.local.goal != goal {
            if !self.advance() {
                return Err(LOST.into());
            }
            self.local.goal = goal;
            self.local.invalidate();
            self.local.saved_input = None;
        }
        Ok(())
    }

    pub(in crate::app) fn showing_details(&self) -> bool {
        self.local.detail
    }

    pub(in crate::app) fn media_busy(&self) -> bool {
        self.active.is_some()
            || self.pending.is_some()
            || self.first_loss.is_some()
            || self.confirming_advice()
    }

    pub(in crate::app) fn local_input_ui(
        &mut self,
        ui: &mut egui::Ui,
        dialog: &QwenDialog,
        permission: &Result<(), String>,
    ) -> Option<Action> {
        if self.confirming_advice() {
            return self.confirmation_ui(ui);
        }
        let mut action = None;
        let selected = dialog.local_selection();
        let ready = permission.is_ok() && !self.local.estimating && dialog.local_ready();
        ui.separator();
        ui.strong("音声履歴（保存と解析は端末内）");
        if let Some(s) = selected {
            if let Some((_, trial)) = self
                .local
                .saved_input
                .as_ref()
                .filter(|(key, _)| *key == s.key)
            {
                ui.label(format!("現在の音声　保存済み（試行 {}）", trial.as_str()));
            } else if self.unconfirmed {
                ui.label("現在の音声　保存の確定を確認中");
            } else {
                ui.label("現在の音声　未保存");
            }
        }
        let processing = self
            .active
            .as_ref()
            .is_some_and(|a| a.phase != Phase::Estimate)
            || self.pending.is_some()
            || self.first_loss.is_some()
            || self.progress_failed;
        if processing && !self.status.is_empty() {
            ui.label(self.status);
            if !self.local.detail {
                if let Some(reason) = self.local.issue {
                    ui.strong(explain(reason));
                }
            }
        }
        if !self.local.detail && self.duplicate.is_none() {
            self.progress_ui(ui, &mut action);
        }
        if button(
            ui,
            "history-show",
            if self.local.detail {
                "履歴の詳細を隠す"
            } else {
                "音声履歴の詳細・回復"
            },
            true,
        ) {
            self.local.detail = !self.local.detail;
            if !self.local.detail {
                self.hide();
            }
        }
        if self.local.detail {
            if !processing && !self.status.is_empty() {
                ui.label(format!("直近の履歴処理　{}", self.status));
            }
            self.detail_ui(ui, ready, selected.is_some(), &mut action);
        } else if self.duplicate.is_some() {
            self.duplicate_ui(ui, &mut action);
        }
        if let Some(msg) = &self.local.notice {
            ui.label(msg);
        }
        if let Some(s) = selected {
            ui.label(format!(
                "原音の由来　{}　{}　{:.2} 秒",
                s.origin(),
                s.audio.wire_format().to_ascii_uppercase(),
                s.audio.info().duration_seconds
            ));
            if let Some(warning) = s.warning().filter(|w| dialog.notice.as_deref() != Some(*w)) {
                ui.label(warning);
            }
        }
        let goal_label = ui.label("今回保存する音読の目標（任意）");
        let mut goal = self.local.goal.clone();
        let response = ui
            .add_enabled(
                permission.is_ok(),
                egui::TextEdit::multiline(&mut goal)
                    .id_salt("history-input-goal")
                    .desired_rows(2)
                    .desired_width(ui.available_width()),
            )
            .labelled_by(goal_label.id);
        if response.gained_focus() {
            response.scroll_to_me_animation(
                Some(egui::Align::Min),
                egui::style::ScrollAnimation::none(),
            );
        }
        #[cfg(test)]
        ui_test_support::record(ui, "history-input-goal", &response);
        let clear = button(
            ui,
            "history-goal-clear",
            "今回の目標を解除",
            permission.is_ok() && !goal.is_empty(),
        );
        if clear || response.changed() {
            if clear {
                goal.clear();
            }
            self.local.notice = self.set_goal(goal).err();
        }
        let goal_issue = goal_issue(self.local.goal());
        if let Some(issue) = goal_issue {
            ui.strong(issue);
        }
        let local = &mut self.local;
        let valid = selected.is_some_and(|s| local.input == Some(s.key));
        if valid {
            if let Some(Ok(q)) = &local.quote {
                ui.label(format!(
                    "保存先　{}\n容量　{} / {} bytes（2 GiB・自動削除なし）",
                    local.destination.display(),
                    q.before.retained_bytes,
                    q.before.limit_bytes
                ));
                match q.additional {
                    Ok(Some(n)) => ui.label(format!("追加見込　{n} bytes（原音と試行。予約・解析結果を含みません）")),
                    Ok(None) => ui.label("同じ音声があります。原音の追加見込は0 bytesです。試行情報の容量は重複確認後に再検査します。"),
                    Err(reason) => ui.label(explain(reason)),
                };
                if q.additional.is_err() && button(ui, "history-refresh", "容量を再確認", ready)
                {
                    action = Some(Action::Refresh);
                }
                if q.before.warning {
                    ui.strong("容量が80%以上です。");
                } else if let Ok(Some(extra)) = q.additional {
                    if projected_warning(q.before.retained_bytes, extra, q.before.limit_bytes) {
                        ui.strong("今回の保存で保持容量が80%以上になる見込みです。");
                    }
                }
                ui.label("原音・履歴・結果・ごみ箱・未参照データ・回復情報・作業残留分を含みます。ごみ箱への移動では容量を解放できません。");
            } else if let Some(Err(error)) = &local.quote {
                ui.label(error);
                if button(ui, "history-refresh", "容量を再確認", ready) {
                    action = Some(Action::Refresh);
                }
            } else if local.estimating && goal_issue.is_none() {
                ui.label(if local.invalidated {
                    "入力が変更されました。容量を再確認します。"
                } else {
                    "容量を確認中です。"
                });
            }
            let edited = ui
                .add_enabled_ui(permission.is_ok() || local.estimating, |ui| {
                    ui.ww_collapsing("本人・練習日時・収録条件（任意）", |ui| {
                        local.fields.edit(ui)
                    })
                    .body_returned
                    .unwrap_or(false)
                })
                .inner;
            if edited {
                local.invalidate();
                local.saved_input = None;
                local.quote = Some(Err(
                    "練習情報が変更されました。内容を確認して容量を再確認してください。".into(),
                ));
            }
            ui.label(match local.fields.claim() {
                Ok(PracticeClaim::Practice { .. }) => "保存区分　本人の練習",
                _ => "保存区分　参考音声（練習回数に含めません）",
            });
        }
        if !self.media_busy() {
            if let Err(reason) = permission {
                ui.label(reason);
            } else if !dialog.local_ready() {
                ui.label("録音・確認・再生が終わると保存できます。");
            }
        }
        if let Some(path) = &self.praat {
            ui.label(format!("F0解析用 Praat　{}", path.display()));
            if button(ui, "history-praat-clear", "Praatの指定を解除", ready) {
                action = Some(Action::ClearPraat);
            }
        } else {
            ui.label("解析　Praat未指定のためF0は欠測。長さと音量は測定できます。");
        }
        if button(ui, "history-praat-select", "Praatを選択", ready) {
            action = Some(Action::Choose);
        }
        let can_save = ready && valid && goal_issue.is_none() && self.local.allowed();
        ui.horizontal_wrapped(|ui| {
            for (key, label, analyze) in [
                ("history-save", "保存", false),
                ("history-save-analyze", "保存して解析", true),
            ] {
                if button(ui, key, label, can_save) {
                    action = selected.map(|s| Action::Save(s.key, analyze));
                }
            }
        });
        action
    }

    fn progress_ui(&self, ui: &mut egui::Ui, action: &mut Option<Action>) {
        if let Some(a) = &self.active {
            let target = self.target();
            if let Some(trial) = target.trial {
                ui.label(format!("試行　{}", trial.as_str()));
            } else if a.phase == Phase::Original {
                if let Some(submission) = &self.local.submitted {
                    ui.label(format!("保存対象の教材　{}", submission.entry));
                }
            }
            if let Some(run) = target.run {
                ui.label(format!("実行　{}", run.as_str()));
            }
            if let Some(operation) = target.operation {
                ui.label(format!("保存操作　{}", operation.as_str()));
            }
            if button(ui, "history-cancel", "処理を取り消す", !a.cancelled) {
                *action = Some(Action::Cancel);
            }
        }
    }

    fn duplicate_ui(&self, ui: &mut egui::Ui, action: &mut Option<Action>) {
        let Some(prompt) = &self.duplicate else {
            return;
        };
        let confirmation = matches!(self.pending.as_deref(), Some(Write::Confirmation(..)));
        ui.push_id(self.epoch, |ui| {
            let heading = ui.strong(format!(
                "同じ音声の試行が{}件あります。",
                prompt.matches().len()
            ));
            if confirmation && self.local.reveal_confirmation_duplicate.replace(false) {
                heading.scroll_to_me_animation(
                    Some(egui::Align::Min),
                    egui::style::ScrollAnimation::none(),
                );
            }
            if let Some(draft) = self.pending.as_deref().and_then(Write::practice_draft) {
                ui.label(format!("確認対象の試行　{}", draft.trial_id().as_str()));
                if let Some(at) = draft.performed_at() {
                    ui.label(format!(
                        "保存する練習日時　{}",
                        audio_history_ui::format_at(at)
                    ));
                }
            }
            for id in prompt.matches() {
                ui.label(id.as_str());
            }
            if self.continue_analysis {
                ui.label("追加後に解析を開始します。");
            }
            if button(
                ui,
                "history-duplicate-cancel",
                if confirmation {
                    "確認を取り消す"
                } else {
                    "追加を取り消す"
                },
                true,
            ) {
                *action = Some(Action::Decline);
            }
            if button(
                ui,
                "history-duplicate-confirm",
                if confirmation {
                    "この試行を練習として登録"
                } else {
                    "別の試行として追加する"
                },
                true,
            ) {
                *action = Some(Action::Confirm);
            }
        });
    }

    fn detail_ui(&self, ui: &mut egui::Ui, ready: bool, input: bool, action: &mut Option<Action>) {
        if self.confirming_advice() {
            *action = self.confirmation_ui(ui);
            return;
        }
        if let Some(code) = self.advice_error {
            ui.strong(
                qwen_audio::SafeError::new(code, qwen_audio::SendDisposition::NotSent).message(),
            );
        }
        self.progress_ui(ui, action);
        if let (Some(saved), Some((run, text))) = (&self.saved, &self.local.summary) {
            ui.strong(format!(
                "保存済みの解析結果　試行 {}",
                saved.trial_id().as_str()
            ));
            ui.label(text);
            ui.label(format!("実行　{}", run.as_str()));
        }
        self.local.show_storage(ui);
        if self.warning {
            ui.label("一時ファイルが残っている可能性があります。容量に含めて確認してください。");
        }
        if self.duplicate.is_some() {
            self.duplicate_ui(ui, action);
        } else if let Some(write) = self.pending.as_deref() {
            ui.strong(match write {
                Write::Sending(_) => "Qwen評価は未送信です。実行記録の保存だけを再試行できます。",
                Write::AdviceTerminal(t) if t.completion.result().is_some() => {
                    "Qwen評価は処理済み・結果未保存です。原音と英文は保存済みです。保存だけを再試行しても再送信しません。"
                }
                Write::AdviceTerminal(_) => "原音と英文は保存済みです。Qwen評価の実行記録が未保存です。",
                Write::Terminal(_) => "原音は保存済みです。解析結果または実行記録が未保存です。",
                Write::Running(_) => "原音は保存済みです。実行記録が未保存です。",
                Write::Draft(_) | Write::Original(_) | Write::Duplicate(..) => {
                    "原音と英文は未保存または保存確認待ちです。"
                }
                _ => "回復処理の変更が未保存または保存確認待ちです。",
            });
            let target = write.target();
            if let Some(trial) = target.trial {
                ui.label(format!("試行　{}", trial.as_str()));
            }
            if let Some(run) = target.run {
                ui.label(format!("実行　{}", run.as_str()));
            }
            if let Some(operation) = target.operation {
                ui.label(format!("保存操作　{}", operation.as_str()));
            }
            if let Write::Terminal(t) = write {
                if let Some(report) = t.completion.report() {
                    ui.label(summary(report));
                }
            }
            if let Write::AdviceTerminal(t) = write {
                advice::show_result(ui, t.completion.run(), t.completion.result());
            }
            if button(
                ui,
                "history-retry-save",
                "保存だけ再試行",
                self.first_loss.is_none() && !self.progress_failed,
            ) {
                *action = Some(Action::Retry);
            }
        }
        if let Some(saved) = self
            .saved
            .as_ref()
            .filter(|_| input || !self.browser.has_selection())
        {
            ui.label(format!(
                "保存済みの原音と英文　試行 {}",
                saved.trial_id().as_str()
            ));
            if !saved.trial().input.audio.warnings.is_empty() {
                ui.strong("途中までの録音です。");
            }
            self.advice_summary(ui, saved, ready, action);
        }
        if let Some(review) = &self.review {
            let advice = review.plan.kind() == OpenRunKind::Advice;
            if advice {
                ui.strong("Qwen評価の中断確認");
                ui.label("送信された可能性があります。中断を確定しても再送信は行いません。");
            } else {
                ui.strong("解析の中断確認");
            }
            ui.label(format!(
                "中断（未確定）　試行 {}\n実行 {}",
                review.trial.as_str(),
                review.run.as_str()
            ));
            if review.plan.candidates().is_empty() {
                ui.label(if advice {
                    "適用できる保存候補はありません。未保存の助言は復元できません。"
                } else {
                    "適用できる保存候補はありません。未保存の解析結果は復元できません。"
                });
            } else {
                ui.label("試行を更新すると、以下の保存候補のうち適用しなかった操作は後から適用できなくなります。");
            }
            for item in review.plan.candidates() {
                ui.push_id(item.operation.as_str(), |ui| {
                    ui.label(format!("保存操作　{}", item.operation.as_str()));
                    if let Some(run) = review.plan.candidate_run(&item.operation) {
                        ui.label(format!("対象の実行　{}", run.as_str()));
                    }
                    // AssociationReady may still list objects rebuilt from the
                    // verified intent. Only an absent external payload needs
                    // replacement bytes before recovery.
                    if item.state == RecoveryState::PayloadMissing {
                        ui.label("保存するデータが不足しているため、この候補は適用できません。");
                        if advice {
                            ui.label("同一の結果データが必要です。未確定のまま保留して後で確認するか、候補を使わず中断を確定してください。どちらを選んでも再送信しません。");
                        }
                    }
                    if review.plan.candidate_run(&item.operation) == Some(&review.run)
                        && button(
                            ui,
                            "history-recover-run",
                            "結果の保存を回復",
                            ready && matches!(item.state,
                                RecoveryState::AssociationReady | RecoveryState::PublishedUncommitted),
                        )
                    {
                        *action = Some(Action::Resolve(InterruptedChoice::Recover(
                            item.operation.clone(),
                        )));
                    }
                });
            }
            if button(ui, "history-keep-pending", "未確定のまま保留する", ready) {
                *action = Some(Action::KeepPending);
            }
            if button(
                ui,
                "history-interrupt",
                if advice {
                    "上記の候補を適用せずQwen評価の中断を確定"
                } else {
                    "上記の候補を適用せず中断を確定"
                },
                ready,
            ) {
                *action = Some(Action::Resolve(InterruptedChoice::ConfirmInterrupted));
            }
            return;
        }
        if button(
            ui,
            "history-interrupted",
            "中断（未確定）の実行を確認",
            ready,
        ) {
            *action = Some(Action::Interrupted(None));
        }
        if let Some(page) = &self.interrupted {
            if page.runs.is_empty() {
                ui.label("この範囲には未確定の実行はありません。");
            }
            for run in &page.runs {
                ui.push_id(
                    (
                        run.trial.as_str(),
                        run.run.as_str(),
                        run.kind == OpenRunKind::Advice,
                    ),
                    |ui| {
                        inspect_button(ui, "history-inspect", run, ready, action);
                    },
                );
            }
            if let Some(next) = &page.next {
                ui.label("1ページにつき最大32件を調べます。まだ確認していない記録があります。");
                if button(ui, "history-interrupted-next", "次の範囲を確認", ready) {
                    *action = Some(Action::Interrupted(Some(next.clone())));
                }
            }
        }
        if button(ui, "history-recovery", "保存の回復候補を確認", ready) {
            *action = Some(Action::Page(None));
        }
        if let Some(overview) = &self.page {
            let page = &overview.page;
            if page.candidates.is_empty() && page.diagnostics.is_empty() {
                ui.label("回復候補はありません。");
            }
            for d in &page.diagnostics {
                ui.label(explain(d.kind));
            }
            for c in &page.candidates {
                use RecoveryState::*;
                ui.push_id(c.operation.as_str(), |ui| {
                    ui.label(format!("操作　{}", c.operation.as_str()));
                    ui.label(format!(
                        "要求　{}\n不足している保存データ　{}件",
                        c.request.as_str(),
                        c.missing.len()
                    ));
                    if let Some(expired) = overview.expired_confirmation(&c.operation) {
                        let kind = match expired.kind {
                            ConfirmationKind::Practice => "本人と練習日時の確認",
                            ConfirmationKind::Match => "例文一致の確認",
                        };
                        ui.label(format!(
                            "試行 {} の{kind}が失効しました。",
                            expired.trial.as_str()
                        ));
                        if input {
                            ui.label(
                                "録音画面を閉じた後、音読履歴から対象の試行を開いてください。",
                            );
                            return;
                        }
                        ui.label("最新の試行を開いて、同じ確認をやり直してください。");
                        let response =
                            ui.add_enabled(ready, Button::new("対象の試行を開く").wrap());
                        #[cfg(test)]
                        audio_history_ui::test_support::record(
                            ui,
                            "history-expired-confirmation-open",
                            &response,
                            Some(&expired.trial),
                            None,
                            Some(&c.operation),
                        );
                        if response.clicked() {
                            *action = Some(Action::OpenExpiredConfirmation(c.operation.clone()));
                        }
                        return;
                    }
                    if let Some(run) = overview.terminals.get(&c.operation) {
                        inspect_button(ui, "history-inspect-recovery", run, ready, action);
                        return;
                    }
                    let label = match c.state {
                        AlreadyCommitted => "保存済みの内容を確認",
                        OriginalMissing => "選択中の同一原音を使って保存を回復",
                        AssociationReady => "不足している記録を作成して試行に関連付ける",
                        PublishedUncommitted => "保存済みのデータを試行に関連付ける",
                        PayloadMissing => "保存するデータが不足しています",
                        Conflict => "保存済みの版と競合しています",
                        Damaged => "保存候補が破損しています",
                    };
                    let needs = c.state == OriginalMissing;
                    if needs && !input {
                        ui.label("教材の音声画面で同じ原音を選び、履歴の詳細を開いてください。");
                    }
                    let approval = overview.approval(&c.operation);
                    if button(
                        ui,
                        "history-recover",
                        label,
                        ready && (!needs || input) && approval.is_some(),
                    ) {
                        *action = approval.cloned().map(Action::Recover);
                    }
                });
            }
            if let Some(after) = &page.next_after {
                ui.label("この先にも未確認の回復候補があります。");
                if button(ui, "history-next", "次の回復候補", ready) {
                    *action = Some(Action::Page(Some(after.clone())));
                }
            }
        }
    }
}

impl WordApp {
    #[cfg(test)]
    pub(in crate::app) fn has_history_local_submission(&self) -> bool {
        self.history_jobs.local.submitted.is_some()
    }

    #[cfg(debug_assertions)]
    pub(in crate::app) fn open_audio_history_preview(&mut self) {
        self.history_jobs.local.detail = true;
        self.open_audio_history();
    }

    #[cfg(debug_assertions)]
    pub(in crate::app) fn history_preview_ready(&self, wanted: Option<&TrialId>) -> bool {
        self.history_jobs.browser.preview_ready(wanted)
    }

    #[cfg(debug_assertions)]
    pub(in crate::app) fn history_preview_diagnostic(&self) -> String {
        self.history_jobs.browser.preview_diagnostic()
    }

    pub(in crate::app) fn local_input_permission(&self) -> Result<(), String> {
        self.allow_history_goal_edit()
    }

    fn selection(&self) -> Option<&Selection> {
        self.qwen_dialog.as_ref()?.local_selection()
    }

    fn checked_selection(&self, key: Key) -> Result<(&Selection, &[u8]), String> {
        let d = self.qwen_dialog.as_ref().ok_or(STALE)?;
        let input = d.local_selection().filter(|s| s.key == key).ok_or(STALE)?;
        let e = self
            .deck
            .iter()
            .find(|e| e.id == input.entry)
            .ok_or(STALE)?;
        if e.completed() != input.reference
            || serde_json::to_vec(e).map_err(|_| STALE)? != d.target_version()
        {
            return Err(STALE.into());
        }
        Ok((input, d.target_version()))
    }

    pub(in crate::app) fn update_local_input(&mut self, action: Option<Action>) {
        let key = self.selection().map(|s| s.key);
        if !self.history_jobs.confirming_advice()
            && self.history_jobs.local.advice_playback.is_some()
        {
            let _ = self.stop_advice_preview();
        }
        if self.history_jobs.local.input != key {
            self.hide_unclaimed_advice();
        }
        let view = &mut self.history_jobs.local;
        if view.input != key {
            view.invalidate();
            view.input = key;
            view.fields = Fields::default();
            view.notice = None;
            if key.is_some() {
                view.fields.performed =
                    Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false);
            }
        }
        if let Some(action) = action {
            self.apply_history_action(action);
            return;
        }
        let Some(key) = key else { return };
        if self.history_jobs.local.estimating
            || self.history_jobs.local.quote.is_some()
            || goal_issue(self.history_jobs.local.goal()).is_some()
            || self.allow_history(false).is_err()
        {
            return;
        }
        let draft = self.checked_selection(key).and_then(|(input, version)| {
            let view = &self.history_jobs.local;
            input.draft(version, &view.fields, view.goal())
        });
        let local = &mut self.history_jobs.local;
        local.destination = self
            .storage
            .as_ref()
            .expect("permitted store")
            .dir
            .join("audio-history");
        local.invalidated = false;
        let result = draft.and_then(|draft| {
            if !self.history_jobs.invalidate() {
                return Err(LOST.into());
            }
            self.spawn_history(Work::Estimate(draft), None)
        });
        let local = &mut self.history_jobs.local;
        match result {
            Ok(()) => local.estimating = true,
            Err(e) => local.quote = Some(Err(e)),
        }
    }

    fn choose_praat(&mut self, path: Option<PathBuf>) -> Result<(), String> {
        self.allow_history(false)?;
        if let Some(path) = path {
            if !path.is_absolute() {
                return Err("Praatの実行ファイルを絶対パスで選択してください。".into());
            }
            self.history_jobs.praat = Some(path);
        }
        Ok(())
    }

    fn apply_history_action(&mut self, action: Action) {
        self.history_jobs.local.notice = self.do_history_action(action).err();
    }

    fn do_history_action(&mut self, action: Action) -> Result<(), String> {
        match action {
            Action::AdvicePrepare => {
                let saved = self.history_jobs.saved.clone().ok_or(STALE)?;
                self.prepare_saved_advice(saved)
            }
            Action::AdvicePlay(id) => self.play_advice_preview(id),
            Action::AdviceStop => self.stop_advice_preview(),
            Action::AdviceSend(id) => {
                let saved = self.history_jobs.saved.clone().ok_or(STALE)?;
                self.send_saved_advice(id, &saved)
            }
            Action::AdviceCancel => {
                let stopped = self.stop_advice_preview();
                self.cancel_current()?;
                stopped
            }
            Action::Save(key, analyze) => {
                self.allow_history(false)?;
                let view = &self.history_jobs.local;
                if !view.allowed()
                    || view.input != Some(key)
                    || !self
                        .qwen_dialog
                        .as_ref()
                        .is_some_and(QwenDialog::local_ready)
                {
                    return Err(STALE.into());
                }
                let (selection, version) = self.checked_selection(key)?;
                let mut current = selection.draft(version, &view.fields, view.goal())?;
                let quote = self.history_jobs.local.quote.take().ok_or(STALE)??;
                // The capture digest was computed on the worker. Compare
                // every source field before accepting that digest again.
                current.metadata.capture.version = quote.metadata.capture.version.clone();
                if current.key != quote.key
                    || current.metadata != quote.metadata
                    || current.goal != quote.goal
                {
                    return Err(STALE.into());
                }
                let entry = quote.metadata.source.id.clone();
                let version = quote.metadata.source.version.clone();
                let draft = SaveDraft::new(current.audio, quote.metadata)
                    .and_then(|draft| draft.with_goal(Some(current.goal.clone())))
                    .map_err(|e| explain(e.kind))?;
                self.history_jobs.local.submitted = Some(Submission {
                    key,
                    entry,
                    version,
                    goal: current.goal,
                });
                self.start_save(draft, analyze)
            }
            Action::Refresh => {
                self.history_jobs.local.invalidate();
                Ok(())
            }
            Action::Choose => {
                self.allow_history(false)?;
                let path = rfd::FileDialog::new()
                    .set_title("Praatの実行ファイルを選択")
                    .add_filter("Praat", &["exe"])
                    .pick_file();
                self.choose_praat(path)
            }
            Action::ClearPraat => {
                self.allow_history(false)?;
                self.history_jobs.praat = None;
                Ok(())
            }
            Action::Cancel => self.cancel_current(),
            Action::Retry => self.retry_save(),
            Action::Confirm => {
                if matches!(
                    self.history_jobs.pending.as_deref(),
                    Some(Write::Confirmation(..))
                ) {
                    return self.confirm_history_duplicate(now());
                }
                let submission = self.history_jobs.local.submitted.as_ref().ok_or(STALE)?;
                let e = self
                    .deck
                    .iter()
                    .find(|e| e.id == submission.entry)
                    .ok_or(STALE)?;
                if wordweave5::assets::sha256(&serde_json::to_vec(e).map_err(|_| STALE)?)
                    .map_err(|_| STALE)?
                    != submission.version
                    || (self.qwen_dialog.is_some()
                        && self.selection().map(|s| s.key) != Some(submission.key))
                {
                    return Err(STALE.into());
                }
                self.confirm_history_duplicate(now())
            }
            Action::Decline => {
                let j = &mut self.history_jobs;
                let confirmation = matches!(j.pending.as_deref(), Some(Write::Confirmation(..)));
                if j.active.is_some()
                    || j.unconfirmed
                    || j.duplicate.is_none()
                    || (!confirmation && !matches!(j.pending.as_deref(), Some(Write::Original(_))))
                {
                    return Err(BUSY.into());
                }
                j.pending = None;
                j.duplicate = None;
                j.continue_analysis = false;
                j.status = if confirmation {
                    "確認の保存を取り消しました。"
                } else {
                    "試行の追加を取り消しました。既存の記録は残っています。"
                };
                j.invalidate();
                Ok(())
            }
            Action::Page(after) => self.recovery_page(after),
            Action::OpenExpiredConfirmation(operation) => {
                self.open_expired_confirmation(&operation)
            }
            Action::Recover(review) => {
                let payload = if review.candidate().state == RecoveryState::OriginalMissing {
                    vec![Arc::from(self.selection().ok_or(STALE)?.audio.bytes())]
                } else {
                    vec![]
                };
                self.recover_history(review, payload)
            }
            Action::Interrupted(after) => self.interrupted_page(after),
            Action::Inspect(trial, run) => self.inspect_interrupted(trial, run),
            Action::KeepPending => {
                self.allow_history(false)?;
                let j = &mut self.history_jobs;
                j.review.take().ok_or("中断記録を再確認してください。")?;
                j.status = "中断の確定を保留しました。保存済みの記録は変更していません。";
                if !j.advance() {
                    return Err(LOST.into());
                }
                Ok(())
            }
            Action::Resolve(choice) => self.resolve_interrupted(choice, now()),
        }
    }

    pub(in crate::app) fn history_entry(&mut self, ui: &mut egui::Ui) {
        let j = &mut self.history_jobs;
        let label = if j.first_loss.is_some() || j.progress_failed {
            "音読履歴・要確認"
        } else if j.review.is_some() {
            "音読履歴・中断確認"
        } else if j.duplicate.is_some() {
            "音読履歴・重複"
        } else if j.pending.is_some() {
            "音読履歴・未保存"
        } else if j.active.is_some() {
            "音読履歴・処理中"
        } else if matches!(&j.local.latest_quota, Some(Ok(q)) if q.warning) {
            "音読履歴・容量警告"
        } else {
            "音読履歴"
        };
        let entry = history_button_response(ui, "history-show", label, true, None);
        if entry.enabled() && std::mem::take(&mut j.local.restore_history_entry_focus) {
            entry.request_focus();
        }
        if history_button_activated(ui, &entry) {
            j.local.detail = true;
            self.open_audio_history();
        }
    }

    pub(in crate::app) fn history_details(&mut self, ctx: &egui::Context) {
        if !self.history_jobs.local.detail || self.qwen_dialog.is_some() {
            return;
        }
        let ready = self.allow_history(false).is_ok();
        let mut action = None;
        let mut browse_action = None;
        let mut hide = false;
        let response = egui::Modal::new(egui::Id::new("audio-history-local")).show(ctx, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.set_width((ctx.screen_rect().width() - 48.).clamp(120., 1120.));
            ui.set_max_height((ctx.screen_rect().height() - 48.).max(0.));
            egui::ScrollArea::vertical().animated(false).show(ui, |ui| {
                let j = &self.history_jobs;
                ui.heading("音読履歴");
                hide = button(ui, "history-hide", "詳細を閉じる（処理は継続）", true);
                if !j.status.is_empty() {
                    ui.label(j.status);
                }
                if let Some(msg) = &j.local.notice {
                    ui.label(msg);
                }
                j.detail_ui(ui, ready, false, &mut action);
                if !j.confirming_advice() {
                    browse_action = self.draw_audio_history_browser(ui, ready);
                }
            });
        });
        if hide || response.should_close() {
            self.close_history_detail();
            self.history_jobs.local.restore_history_entry_focus = true;
            ctx.request_repaint();
        } else if let Some(a) = action {
            self.apply_history_action(a);
        } else if let Some(a) = browse_action {
            self.apply_audio_history_action(a);
        }
    }
}

#[cfg(test)]
pub(in crate::app) mod ui_test_support {
    use super::*;
    use crate::app::{
        history_job_ui_tests::{Control, Preview, Quota},
        qwen_reading_ui::QwenAction,
    };
    use qwen_audio::{CredentialStore, SafeError, Transport};

    pub(in crate::app) fn install_open(
        app: &mut WordApp,
        store: Arc<dyn CredentialStore>,
        client: Result<Arc<dyn Transport>, SafeError>,
    ) {
        app.qwen_store = store;
        app.history_jobs.test_transport = Some(client);
    }

    pub(in crate::app) fn selected(app: &mut WordApp, path: PathBuf) -> Result<(), String> {
        app.qwen_dialog
            .as_mut()
            .ok_or(STALE)?
            .select_audio(Some(path));
        Ok(())
    }

    pub(in crate::app) fn recorded(
        app: &mut WordApp,
        wav: Vec<u8>,
        warning: Option<String>,
    ) -> Result<(), String> {
        app.qwen_dialog
            .as_mut()
            .ok_or(STALE)?
            .accept_recording(crate::media::CapturedRecording { wav, warning });
        Ok(())
    }

    pub(in crate::app) fn preview(app: &WordApp) -> Preview {
        let d = app.qwen_dialog.as_ref().expect("reading dialog");
        let selection = d.local_selection();
        Preview {
            original: selection
                .map(|s| s.audio.bytes().to_vec())
                .unwrap_or_default(),
            playback: d.playback().unwrap_or_default().to_vec(),
            reference: selection.map(|s| s.reference.clone()).unwrap_or_default(),
            warnings: selection
                .and_then(Selection::warning)
                .map(str::to_owned)
                .into_iter()
                .collect(),
            origin: selection
                .map(Selection::origin)
                .unwrap_or_default()
                .to_owned(),
            loading: d.audio_loading(),
        }
    }

    fn id() -> egui::Id {
        egui::Id::new("local-history-controls")
    }
    type RunControls = Vec<(egui::Id, String, String)>;
    pub(in crate::app) fn begin_frame(ctx: &egui::Context) {
        ctx.data_mut(|data| {
            data.remove::<Vec<Control>>(id());
            data.remove::<RunControls>(id());
        });
    }
    pub(super) fn record_run(ui: &egui::Ui, response: &egui::Response, run: &OpenRun) {
        ui.ctx().data_mut(|data| {
            data.get_temp_mut_or_default::<RunControls>(id()).push((
                response.id,
                run.trial.as_str().to_owned(),
                run.run.as_str().to_owned(),
            ));
        });
    }
    pub(in crate::app) fn run_controls(ctx: &egui::Context) -> RunControls {
        ctx.data(|data| data.get_temp::<RunControls>(id()).unwrap_or_default())
    }
    pub(in crate::app) fn has_expected(app: &WordApp) -> bool {
        app.history_jobs.expected.is_some()
    }
    pub(in crate::app) fn fail_running_save_once(app: &mut WordApp) {
        assert!(app.history_jobs.active.is_none());
        app.history_jobs
            .hooks
            .worker
            .fail_running
            .store(true, Ordering::Relaxed);
    }
    pub(in crate::app) fn projected_warning(retained: u64, additional: u64, limit: u64) -> bool {
        super::projected_warning(retained, additional, limit)
    }
    pub(in crate::app) fn record(ui: &egui::Ui, key: &'static str, r: &egui::Response) {
        ui.ctx().data_mut(|data| {
            data.get_temp_mut_or_default::<Vec<Control>>(id())
                .push(Control {
                    key,
                    id: r.id,
                    rect: r.rect,
                    clip: ui.clip_rect(),
                    enabled: r.enabled(),
                })
        });
    }
    pub(in crate::app) fn controls(ctx: &egui::Context) -> Vec<Control> {
        ctx.data(|data| data.get_temp::<Vec<Control>>(id()).unwrap_or_default())
    }

    pub(in crate::app) fn quota(app: &WordApp) -> Option<Quota> {
        let view = &app.history_jobs.local;
        if view.input != app.selection().map(|s| s.key) {
            return None;
        }
        let q = view.quote.as_ref()?.as_ref().ok()?;
        Some(Quota {
            retained: q.before.retained_bytes,
            additional: q.additional.ok()?.unwrap_or(0),
            limit: q.before.limit_bytes,
            warning: q.before.warning,
            destination: view.destination.clone(),
        })
    }
    pub(in crate::app) fn selected_praat(app: &WordApp) -> Option<PathBuf> {
        app.history_jobs.praat.clone()
    }
    pub(in crate::app) fn praat_choice(
        app: &mut WordApp,
        path: Option<PathBuf>,
    ) -> Result<(), String> {
        app.choose_praat(path)
    }
    pub(in crate::app) fn select_saved(app: &mut WordApp, saved: SavedTrial) {
        app.select_saved_advice(saved);
    }

    pub(in crate::app) fn close_reading(app: &mut WordApp) -> Result<(), String> {
        let d = app.qwen_dialog.as_mut().ok_or(STALE)?;
        if d.dispatch_frame(&[QwenAction::Close], &egui::Context::default()) {
            app.qwen_dialog = None;
            app.close_history_detail();
        }
        Ok(())
    }
    pub(in crate::app) fn stop_and_join(app: &mut WordApp) {
        use crate::app::backup_ui::{c0_audio_load_evidence_tests as loads, c0_evidence_tests};
        if app.qwen_dialog.is_some() {
            close_reading(app).expect("fixture: close local reading dialog");
        }
        assert!(
            app.history_jobs.browser.drain(),
            "fixture: join history reader"
        );
        app.stop_history_playback_on_exit();
        // Includes dialogs closed earlier. The process-wide audio registry
        // retains join handles, so wait for this host's own termination proofs.
        let evidence = &app.restore_runtime_evidence;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            evidence.collect_finished();
            let state = c0_evidence_tests::probe(evidence);
            if !state.lost
                && loads::pending_count(evidence) == 0
                && (state.never_started
                    || (!state.owners.is_empty()
                        && state.owners.iter().all(|o| o.lifecycle == "Quiesced")))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "fixture: dialog, runtime or decoder cleanup not confirmed"
            );
            std::thread::yield_now();
        }
    }
}
