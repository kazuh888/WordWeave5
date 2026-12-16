//! Saved pronunciation history, with an independently tracked reader.
use std::{
    sync::mpsc,
    thread::{self, JoinHandle},
};

use chrono::{Datelike, NaiveDate, NaiveTime, Timelike};
use eframe::egui;
use wordweave5::audio_history::{
    jobs::{
        practice_recorded_at, CalendarDate, ComparisonBasis, DetailKey, HeardOriginalTarget,
        HistoryDateError, HistoryDetail, HistoryPeriod, HistoryQuery, HistoryRow, HistoryViewModel,
        HistoryWorker, JobControl, SavedTrial,
    },
    HistoryError, HistoryErrorKind, RecordedAt, RootRef, RunId, TrialId,
};

use super::{controls::Button, WordApp};

const HISTORY_PAGE_SIZE: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ViewStamp {
    pub(super) root: Option<RootRef>,
    pub(super) display_generation: u64,
    serial: u64,
}

#[derive(Clone)]
enum Request {
    View(HistoryQuery, i16),
    Detail(DetailKey),
}

enum Reply {
    View(
        Result<HistoryViewModel, HistoryError>,
        Option<(HistoryPeriod, i16)>,
    ),
    Detail(Result<HistoryDetail, HistoryError>),
}

struct Reader {
    stamp: ViewStamp,
    control: JobControl,
    handle: JoinHandle<()>,
    result: mpsc::Receiver<Option<Reply>>,
}

#[derive(Default)]
pub(super) struct Browser {
    open: bool,
    root: Option<RootRef>,
    display_generation: u64,
    serial: u64,
    applied_serial: Option<u64>,
    reader: Option<Reader>,
    pending: Option<Request>,
    query: HistoryQuery,
    view_needs_refresh: bool,
    wanted: Option<TrialId>,
    analysis: Option<RunId>,
    advice: Option<RunId>,
    reflection: Option<usize>,
    detail_key: Option<DetailKey>,
    view: Option<HistoryViewModel>,
    detail: Option<HistoryDetail>,
    reference_tab: bool,
    page: usize,
    period_input: PeriodInput,
    requested_offset_minutes: i16,
    applied_period: Option<(HistoryPeriod, i16)>,
    pub(super) draft: Option<ConfirmationDraft>,
    goal_replacement: Option<GoalReplacement>,
    pub(super) notice: Option<String>,
    focus: Option<FocusTarget>,
    #[cfg(test)]
    read_starts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    joins: usize,
    #[cfg(test)]
    adoptions: usize,
    #[cfg(test)]
    pause: Option<ReadPauseGate>,
}

impl Browser {
    pub(super) fn outstanding(&self) -> bool {
        self.reader.is_some()
    }

    pub(super) fn unsaved(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn discard_draft(&mut self) {
        self.draft = None;
    }

    pub(super) fn cancel_inflight(&mut self) {
        // An exit prompt pauses browsing. If the user dismisses it, the
        // requested view still needs to be read after the cancelled reader joins.
        self.pending = if self.open && self.view_needs_refresh && self.read_pending() {
            Some(Request::View(
                self.query.clone(),
                self.requested_offset_minutes,
            ))
        } else {
            None
        };
        self.cancel_reader();
    }

    pub(super) fn wants_read(&self) -> bool {
        self.open && self.pending.is_some()
    }

    pub(super) fn read_pending(&self) -> bool {
        self.outstanding() || self.wants_read()
    }

    pub(super) fn has_selection(&self) -> bool {
        self.open && self.wanted.is_some()
    }

    fn cancel_reader(&self) {
        if let Some(reader) = &self.reader {
            reader.control.cancel();
        }
    }

    fn next(counter: &mut u64) -> Result<(), &'static str> {
        *counter = counter.saturating_add(1);
        if *counter == u64::MAX {
            Err("History browse generation exhausted")
        } else {
            Ok(())
        }
    }

    pub(super) fn generation_exhausted(&self) -> bool {
        self.display_generation == u64::MAX || self.serial == u64::MAX
    }

    fn invalidate_display(&mut self) -> Result<(), &'static str> {
        self.cancel_reader();
        Self::next(&mut self.display_generation)?;
        self.goal_replacement = None;
        self.pending = None;
        self.detail_key = None;
        self.detail = None;
        self.query.detail = None;
        self.focus = None;
        if let Some(draft) = &mut self.draft {
            draft.invalidate();
        }
        Ok(())
    }

    fn queue(&mut self, request: Request) -> Result<(), &'static str> {
        self.cancel_reader();
        Self::next(&mut self.serial)?;
        self.goal_replacement = None;
        self.pending = Some(request);
        Ok(())
    }

    fn queue_view(&mut self) -> Result<(), &'static str> {
        self.query.display_generation = self.display_generation;
        self.view_needs_refresh = true;
        self.queue(Request::View(
            self.query.clone(),
            self.requested_offset_minutes,
        ))
    }

    fn current_stamp(&self) -> ViewStamp {
        ViewStamp {
            root: self.root.clone(),
            display_generation: self.display_generation,
            serial: self.serial,
        }
    }

    fn reusable_goal(&self, stamp: &ViewStamp, key: &DetailKey) -> Option<&str> {
        if self.read_pending()
            || !self.accepts(stamp, key)
            || self.wanted.as_ref() != Some(&key.target.id)
        {
            return None;
        }
        let view = self.view.as_ref()?;
        let row = view.rows.get(&key.target.id)?;
        let detail = self.detail.as_ref()?;
        if view.root.as_ref() != Some(&key.root)
            || row.target != key.target
            || row.summary.trashed
            || detail.key != *key
        {
            return None;
        }
        detail
            .trial
            .input
            .goal
            .as_ref()
            .map(|goal| goal.text.as_str())
    }

    pub(super) fn accepts(&self, stamp: &ViewStamp, key: &DetailKey) -> bool {
        self.open && self.current_stamp() == *stamp && self.detail_key.as_ref() == Some(key)
    }

    pub(super) fn restored(&mut self) -> Result<(), &'static str> {
        self.invalidate_display()?;
        self.open = false;
        self.view = None;
        self.view_needs_refresh = false;
        self.applied_period = None;
        self.pending = None;
        self.wanted = None;
        self.draft = None;
        self.notice = None;
        self.root = None;
        Ok(())
    }

    fn root_changed(&mut self, root: Option<RootRef>) -> Result<(), &'static str> {
        self.invalidate_display()?;
        self.root = root;
        self.view = None;
        self.applied_serial = None;
        if self.open {
            self.queue_view()?;
        }
        Ok(())
    }

    fn key_for(&self, id: &TrialId) -> Option<DetailKey> {
        let view = self.view.as_ref()?;
        let row = view.rows.get(id)?;
        let (analysis, advice) = if self.wanted.as_ref() == Some(id) {
            (
                self.analysis
                    .as_ref()
                    .filter(|run| row.analysis_runs.contains(run))
                    .cloned(),
                self.advice
                    .as_ref()
                    .filter(|run| row.advice_runs.contains(run))
                    .cloned(),
            )
        } else {
            (view.selected.get(id).cloned().flatten(), None)
        };
        Some(DetailKey {
            root: view.root.clone()?,
            target: row.target.clone(),
            analysis,
            advice,
            reflection: if self.wanted.as_ref() == Some(id) {
                self.reflection
            } else {
                None
            },
        })
    }

    fn queue_detail(&mut self) -> Result<(), &'static str> {
        if self.view_needs_refresh {
            return self.queue_view();
        }
        let key = self.wanted.as_ref().and_then(|id| self.key_for(id));
        self.detail_key.clone_from(&key);
        self.query.detail.clone_from(&key);
        if let Some(key) = key {
            self.queue(Request::Detail(key))?;
        } else if self.open && self.view.is_none() {
            self.queue_view()?;
        }
        Ok(())
    }

    fn show_wanted_in_list(&mut self) {
        let (Some(view), Some(id)) = (&self.view, &self.wanted) else {
            return;
        };
        let (reference_tab, visible) = if view.reference_order.contains(id) {
            (true, &view.visible_reference)
        } else if view.practice_order.contains(id) {
            (false, &view.visible_practice)
        } else {
            return;
        };
        if self.reference_tab != reference_tab {
            self.reference_tab = reference_tab;
            self.page = 0;
        }
        if let Some(index) = visible.iter().position(|trial| trial == id) {
            self.page = index / HISTORY_PAGE_SIZE;
        }
    }

    fn apply_reply(&mut self, reply: Reply, serial: u64) -> Result<(), &'static str> {
        match reply {
            Reply::View(Ok(view), period) => {
                if view.display_generation != self.display_generation {
                    return Err("History browsing returned an unmatched view");
                }
                if view.root != self.root {
                    // The disk commit can finish before its writer joins on
                    // the UI thread. Refresh when the owner adopts that root.
                    return Ok(());
                }
                self.query.selected.clone_from(&view.selected);
                self.query.baseline.clone_from(&view.baseline);
                self.query.current.clone_from(&view.selection.current);
                if let Some(id) = &self.wanted {
                    self.analysis = view.selected.get(id).cloned().flatten();
                }
                let first_view_for_root = self.view.is_none();
                self.view = Some(view);
                self.view_needs_refresh = false;
                if first_view_for_root {
                    self.show_wanted_in_list();
                }
                self.applied_period = period;
                self.applied_serial = Some(serial);
                #[cfg(test)]
                {
                    self.adoptions += 1;
                }
                let key = self.wanted.as_ref().and_then(|id| self.key_for(id));
                if self.detail.as_ref().map(|detail| &detail.key) != key.as_ref() {
                    if self.detail.take().is_some() {
                        self.focus = None;
                        if let Some(draft) = &mut self.draft {
                            draft.invalidate();
                        }
                    }
                    self.queue_detail()?;
                } else {
                    self.detail_key.clone_from(&key);
                    self.query.detail = key;
                }
            }
            Reply::Detail(Ok(detail)) => {
                if self.detail_key.as_ref() != Some(&detail.key) {
                    return Err("History browsing returned an unmatched detail");
                }
                self.detail = Some(detail);
                self.applied_serial = Some(serial);
                #[cfg(test)]
                {
                    self.adoptions += 1;
                }
            }
            Reply::View(Err(err), _) | Reply::Detail(Err(err)) => {
                self.notice = Some(history_error(err.kind).into());
            }
        }
        Ok(())
    }
}

impl Browser {
    /// Called after normal close drainage or in the final application teardown.
    pub(super) fn drain(&mut self) -> bool {
        self.pending = None;
        self.cancel_reader();
        self.reader.take().is_none_or(|reader| {
            let stopped = reader.handle.join().is_ok();
            #[cfg(test)]
            {
                self.joins += 1;
            }
            stopped
        })
    }

    pub(super) fn comparison_view(&self) -> Option<(&HistoryViewModel, Option<&HistoryDetail>)> {
        if self.view_needs_refresh {
            return None;
        }
        let view = self.view.as_ref().filter(|view| view.root == self.root)?;
        let detail = self
            .detail
            .as_ref()
            .filter(|detail| self.detail_key.as_ref() == Some(&detail.key));
        Some((view, detail))
    }

    fn comparison_open(&self, id: &TrialId) -> Option<Action> {
        self.comparison_view()?;
        let key = self.key_for(id)?;
        Some(Action::OpenComparison(self.current_stamp(), key))
    }

    pub(super) fn discard_saved_confirmation_draft(&mut self, saved: &ConfirmationDraft) {
        if self.draft.as_ref().is_some_and(|draft| {
            draft.trial_id() == saved.trial_id()
                && draft.date == saved.date
                && draft.time == saved.time
                && draft.offset == saved.offset
        }) {
            self.draft = None;
        }
    }

    pub(super) fn guide_reconfirmation(&mut self, practice: bool) {
        self.focus = Some(if practice {
            FocusTarget::PracticeConfirmation
        } else {
            FocusTarget::ExampleConfirmation
        });
    }

    #[cfg(debug_assertions)]
    pub(super) fn preview_ready(&self, wanted: Option<&TrialId>) -> bool {
        !self.outstanding()
            && !self.wants_read()
            && self.comparison_view().is_some_and(|(_, detail)| {
                wanted.is_none_or(|id| detail.is_some_and(|detail| &detail.key.target.id == id))
            })
    }

    #[cfg(debug_assertions)]
    pub(super) fn preview_diagnostic(&self) -> String {
        format!(
            "requested={} applied={:?} outstanding={} notice={:?}",
            self.serial,
            self.applied_serial,
            self.outstanding(),
            self.notice
        )
    }
}

fn show_trial_list(
    view: &HistoryViewModel,
    reference_tab: &mut bool,
    page: &mut usize,
    wanted: Option<&TrialId>,
    ui: &mut egui::Ui,
    action: &mut Option<Action>,
) {
    ui.strong("保存済みの試行");
    ui.horizontal_wrapped(|ui| {
        if button(
            ui,
            "history-list-practice",
            "練習",
            *reference_tab,
            None,
            None,
        ) {
            *reference_tab = false;
            *page = 0;
        }
        if button(
            ui,
            "history-list-reference",
            "参考音声",
            !*reference_tab,
            None,
            None,
        ) {
            *reference_tab = true;
            *page = 0;
        }
    });
    let (rows, total, label) = if *reference_tab {
        (
            &view.visible_reference,
            view.totals.reference,
            "参考音声（保存日時で絞込み）",
        )
    } else {
        (&view.visible_practice, view.totals.practice, "練習")
    };
    ui.label(format!("{label}　{}件 / 全期間 {total}件", rows.len()));
    if rows.is_empty() {
        ui.label(if total == 0 {
            "保存済みの試行はありません。"
        } else {
            "この期間に該当する試行はありません。"
        });
        return;
    }
    *page = (*page).min((rows.len() - 1) / HISTORY_PAGE_SIZE);
    for id in rows
        .iter()
        .skip(*page * HISTORY_PAGE_SIZE)
        .take(HISTORY_PAGE_SIZE)
    {
        let Some(row) = view.rows.get(id) else {
            continue;
        };
        ui.push_id(id.as_str(), |ui| {
            let summary = &row.summary;
            let time = summary.performed_at.unwrap_or(summary.created_at);
            let selected = if wanted == Some(id) {
                "表示中　"
            } else {
                ""
            };
            if button(
                ui,
                "history-row",
                &format!(
                    "{selected}{} ／ 保存順 {}",
                    format_at(time),
                    summary.admitted_sequence
                ),
                true,
                Some(id),
                None,
            ) {
                *action = Some(Action::Open(id.clone()));
            }
            let kind = if summary.performed_at.is_some() {
                "本人・日時確認済み"
            } else {
                "参考音声"
            };
            ui.label(format!(
                "{kind}　{}　保存 {}",
                match_status(summary.match_state),
                format_at(summary.created_at)
            ));
            if row.duplicates.records_with_same_bytes > 1 {
                ui.label(format!(
                    "同じ原音の試行 {}件",
                    row.duplicates.records_with_same_bytes
                ));
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        if button(ui, "history-list-prev", "前の一覧", *page > 0, None, None) {
            *page -= 1;
        }
        if button(
            ui,
            "history-list-next",
            "次の一覧",
            (*page + 1) * HISTORY_PAGE_SIZE < rows.len(),
            None,
            None,
        ) {
            *page += 1;
        }
    });
}

fn match_status(state: wordweave5::audio_history::compare::MatchState) -> &'static str {
    use wordweave5::audio_history::compare::MatchState;
    match state {
        MatchState::Unconfirmed => "例文一致　未確認",
        MatchState::Human => "例文一致　本人確認済み",
        MatchState::Ai => "例文一致　Qwen評価",
        MatchState::HumanAndAi => "例文一致　本人確認・Qwen評価",
        MatchState::Mismatch => "例文一致　不一致",
        MatchState::Conflict => "例文一致　確認が競合",
    }
}

fn show_detail(
    detail: Option<&HistoryDetail>,
    draft: &mut Option<ConfirmationDraft>,
    focus: &mut Option<FocusTarget>,
    view: &HistoryViewModel,
    eligibility: &DetailActions,
    ui: &mut egui::Ui,
    action: &mut Option<Action>,
) {
    let Some(detail) = detail else { return };
    ui.strong("試行の詳細");
    let key = &detail.key;
    let id = &key.target.id;
    let Some(row) = view.rows.get(id) else { return };
    ui.push_id(id.as_str(), |ui| {
        ui.label(format!("試行 {}", id.as_str()));
        ui.label(format!("保存日時 {}", format_at(detail.trial.created_at)));
        if let Some(performed) = row.summary.performed_at {
            ui.label(format!("練習日時 {}", format_at(performed)));
        }
        if !view.visible_practice.contains(id) && !view.visible_reference.contains(id) {
            ui.label("表示中の試行は一覧の期間外です。");
        }
        ui.separator();
        ui.strong("原音と保存時の英文");
        let original = detail.original.is_ok();
        let input = &detail.trial.input;
        if !original {
            ui.strong("原音を確認できません。保存済みの結果を表示しています。");
        }
        if !detail.trial.input.audio.warnings.is_empty() {
            ui.strong("途中までの録音です。");
        }
        if row.duplicates.records_with_same_bytes > 1 {
            ui.label(format!(
                "同じ原音の試行 {}件",
                row.duplicates.records_with_same_bytes
            ));
        }
        if button(
            ui,
            "history-play-original",
            "原音を再生",
            original,
            Some(id),
            None,
        ) {
            *action = Some(Action::Play(key.clone()));
        }
        ui.strong("保存した英文");
        let _reference = ui.add(
            egui::Label::new(detail.trial.input.reference.text.as_str())
                .wrap()
                .selectable(true),
        );
        #[cfg(test)]
        test_support::record(
            ui,
            "history-fixed-reference",
            &_reference,
            Some(id),
            None,
            None,
        );
        ui.label(format!(
            "参照版 {}",
            detail.trial.input.reference.sha256.as_str()
        ));
        if let Some(source) = &input.reference.source {
            ui.label(format!("保存時の出所　{} / {}", source.host, source.id));
            ui.label(format!("出所の版　{}", source.version));
        }
        let origin = match input.audio.origin {
            wordweave5::audio_history::Origin::CapturedWav => "マイク録音",
            wordweave5::audio_history::Origin::Imported => "ファイル取込",
        };
        ui.label(format!(
            "原音の由来　{origin} ／ {} Hz・{} チャンネル",
            input.audio.rate, input.audio.channels
        ));
        if let Some(goal) = &detail.trial.input.goal {
            ui.strong("音読の目標（保存時）");
            ui.add(egui::Label::new(goal.text.as_str()).wrap().selectable(true));
            if button(
                ui,
                "history-goal-reuse",
                "今回の音読の目標に使う",
                eligibility.can_prepare && !row.summary.trashed,
                Some(id),
                None,
            ) {
                *action = Some(Action::ReuseGoal(eligibility.stamp.clone(), key.clone()));
            }
        }
        let capture = &detail.trial.input.capture;
        ui.label(match capture.confirmed_at {
            Some(_) => "収録条件は保存時に確認済みです。",
            None => "収録条件は未確認です。",
        });
        for (label, value) in [
            ("機器", &capture.device),
            ("距離", &capture.distance),
            ("ゲイン", &capture.gain),
            ("環境", &capture.environment),
        ] {
            ui.label(format!("{label}　{}", value.as_deref().unwrap_or("不明")));
        }
        ui.label(match row.summary.match_state {
            wordweave5::audio_history::compare::MatchState::Unconfirmed => "例文一致は未確認です。",
            wordweave5::audio_history::compare::MatchState::Human => "例文一致　本人確認済み",
            wordweave5::audio_history::compare::MatchState::Ai => "例文一致　Qwen評価",
            wordweave5::audio_history::compare::MatchState::HumanAndAi => {
                "例文一致　本人確認・Qwen評価"
            }
            wordweave5::audio_history::compare::MatchState::Mismatch => "例文一致　不一致",
            wordweave5::audio_history::compare::MatchState::Conflict => {
                "例文一致の根拠が競合しています。"
            }
        });
        if !row.summary.unavailable_evidence.is_empty() {
            ui.strong("一部の例文一致の根拠を読み取れません。");
        }
        ui.separator();
        ui.strong("解析と比較");
        if button(
            ui,
            "history-baseline",
            "この試行と同じ条件で比較",
            row.cohort.is_some(),
            Some(id),
            None,
        ) {
            *action = Some(Action::Baseline(id.clone()));
        }
        if button(
            ui,
            "history-current",
            "今回にする",
            view.points.contains(id),
            Some(id),
            None,
        ) {
            *action = Some(Action::Current(id.clone()));
        }
        show_exclusions(ui, row);
        let AnalysisAction { analysis, advice } =
            show_versions(ui, detail, row, &eligibility.stamp, focus);
        if let Some(run) = analysis {
            *action = Some(Action::Analysis(id.clone(), run));
        }
        if let Some(run) = advice {
            *action = Some(Action::Advice(eligibility.stamp.clone(), key.clone(), run));
        }
        if !detail.trial.reflections.is_empty() {
            super::controls::CollapsingHeader::new("振り返り").show(ui, |ui| {
                for index in 0..detail.trial.reflections.len() {
                    ui.push_id(index, |ui| {
                        if button(
                            ui,
                            "history-reflection",
                            &format!("振り返り {}", index + 1),
                            detail.key.reflection != Some(index),
                            Some(id),
                            None,
                        ) {
                            *action = Some(Action::Reflection(index));
                        }
                    });
                }
                match detail.reflection.as_ref() {
                    Some(Ok(entry)) => {
                        ui.label(format_at(entry.at));
                        ui.label(&entry.text);
                    }
                    Some(Err(error)) => {
                        ui.strong(history_error(error.kind));
                    }
                    None => {}
                }
            });
        }
        if button(
            ui,
            "history-reanalyze",
            "再解析",
            eligibility.can_prepare && original,
            Some(id),
            None,
        ) {
            *action = Some(Action::SavedAction(
                key.clone(),
                SavedTrialAction::Reanalyze,
            ));
        }
        if button(
            ui,
            "history-advice-prepare",
            "Qwenの確認へ",
            eligibility.can_prepare && original,
            Some(id),
            None,
        ) {
            *action = Some(Action::SavedAction(
                key.clone(),
                SavedTrialAction::PrepareAdvice,
            ));
        }
        ui.separator();
        show_confirmation(ui, row, key, eligibility, draft, focus, action);
    });
}

fn show_exclusions(ui: &mut egui::Ui, row: &HistoryRow) {
    use wordweave5::audio_history::compare::ExclusionReason::*;

    let mut details = Vec::new();
    for &reason in &row.reasons {
        if matches!(
            reason,
            AnalysisUnavailable
                | AnalysisFailed
                | AnalysisCancelled
                | AnalysisTimedOut
                | AnalysisInterrupted
                | ReferenceSourceUnresolved
                | AmbiguousDuplicate
                | DuplicateScopeIncomplete
        ) {
            ui.strong(super::history_jobs::history_exclusion_reason(reason));
        } else {
            details.push(reason);
        }
    }
    if !details.is_empty() {
        let summary = if row.analysis_runs.is_empty() {
            "比較対象外・解析結果なし"
        } else {
            "比較対象外"
        };
        super::controls::CollapsingHeader::new(summary).show(ui, |ui| {
            for reason in details {
                ui.label(super::history_jobs::history_exclusion_reason(reason));
            }
        });
    }
}

struct AnalysisAction {
    analysis: Option<Option<RunId>>,
    advice: Option<RunId>,
}

fn show_versions(
    ui: &mut egui::Ui,
    detail: &HistoryDetail,
    row: &HistoryRow,
    stamp: &ViewStamp,
    focus: &mut Option<FocusTarget>,
) -> AnalysisAction {
    let id = &detail.key.target.id;
    let mut action = AnalysisAction {
        analysis: None,
        advice: None,
    };
    let _analysis_section = super::controls::CollapsingHeader::new("解析版").show(ui, |ui| {
        if button(
            ui,
            "history-analysis-run",
            "解析版を選択しない",
            detail.key.analysis.is_some(),
            Some(id),
            None,
        ) {
            action.analysis = Some(None);
        }
        for (index, run) in row.analysis_runs.iter().enumerate() {
            if button(
                ui,
                "history-analysis-run",
                &format!("解析版 {}", index + 1),
                detail.key.analysis.as_ref() != Some(run),
                Some(id),
                Some(run),
            ) {
                action.analysis = Some(Some(run.clone()));
            }
        }
    });
    match &detail.analysis {
        Some(Ok(view)) => {
            ui.label(format!(
                "解析版　{} ／ {}",
                view.run.id.as_str(),
                format_at(view.run.started_at)
            ));
            ui.label(format!(
                "復号　{} {}",
                view.run.decoder.name, view.run.decoder.version
            ));
            super::controls::CollapsingHeader::new("解析設定").show(ui, |ui| {
                let profile = &view.run.profile;
                ui.label(format!("解析設定の版　{}", profile.profile_id));
                ui.label(format!(
                    "音量のフレーム幅 {} ms・間隔 {} ms ／ 低エネルギーの閾値 {} dBFS・最短 {} ms",
                    profile.energy.window_ms,
                    profile.energy.hop_ms,
                    profile.energy.low_threshold_dbfs,
                    profile.energy.min_low_interval_ms
                ));
                ui.label(format!(
                    "F0 探索範囲 {}–{} Hz ／ 間隔 {} 秒",
                    profile.pitch.floor_hz, profile.pitch.top_hz, profile.pitch.step_seconds
                ));
            });
            if let Some(report) = &view.result {
                if let Some(engine) = &report.pitch_engine {
                    ui.label(format!("解析エンジン　{} {}", engine.name, engine.version));
                }
                ui.label(super::history_jobs::history_analysis_summary(report));
            } else {
                ui.label(super::history_jobs::history_analysis_state(view.run.state));
            }
        }
        Some(Err(err)) => {
            ui.strong(history_error(err.kind));
        }
        None => {
            ui.label("解析版は選択されていません。");
        }
    };
    if matches!(focus.as_ref(), Some(FocusTarget::Comparison(expected)) if expected == &detail.key)
        && reveal_analysis_header(ui, &_analysis_section.header_response)
    {
        *focus = None;
    }
    #[cfg(test)]
    test_support::record(
        ui,
        "history-analysis-fold",
        &_analysis_section.header_response,
        Some(id),
        None,
        None,
    );
    let _advice_section = super::controls::CollapsingHeader::new("助言の版").show(ui, |ui| {
        ui.push_id((stamp.display_generation, stamp.serial), |ui| {
            for (index, run) in row.advice_runs.iter().enumerate() {
                if button(
                    ui,
                    "history-advice-run",
                    &format!("助言版 {}", index + 1),
                    detail.key.advice.as_ref() != Some(run),
                    Some(id),
                    Some(run),
                ) {
                    action.advice = Some(run.clone());
                }
            }
        });
        match &detail.advice {
            Some(Ok(view)) => {
                ui.label(format!(
                    "Qwen評価の開始　{}",
                    format_at(view.run.started_at)
                ));
                ui.label(format!(
                    "提供元の版 {} ／ 指示の版 {} ／ 読取処理の版 {}",
                    view.run.versions.provider, view.run.versions.prompt, view.run.versions.parser
                ));
                super::history_jobs::show_saved_advice_result(ui, &view.run, view.result.as_ref());
            }
            Some(Err(err)) => {
                ui.strong(history_error(err.kind));
            }
            None => {
                ui.label("助言の版は選択されていません。");
            }
        };
    });
    #[cfg(test)]
    test_support::record(
        ui,
        "history-advice-fold",
        &_advice_section.header_response,
        Some(id),
        None,
        None,
    );
    action
}

fn reveal_analysis_header(ui: &egui::Ui, response: &egui::Response) -> bool {
    if !response.has_focus() {
        response.request_focus();
    }
    let viewport = ui.clip_rect().intersect(ui.ctx().screen_rect());
    if !viewport.is_positive() {
        return false;
    }
    let rect = response.rect;
    let fits = rect.height() <= viewport.height();
    if viewport.min.y <= rect.min.y && rect.max.y <= viewport.max.y
        || !fits && viewport.intersects(rect)
    {
        return true;
    }

    let align = if fits {
        egui::Align::Center
    } else {
        egui::Align::Min
    };
    response.scroll_to_me_animation(Some(align), egui::style::ScrollAnimation::none());
    // The scroll area stores its new offset after this pass has laid out the header.
    ui.ctx()
        .request_discard("reveal selected audio history analysis header");
    false
}

fn show_confirmation(
    ui: &mut egui::Ui,
    row: &HistoryRow,
    key: &DetailKey,
    eligibility: &DetailActions,
    draft: &mut Option<ConfirmationDraft>,
    focus: &mut Option<FocusTarget>,
    action: &mut Option<Action>,
) {
    let id = &key.target.id;
    let reference = row.summary.performed_at.is_none();
    let practice_pending = eligibility.practice_trial.as_ref() == Some(id);
    if let Some(other) = draft.as_ref().filter(|d| d.trial_id() != id || !reference) {
        if other.trial_id() == id {
            ui.strong("保存済みの練習日時と、未保存の日時入力があります。");
        } else {
            ui.strong("別の試行に未保存の練習日時があります。");
        }
        if button(
            ui,
            "history-confirm-draft-discard",
            "確認入力を破棄",
            eligibility.practice_trial.as_ref() != Some(other.trial_id()),
            None,
            None,
        ) {
            *draft = None;
        }
    } else if reference {
        let section = ui.strong("本人と練習日時を確認");
        if matches!(focus, Some(FocusTarget::PracticeConfirmation)) {
            section.scroll_to_me(Some(egui::Align::Min));
            *focus = None;
        }
        let mut editor = draft
            .take()
            .unwrap_or_else(|| ConfirmationDraft::new(key.clone()));
        if editor.key != *key {
            editor.invalidate();
            editor.key = key.clone();
        }
        if editor.invalidated {
            ui.label("保存済みの版が変わりました。本人と日時を確認し直してください。");
        }
        let changed = ui
            .add_enabled_ui(!practice_pending, |ui| {
                text_field(
                    ui,
                    "history-practice-date",
                    "練習日",
                    &mut editor.date,
                    "YYYY-MM-DD",
                ) | text_field(
                    ui,
                    "history-practice-clock",
                    "時刻",
                    &mut editor.time,
                    "hh:mm:ss",
                ) | text_field(
                    ui,
                    "history-practice-offset",
                    "UTC時差",
                    &mut editor.offset,
                    "+09:00",
                )
            })
            .inner;
        if changed {
            editor.time_checked = None;
        }
        let parsed = parse_practice_time(&editor);
        if !editor.date.is_empty() && !editor.time.is_empty() && !editor.offset.is_empty() {
            if let Err(err) = parsed {
                ui.label(date_error(err));
            }
        }
        let speaker_label = if editor.speaker_checked.is_some() {
            "本人確認済み"
        } else {
            "自分の音読であることを確認"
        };
        if button(
            ui,
            "history-practice-speaker",
            speaker_label,
            eligibility.can_write && !practice_pending && editor.speaker_checked.is_none(),
            Some(id),
            None,
        ) {
            editor.speaker_checked = Some(super::history_jobs::history_confirmation_time());
        }
        if button(
            ui,
            "history-practice-time",
            "この練習日時を確認",
            eligibility.can_write && !practice_pending && parsed.is_ok(),
            Some(id),
            None,
        ) {
            if let Ok(at) = parsed {
                editor.time_checked = Some((at, super::history_jobs::history_confirmation_time()));
            }
        }
        let ready = editor.speaker_checked.is_some() && editor.time_checked.is_some();
        if ready {
            editor.invalidated = false;
        }
        if button(
            ui,
            "history-confirm-practice",
            "この試行を練習として登録",
            ready && eligibility.can_write && !practice_pending,
            Some(id),
            None,
        ) {
            *action = Some(Action::Practice(key.clone()));
        }
        let touched = editor.speaker_checked.is_some()
            || !editor.date.is_empty()
            || !editor.time.is_empty()
            || !editor.offset.is_empty();
        if touched
            && !button(
                ui,
                "history-confirm-draft-discard",
                "確認入力を破棄",
                !practice_pending,
                Some(id),
                None,
            )
        {
            *draft = Some(editor);
        }
    }
    let section = ui.label("例文との一致は、原音を聴き返し、保存した英文を見て確認します。");
    if matches!(focus, Some(FocusTarget::ExampleConfirmation)) {
        section.scroll_to_me(Some(egui::Align::Min));
        *focus = None;
    }
    if button(
        ui,
        "history-confirm-match",
        "この例文を読んだことを確認",
        eligibility.can_write && eligibility.heard,
        Some(id),
        None,
    ) {
        *action = Some(Action::Match(key.clone()));
    }
}

fn parse_practice_time(draft: &ConfirmationDraft) -> Result<RecordedAt, HistoryDateError> {
    let time = NaiveTime::parse_from_str(draft.time.trim(), "%H:%M:%S")
        .map_err(|_| HistoryDateError::InvalidTime)?;
    if time.nanosecond() != 0 {
        return Err(HistoryDateError::InvalidTime);
    }
    practice_recorded_at(
        parse_date(&draft.date)?,
        time.hour(),
        time.minute(),
        time.second(),
        parse_offset(&draft.offset)?,
    )
}

pub(super) fn format_at(at: RecordedAt) -> String {
    chrono::DateTime::from_timestamp_millis(at.utc_millis)
        .zip(chrono::FixedOffset::east_opt(
            i32::from(at.offset_minutes) * 60,
        ))
        .map(|(utc, offset)| {
            utc.with_timezone(&offset)
                .format("%Y-%m-%d %H:%M:%S %:z")
                .to_string()
        })
        .unwrap_or_else(|| "日時不明".into())
}

fn text_field(
    ui: &mut egui::Ui,
    key: &'static str,
    label: &str,
    text: &mut String,
    hint: &str,
) -> bool {
    ui.label(label);
    let response = ui.add(
        egui::TextEdit::singleline(text)
            .id_salt(key)
            .hint_text(hint),
    );
    #[cfg(test)]
    test_support::record(ui, key, &response, None, None, None);
    response.changed()
}

fn button(
    ui: &mut egui::Ui,
    key: &'static str,
    label: &str,
    enabled: bool,
    trial: Option<&TrialId>,
    run: Option<&RunId>,
) -> bool {
    let response = ui
        .push_id((key, trial, run), |ui| {
            ui.add_enabled(enabled, Button::new(label).wrap())
        })
        .inner;
    if response.gained_focus() {
        response.scroll_to_me_animation(
            Some(egui::Align::Center),
            egui::style::ScrollAnimation::none(),
        );
    }
    #[cfg(test)]
    test_support::record(ui, key, &response, trial, run, None);
    response.clicked()
}

#[cfg(test)]
struct ReadPauseGate {
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

#[cfg(test)]
pub(super) mod test_support {
    use super::*;
    use wordweave5::audio_history::OperationId;

    #[derive(Clone, Debug)]
    pub(in crate::app) struct Control {
        pub key: &'static str,
        pub id: egui::Id,
        pub trial: Option<TrialId>,
        pub run: Option<RunId>,
        pub operation: Option<OperationId>,
        pub rect: egui::Rect,
        pub clip_rect: egui::Rect,
        pub enabled: bool,
        pub focused: bool,
    }

    fn controls_id() -> egui::Id {
        egui::Id::new("audio-history-browser-test-controls")
    }

    pub(in crate::app) fn begin_frame(ui: &egui::Ui) {
        clear_frame(ui.ctx());
    }

    pub(in crate::app) fn clear_frame(ctx: &egui::Context) {
        ctx.data_mut(|d| d.remove::<Vec<Control>>(controls_id()));
        super::super::audio_history_compare_ui::test_support::clear(ctx);
    }

    pub(in crate::app) fn record(
        ui: &egui::Ui,
        key: &'static str,
        response: &egui::Response,
        trial: Option<&TrialId>,
        run: Option<&RunId>,
        operation: Option<&OperationId>,
    ) {
        // Query focus before data_mut takes the context write lock.
        let control = Control {
            key,
            id: response.id,
            trial: trial.cloned(),
            run: run.cloned(),
            operation: operation.cloned(),
            rect: response.rect,
            clip_rect: ui.clip_rect(),
            enabled: response.enabled(),
            focused: response.has_focus(),
        };
        ui.ctx().data_mut(|d| {
            d.get_temp_mut_or_default::<Vec<Control>>(controls_id())
                .push(control);
        });
    }

    pub(in crate::app) fn controls(ctx: &egui::Context) -> Vec<Control> {
        ctx.data(|d| d.get_temp(controls_id()).unwrap_or_default())
    }

    pub(in crate::app) struct BrowseObservation {
        pub root: Option<RootRef>,
        pub display_generation: u64,
        pub requested_serial: u64,
        pub applied_serial: Option<u64>,
        pub detail: Option<DetailKey>,
        pub outstanding: bool,
        pub starts: usize,
        pub joined_count: usize,
        pub adoptions: usize,
        pub writer_acquisitions: usize,
        pub draft_target: Option<TrialId>,
        pub draft_invalidated: bool,
    }

    pub(in crate::app) struct ConfirmationDraftObservation {
        pub trial: TrialId,
        pub date: String,
        pub time: String,
        pub offset: String,
    }

    pub(in crate::app) fn confirmation_draft(
        app: &WordApp,
    ) -> Option<ConfirmationDraftObservation> {
        let draft = app.history_jobs.browser.draft.as_ref()?;
        Some(ConfirmationDraftObservation {
            trial: draft.key.target.id.clone(),
            date: draft.date.clone(),
            time: draft.time.clone(),
            offset: draft.offset.clone(),
        })
    }

    pub(in crate::app) fn has_local_submission(app: &WordApp) -> bool {
        app.has_history_local_submission()
    }

    pub(in crate::app) fn browse(app: &WordApp) -> BrowseObservation {
        let b = &app.history_jobs.browser;
        BrowseObservation {
            root: b.root.clone(),
            display_generation: b.display_generation,
            requested_serial: b.serial,
            applied_serial: b.applied_serial,
            detail: b.detail.as_ref().map(|detail| detail.key.clone()),
            outstanding: b.outstanding(),
            starts: b.read_starts.load(std::sync::atomic::Ordering::Relaxed),
            joined_count: b.joins,
            adoptions: b.adoptions,
            writer_acquisitions: app
                .history_browse_writer_counter()
                .load(std::sync::atomic::Ordering::Relaxed),
            draft_target: b.draft.as_ref().map(|draft| draft.key.target.id.clone()),
            draft_invalidated: b.draft.as_ref().is_some_and(|draft| draft.invalidated),
        }
    }

    pub(in crate::app) struct ReaderPause {
        entered: mpsc::Receiver<()>,
        release: mpsc::Sender<()>,
    }

    impl ReaderPause {
        pub(in crate::app) fn wait_until_notified(&self, timeout: std::time::Duration) -> bool {
            self.entered.recv_timeout(timeout).is_ok()
        }
        pub(in crate::app) fn release(self) {
            let _ = self.release.send(());
        }
        // Dropping the last sender also releases the worker on assertion panic.
    }

    pub(in crate::app) fn pause_after_read_before_join(app: &mut WordApp) -> ReaderPause {
        let (entered, entered_receiver) = mpsc::channel();
        let (release, release_receiver) = mpsc::channel();
        assert!(app
            .history_jobs
            .browser
            .pause
            .replace(ReadPauseGate {
                entered,
                release: release_receiver
            })
            .is_none());
        ReaderPause {
            entered: entered_receiver,
            release,
        }
    }

    pub(in crate::app) struct ExpiredRow {
        pub root: Option<RootRef>,
        pub operation: OperationId,
        pub trial: TrialId,
        pub kind: wordweave5::audio_history::jobs::ConfirmationKind,
        pub has_approval: bool,
    }

    pub(in crate::app) fn expired_rows(app: &WordApp) -> Vec<ExpiredRow> {
        let Some(overview) = app.history_recovery_overview() else {
            return vec![];
        };
        overview
            .page
            .candidates
            .iter()
            .filter_map(|candidate| {
                let expired = overview.expired_confirmation(&candidate.operation)?;
                Some(ExpiredRow {
                    root: overview.root().cloned(),
                    operation: candidate.operation.clone(),
                    trial: expired.trial.clone(),
                    kind: expired.kind,
                    has_approval: overview.approval(&candidate.operation).is_some(),
                })
            })
            .collect()
    }
}

impl WordApp {
    pub(super) fn history_browse_blocks_playback(&self) -> bool {
        self.history_jobs.browser.outstanding()
    }

    pub(super) fn open_audio_history(&mut self) {
        let root = self.progress.audio_history.clone();
        let browser = &mut self.history_jobs.browser;
        browser.open = true;
        let changed = browser.root != root;
        let result = if changed {
            browser.root_changed(root)
        } else {
            browser.queue_view()
        };
        if changed {
            self.invalidate_history_playback_display();
        }
        self.finish_history_browse_transition(result);
    }

    pub(super) fn close_audio_history_browser(&mut self) {
        let browser = &mut self.history_jobs.browser;
        browser.open = false;
        browser.pending = None;
        let result = browser.invalidate_display();
        self.invalidate_history_playback_display();
        self.finish_history_browse_transition(result);
    }

    pub(super) fn poll_history_browse(&mut self) {
        if self.history_jobs.browser.generation_exhausted() {
            self.history_jobs.browser.cancel_reader();
        }
        let root = self.progress.audio_history.clone();
        if !self.history_jobs.browser.open
            && !self.history_jobs.browser.outstanding()
            && self.history_jobs.browser.view.is_none()
            && self.history_jobs.browser.draft.is_none()
        {
            self.history_jobs.browser.root.clone_from(&root);
        } else if self.history_jobs.browser.root != root {
            let open = self.history_jobs.browser.open;
            let result = self.history_jobs.browser.root_changed(root);
            if open {
                self.invalidate_history_playback_display();
            }
            self.finish_history_browse_transition(result);
        }

        if self
            .history_jobs
            .browser
            .reader
            .as_ref()
            .is_some_and(|read| read.handle.is_finished())
        {
            let browser = &mut self.history_jobs.browser;
            let read = browser
                .reader
                .take()
                .expect("finished reader remains owned");
            let joined = read.handle.join();
            #[cfg(test)]
            {
                browser.joins += 1;
            }
            let had_detail = browser.detail.is_some();
            let result = match (joined, read.result.try_recv()) {
                (Ok(()), Ok(reply)) => {
                    if browser.open
                        && read.stamp == browser.current_stamp()
                        && !read
                            .control
                            .save_flag()
                            .load(std::sync::atomic::Ordering::Acquire)
                    {
                        match reply {
                            Some(reply) => browser.apply_reply(reply, read.stamp.serial),
                            None => Err("History reader stopped without a cancellation request"),
                        }
                    } else {
                        Ok(())
                    }
                }
                _ => Err("History reader completion could not be collected"),
            };
            if had_detail && browser.detail.is_none() {
                self.invalidate_history_playback_display();
            }
            self.finish_history_browse_transition(result);
        }

        if self.history_jobs.browser.outstanding()
            || !self.history_jobs.browser.wants_read()
            || self.history_playback.busy()
        {
            return;
        }
        match self.history_browse_admission() {
            Ok(true) => self.spawn_history_reader(),
            Ok(false) => {}
            Err(reason) => {
                self.history_jobs.browser.pending = None;
                self.finish_history_browse_transition(Err(reason));
            }
        }
    }

    fn spawn_history_reader(&mut self) {
        if !self.register_history_browse_transition() {
            return;
        }
        let browser = &mut self.history_jobs.browser;
        let Some(request) = browser.pending.take() else {
            return;
        };
        let worker = self.storage.as_ref().map(HistoryWorker::for_store);
        let Some(Ok(worker)) = worker else {
            browser.notice = Some("音読履歴の読取りを開始できませんでした。".into());
            return;
        };
        let stamp = browser.current_stamp();
        let control = JobControl::new(stamp.serial, 0);
        let cancelled = control.clone();
        let (permit, start) = mpsc::channel::<()>();
        let (report, result) = mpsc::channel();
        #[cfg(test)]
        let starts = browser.read_starts.clone();
        #[cfg(test)]
        let pause = browser.pause.take();
        #[cfg(all(test, debug_assertions))]
        let writer_count = self.history_browse_writer_counter();
        let handle = thread::Builder::new()
            .name("history-browser".into())
            .spawn(move || {
                if start.recv().is_err() {
                    return;
                }
                #[cfg(test)]
                starts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                #[cfg(all(test, debug_assertions))]
                let _scope = wordweave5::audio_history::jobs::debug_worker::observe(move |event| {
                    if matches!(
                        event,
                        wordweave5::audio_history::jobs::debug_worker::Event::WriterHeld
                    ) {
                        writer_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    false
                });
                let reply = if cancelled
                    .save_flag()
                    .load(std::sync::atomic::Ordering::Acquire)
                {
                    None
                } else {
                    Some(match request {
                        Request::View(query, offset) => Reply::View(
                            worker.history_view(&query),
                            query.period.map(|period| (period, offset)),
                        ),
                        Request::Detail(key) => Reply::Detail(worker.history_detail(&key)),
                    })
                };
                let _ = report.send(reply);
                #[cfg(test)]
                if let Some(pause) = pause {
                    let _ = pause.entered.send(());
                    let _ = pause.release.recv();
                }
            });
        match handle {
            Ok(handle) => {
                self.history_jobs.browser.reader = Some(Reader {
                    stamp,
                    control,
                    handle,
                    result,
                });
                if permit.send(()).is_err() {
                    self.finish_history_browse_transition(Err(
                        "History reader start permit was lost",
                    ));
                }
            }
            Err(_) => {
                self.history_jobs.browser.notice =
                    Some("音読履歴の読取りを開始できませんでした。".into());
                self.finish_history_browse_transition(Ok(()));
            }
        }
    }
}

#[derive(Default)]
struct PeriodInput {
    start: String,
    end: String,
    offset: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ConfirmationDraft {
    key: DetailKey,
    date: String,
    time: String,
    offset: String,
    speaker_checked: Option<RecordedAt>,
    time_checked: Option<(RecordedAt, RecordedAt)>,
    invalidated: bool,
}

impl ConfirmationDraft {
    pub(super) fn trial_id(&self) -> &TrialId {
        &self.key.target.id
    }

    pub(super) fn performed_at(&self) -> Option<RecordedAt> {
        self.time_checked.map(|(performed_at, _)| performed_at)
    }

    fn new(key: DetailKey) -> Self {
        Self {
            key,
            date: String::new(),
            time: String::new(),
            offset: String::new(),
            speaker_checked: None,
            time_checked: None,
            invalidated: false,
        }
    }

    fn invalidate(&mut self) {
        self.speaker_checked = None;
        self.time_checked = None;
        self.invalidated = true;
    }
}

#[derive(Clone)]
enum FocusTarget {
    PracticeConfirmation,
    ExampleConfirmation,
    Comparison(DetailKey),
}

pub(super) enum ConfirmationCommand {
    Practice {
        performed_at: RecordedAt,
        speaker_checked: RecordedAt,
        time_checked: RecordedAt,
    },
    Match {
        heard: HeardOriginalTarget,
        confirmed_at: RecordedAt,
    },
}

#[derive(Clone, Copy)]
pub(super) enum SavedTrialAction {
    Reanalyze,
    PrepareAdvice,
}

pub(super) fn verified_saved(
    worker: &HistoryWorker,
    key: &DetailKey,
) -> Result<SavedTrial, HistoryError> {
    let saved = worker.load_saved(&key.target.id)?;
    if saved.root() != &key.root || saved.target() != &key.target {
        return Err(HistoryError {
            kind: HistoryErrorKind::Conflict,
        });
    }
    Ok(saved)
}

fn history_error(kind: HistoryErrorKind) -> &'static str {
    match kind {
        HistoryErrorKind::MissingObject => "保存された記録の一部が見つかりません。",
        HistoryErrorKind::Conflict => "保存済みの版が変わりました。対象を確認し直してください。",
        HistoryErrorKind::LimitExceeded => "読取りの上限に達しました。",
        HistoryErrorKind::Busy => "同じ試行の処理または保存を先に確認してください。",
        _ => "音読履歴を読み取れませんでした。",
    }
}

pub(super) enum Action {
    Open(TrialId),
    OpenComparison(ViewStamp, DetailKey),
    Analysis(TrialId, Option<RunId>),
    Advice(ViewStamp, DetailKey, RunId),
    Reflection(usize),
    Period(Option<HistoryPeriod>, i16),
    Baseline(TrialId),
    Current(TrialId),
    Play(DetailKey),
    Stop,
    Practice(DetailKey),
    Match(DetailKey),
    SavedAction(DetailKey, SavedTrialAction),
    ReuseGoal(ViewStamp, DetailKey),
    ReplaceGoal,
    CancelGoalReplacement,
}

struct GoalReplacement {
    stamp: ViewStamp,
    key: DetailKey,
    before: String,
    after: String,
    reveal: bool,
}

struct DetailActions {
    can_write: bool,
    can_prepare: bool,
    heard: bool,
    practice_trial: Option<TrialId>,
    stamp: ViewStamp,
}

impl WordApp {
    pub(super) fn draw_audio_history_browser(
        &mut self,
        ui: &mut egui::Ui,
        can_write: bool,
    ) -> Option<Action> {
        if self.history_jobs.browser.root != self.progress.audio_history {
            ui.label("更新した履歴を読み取っています。");
            return None;
        }
        let key = self.history_jobs.browser.detail_key.as_ref();
        let practice_trial = self.pending_practice_trial().cloned();
        let heard = key.is_some_and(|key| self.history_heard_original_for_display(key).is_some());
        if let Some(reason) = key.and_then(|key| self.history_playback_issue_for_display(key)) {
            ui.strong(reason);
        }
        let stamp = self.history_jobs.browser.current_stamp();
        let can_prepare = can_write && !self.history_jobs.browser.read_pending();
        draw_browser(
            &mut self.history_jobs.browser,
            ui,
            DetailActions {
                can_write,
                can_prepare,
                heard,
                practice_trial,
                stamp,
            },
            self.history_playback.busy(),
        )
    }

    pub(super) fn apply_audio_history_action(&mut self, action: Action) {
        if let Err(notice) = self.do_audio_history_action(action) {
            self.history_jobs.browser.notice = Some(notice);
        }
        if self.history_jobs.browser.generation_exhausted() {
            self.finish_history_browse_transition(Err("History browse generation exhausted"));
        }
    }

    fn do_audio_history_action(&mut self, action: Action) -> Result<(), String> {
        match action {
            Action::ReuseGoal(stamp, key) => {
                let after = self.checked_reusable_goal(&stamp, &key)?.to_owned();
                let before = self.history_jobs.goal();
                if !before.is_empty() && before != after {
                    self.history_jobs.browser.goal_replacement = Some(GoalReplacement {
                        stamp,
                        key,
                        before: before.to_owned(),
                        after,
                        reveal: true,
                    });
                    Ok(())
                } else {
                    self.use_history_goal(after)
                }
            }
            Action::ReplaceGoal => {
                let replacement = self
                    .history_jobs
                    .browser
                    .goal_replacement
                    .take()
                    .ok_or_else(|| history_error(HistoryErrorKind::Conflict).to_owned())?;
                if self.history_jobs.goal() != replacement.before
                    || self.checked_reusable_goal(&replacement.stamp, &replacement.key)?
                        != replacement.after
                {
                    return Err(history_error(HistoryErrorKind::Conflict).into());
                }
                self.use_history_goal(replacement.after)
            }
            Action::CancelGoalReplacement => {
                self.history_jobs.browser.goal_replacement = None;
                Ok(())
            }
            Action::Play(key) => {
                if self.progress.audio_history.as_ref() != Some(&key.root) {
                    return Err(history_error(HistoryErrorKind::Conflict).into());
                }
                self.request_history_playback(&key)
            }
            Action::Stop => {
                self.cancel_history_playback();
                Ok(())
            }
            Action::SavedAction(key, action) => {
                let stamp = self.history_jobs.browser.current_stamp();
                if !self.history_jobs.browser.accepts(&stamp, &key) {
                    return Err(history_error(HistoryErrorKind::Conflict).into());
                }
                self.start_history_browse_action(stamp, key, action)
            }
            Action::Practice(key) => {
                let browser = &self.history_jobs.browser;
                let draft = browser
                    .draft
                    .as_ref()
                    .filter(|d| !d.invalidated && d.key == key)
                    .ok_or("本人と練習日時を確認し直してください。")?;
                let speaker_checked = draft.speaker_checked.ok_or("本人を確認してください。")?;
                let (performed_at, time_checked) =
                    draft.time_checked.ok_or("練習日時を確認してください。")?;
                self.start_history_confirmation(
                    key,
                    ConfirmationCommand::Practice {
                        performed_at,
                        speaker_checked,
                        time_checked,
                    },
                )
            }
            Action::Match(key) => {
                let heard = self
                    .history_heard_original_for(&key)
                    .cloned()
                    .ok_or("固定された原音を聴き返してください。")?;
                self.start_history_confirmation(
                    key,
                    ConfirmationCommand::Match {
                        heard,
                        confirmed_at: super::history_jobs::history_confirmation_time(),
                    },
                )
            }
            Action::Open(trial) => self.open_audio_history_trial(trial),
            Action::OpenComparison(stamp, key) => {
                let b = &self.history_jobs.browser;
                if !b.open
                    || b.current_stamp() != stamp
                    || b.comparison_view().is_none()
                    || b.key_for(&key.target.id).as_ref() != Some(&key)
                    || self.progress.audio_history.as_ref() != Some(&key.root)
                {
                    return Err(history_error(HistoryErrorKind::Conflict).into());
                }
                self.open_audio_history_trial(key.target.id)?;
                let b = &mut self.history_jobs.browser;
                b.focus = b.detail_key.clone().map(FocusTarget::Comparison);
                Ok(())
            }
            Action::Analysis(id, run) => {
                self.close_unclaimed_history_advice_for_browse();
                self.invalidate_history_playback_display();
                let b = &mut self.history_jobs.browser;
                b.invalidate_display()?;
                b.query.selected.insert(id, run.clone());
                b.analysis = run;
                b.queue_view()?;
                self.finish_history_browse_transition(Ok(()));
                Ok(())
            }
            Action::Advice(stamp, key, run) => {
                let b = &self.history_jobs.browser;
                if self.progress.audio_history.as_ref() != Some(&key.root)
                    || !b.accepts(&stamp, &key)
                    || b.wanted.as_ref() != Some(&key.target.id)
                    || b.detail.as_ref().is_none_or(|detail| detail.key != key)
                    || b.view.as_ref().is_none_or(|view| {
                        view.rows.get(&key.target.id).is_none_or(|row| {
                            row.target != key.target || !row.advice_runs.contains(&run)
                        })
                    })
                {
                    return Err(history_error(HistoryErrorKind::Conflict).into());
                }
                self.close_unclaimed_history_advice_for_browse();
                self.invalidate_history_playback_display();
                let b = &mut self.history_jobs.browser;
                b.invalidate_display()?;
                b.advice = Some(run);
                b.queue_detail()?;
                self.finish_history_browse_transition(Ok(()));
                Ok(())
            }
            Action::Reflection(index) => {
                self.invalidate_history_playback_display();
                let b = &mut self.history_jobs.browser;
                b.invalidate_display()?;
                b.reflection = Some(index);
                b.queue_detail()?;
                self.finish_history_browse_transition(Ok(()));
                Ok(())
            }
            Action::Period(period, offset_minutes) => {
                self.history_jobs.browser.query.period = period;
                self.history_jobs.browser.requested_offset_minutes = offset_minutes;
                self.history_jobs.browser.page = 0;
                self.history_jobs.browser.queue_view()?;
                self.finish_history_browse_transition(Ok(()));
                Ok(())
            }
            Action::Baseline(id) => {
                let b = &mut self.history_jobs.browser;
                let row = b
                    .view
                    .as_ref()
                    .and_then(|view| view.rows.get(&id))
                    .ok_or("比較する試行が見つかりません。")?;
                let cohort = row
                    .cohort
                    .clone()
                    .ok_or("同じ条件で比較できる解析版を選んでください。")?;
                let run = row
                    .summary
                    .selected_run
                    .clone()
                    .ok_or("解析版を選んでください。")?;
                b.query.baseline = Some(ComparisonBasis {
                    trial: id,
                    run,
                    cohort,
                });
                b.queue_view()?;
                self.finish_history_browse_transition(Ok(()));
                Ok(())
            }
            Action::Current(id) => {
                let b = &mut self.history_jobs.browser;
                b.query.current = Some(id);
                b.queue_view()?;
                self.finish_history_browse_transition(Ok(()));
                Ok(())
            }
        }
    }

    pub(super) fn open_audio_history_trial(&mut self, trial: TrialId) -> Result<(), String> {
        self.close_unclaimed_history_advice_for_browse();
        self.invalidate_history_playback_display();
        let b = &mut self.history_jobs.browser;
        b.invalidate_display()?;
        b.analysis = b
            .view
            .as_ref()
            .and_then(|view| view.selected.get(&trial))
            .cloned()
            .flatten();
        b.advice = b
            .view
            .as_ref()
            .and_then(|view| view.rows.get(&trial))
            .and_then(|row| (row.advice_runs.len() == 1).then(|| row.advice_runs[0].clone()));
        b.reflection = None;
        b.wanted = Some(trial);
        b.show_wanted_in_list();
        b.queue_detail()?;
        self.finish_history_browse_transition(Ok(()));
        Ok(())
    }

    fn checked_reusable_goal(&self, stamp: &ViewStamp, key: &DetailKey) -> Result<&str, String> {
        self.local_input_permission()?;
        if self.progress.audio_history.as_ref() != Some(&key.root) {
            return Err(history_error(HistoryErrorKind::Conflict).into());
        }
        self.history_jobs
            .browser
            .reusable_goal(stamp, key)
            .ok_or_else(|| history_error(HistoryErrorKind::Conflict).into())
    }

    fn use_history_goal(&mut self, text: String) -> Result<(), String> {
        self.history_jobs.set_goal(text)?;
        self.history_jobs.browser.goal_replacement = None;
        self.history_jobs.browser.notice = Some("今回の音読準備に目標を設定しました。".into());
        Ok(())
    }
}

fn draw_browser(
    browser: &mut Browser,
    ui: &mut egui::Ui,
    eligibility: DetailActions,
    playing: bool,
) -> Option<Action> {
    if let Some(notice) = &browser.notice {
        ui.strong(notice);
    }
    if browser.outstanding() || browser.pending.is_some() {
        ui.label("音読履歴を読み取っています。");
    }
    let mut action = period_editor(
        ui,
        &mut browser.period_input,
        browser.applied_period.map(|(_, offset)| offset),
        &mut browser.notice,
    );
    if let Some(replacement) = &mut browser.goal_replacement {
        let heading = ui.strong("今回の音読の未保存目標を置き換えますか？");
        if std::mem::take(&mut replacement.reveal) {
            heading.scroll_to_me_animation(
                Some(egui::Align::Min),
                egui::style::ScrollAnimation::none(),
            );
        }
        ui.label("現在の未保存目標");
        ui.add(
            egui::Label::new(replacement.before.as_str())
                .wrap()
                .selectable(true),
        );
        ui.label("保存済みの目標");
        ui.add(
            egui::Label::new(replacement.after.as_str())
                .wrap()
                .selectable(true),
        );
        ui.label("置換した目標は今回の音読準備で使用します。");
        ui.horizontal_wrapped(|ui| {
            let id = Some(&replacement.key.target.id);
            if button(
                ui,
                "history-goal-replace",
                "目標を置き換える",
                eligibility.can_prepare,
                id,
                None,
            ) {
                action = Some(Action::ReplaceGoal);
            }
            if button(ui, "history-goal-cancel", "取り消す", true, id, None) {
                action = Some(Action::CancelGoalReplacement);
            }
        });
    }
    if let Some(view) = &browser.view {
        if view.session_budget_exhausted {
            ui.strong("読取りの上限に達しました。確認できた分を表示しています。");
        }
        if view.unavailable_trial_count > 0 {
            ui.strong(format!(
                "読取不能・未読の試行　{}件（全期間）",
                view.unavailable_trial_count
            ));
        }
        if view.baseline_issue.is_some() || view.current_unavailable {
            ui.label("比較条件が変わりました。比較の基準または今回を選び直してください。");
        }
        show_comparison_roles(browser, view, ui, playing, &mut action);
        let jump_to_comparison = button(
            ui,
            "history-compare-jump",
            "数値の変化へ",
            !browser.view_needs_refresh,
            None,
            None,
        );
        if ui.available_width() >= 860.0 {
            ui.columns(2, |cols| {
                show_trial_list(
                    view,
                    &mut browser.reference_tab,
                    &mut browser.page,
                    browser.wanted.as_ref(),
                    &mut cols[0],
                    &mut action,
                );
                if browser.wanted.is_none() {
                    cols[1].strong("試行の詳細");
                    cols[1].label("左の日時を選ぶと、保存時の英文や解析結果を表示します。");
                }
                show_detail(
                    browser.detail.as_ref(),
                    &mut browser.draft,
                    &mut browser.focus,
                    view,
                    &eligibility,
                    &mut cols[1],
                    &mut action,
                );
            });
        } else {
            show_trial_list(
                view,
                &mut browser.reference_tab,
                &mut browser.page,
                browser.wanted.as_ref(),
                ui,
                &mut action,
            );
            if browser.detail.is_some() {
                ui.separator();
            }
            show_detail(
                browser.detail.as_ref(),
                &mut browser.draft,
                &mut browser.focus,
                view,
                &eligibility,
                ui,
                &mut action,
            );
        }
        if let Some((view, detail)) = browser.comparison_view() {
            if jump_to_comparison {
                let anchor =
                    egui::Rect::from_min_size(ui.next_widget_position(), egui::Vec2::splat(1.0));
                ui.scroll_to_rect_animation(
                    anchor,
                    Some(egui::Align::Min),
                    egui::style::ScrollAnimation::none(),
                );
            }
            let offset = browser.applied_period.map_or(0, |(_, offset)| offset);
            if let Some(Action::Open(trial)) =
                super::audio_history_compare_ui::draw_comparison(ui, view, detail, offset)
            {
                action = browser.comparison_open(&trial);
            }
        }
    }
    action
}

fn period_editor(
    ui: &mut egui::Ui,
    input: &mut PeriodInput,
    offset: Option<i16>,
    notice: &mut Option<String>,
) -> Option<Action> {
    let mut action = None;
    let _period_section = super::controls::CollapsingHeader::new("期間").show(ui, |ui| {
        if let Some(offset) = offset {
            let sign = if offset < 0 { '-' } else { '+' };
            let minutes = offset.unsigned_abs();
            ui.label(format!(
                "適用中のUTC時差　{sign}{:02}:{:02}",
                minutes / 60,
                minutes % 60
            ));
        } else {
            ui.label("全期間");
        }
        for (name, label, text, hint) in [
            (
                "history-period-start",
                "開始日",
                &mut input.start,
                "YYYY-MM-DD",
            ),
            ("history-period-end", "終了日", &mut input.end, "YYYY-MM-DD"),
            (
                "history-period-offset",
                "共通のUTC時差",
                &mut input.offset,
                "+00:00",
            ),
        ] {
            text_field(ui, name, label, text, hint);
        }
        if button(ui, "history-period-apply", "期間を適用", true, None, None) {
            match parse_period(input) {
                Ok((period, offset)) => {
                    *notice = None;
                    action = Some(Action::Period(Some(period), offset));
                }
                Err(err) => {
                    *notice = Some(date_error(err).into());
                }
            }
        }
        if button(
            ui,
            "history-period-reset",
            "全期間に戻す",
            offset.is_some(),
            None,
            None,
        ) {
            *notice = None;
            action = Some(Action::Period(None, 0));
        }
    });
    #[cfg(test)]
    test_support::record(
        ui,
        "history-period-fold",
        &_period_section.header_response,
        None,
        None,
        None,
    );
    action
}

fn parse_date(input: &str) -> Result<CalendarDate, HistoryDateError> {
    let date = NaiveDate::parse_from_str(input.trim(), "%Y-%m-%d")
        .map_err(|_| HistoryDateError::InvalidDate)?;
    Ok(CalendarDate {
        year: date.year(),
        month: date.month(),
        day: date.day(),
    })
}

fn parse_offset(input: &str) -> Result<i16, HistoryDateError> {
    let bytes = input.trim().as_bytes();
    let [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] = bytes else {
        return Err(HistoryDateError::InvalidOffset);
    };
    if ![h1, h2, m1, m2].into_iter().all(u8::is_ascii_digit) {
        return Err(HistoryDateError::InvalidOffset);
    }
    let hour = (h1 - b'0') * 10 + (h2 - b'0');
    let minute = (m1 - b'0') * 10 + (m2 - b'0');
    if hour >= 24 || minute >= 60 {
        return Err(HistoryDateError::InvalidOffset);
    }
    let minutes = i16::from(hour) * 60 + i16::from(minute);
    Ok(if *sign == b'-' { -minutes } else { minutes })
}

fn parse_period(input: &PeriodInput) -> Result<(HistoryPeriod, i16), HistoryDateError> {
    let offset = parse_offset(if input.offset.trim().is_empty() {
        "+00:00"
    } else {
        &input.offset
    })?;
    let period =
        HistoryPeriod::from_dates(parse_date(&input.start)?, parse_date(&input.end)?, offset)?;
    Ok((period, offset))
}

fn date_error(error: HistoryDateError) -> &'static str {
    match error {
        HistoryDateError::InvalidDate => "実在する日付を入力してください。",
        HistoryDateError::InvalidTime => "練習の時刻を時・分・秒で入力してください。",
        HistoryDateError::InvalidOffset => "UTC時差を +09:00 のように入力してください。",
        HistoryDateError::ReversedDates => "終了日は開始日以降の日付を入力してください。",
        HistoryDateError::OutOfRange => "保存できる日時の範囲を超えています。",
    }
}

fn show_comparison_roles(
    browser: &Browser,
    view: &HistoryViewModel,
    ui: &mut egui::Ui,
    playing: bool,
    action: &mut Option<Action>,
) {
    if let Some(basis) = &view.baseline {
        ui.label(format!(
            "比較の基準　試行 {}、解析版 {}",
            basis.trial.as_str(),
            basis.run.as_str()
        ));
    }
    ui.horizontal_wrapped(|ui| {
        for (play_id, open_id, role, chosen, outside) in [
            (
                "history-play-first",
                "history-open-first",
                "初回",
                &view.selection.first,
                &view.outside_period.first,
            ),
            (
                "history-play-previous",
                "history-open-previous",
                "前回",
                &view.selection.previous,
                &view.outside_period.previous,
            ),
            (
                "history-play-current",
                "history-open-current",
                "今回",
                &view.selection.current,
                &view.outside_period.current,
            ),
        ] {
            let row = chosen.as_ref().and_then(|id| view.rows.get(id));
            let key = chosen.as_ref().and_then(|id| browser.key_for(id));
            let label = if outside.is_some() {
                format!("{role}を再生（期間外）")
            } else if row.is_none() {
                format!("{role}なし")
            } else if row.is_some_and(|row| !row.original_available) {
                format!("{role}の原音を確認できません")
            } else {
                format!("{role}を再生")
            };
            if button(
                ui,
                play_id,
                &label,
                !browser.view_needs_refresh
                    && key.is_some()
                    && row.is_some_and(|r| r.original_available),
                None,
                None,
            ) {
                *action = key.map(Action::Play);
            }
            if let Some(outside) = outside {
                let outside_key = browser.key_for(outside);
                if let Some(at) = view
                    .rows
                    .get(outside)
                    .and_then(|row| row.summary.performed_at)
                {
                    let at = RecordedAt {
                        offset_minutes: browser.applied_period.map_or(0, |(_, offset)| offset),
                        ..at
                    };
                    ui.label(format!("{role}　{}（期間外）", format_at(at)));
                }
                if button(
                    ui,
                    open_id,
                    &format!("{role}の試行を開く"),
                    !browser.view_needs_refresh && outside_key.is_some(),
                    Some(outside),
                    outside_key.as_ref().and_then(|key| key.analysis.as_ref()),
                ) {
                    *action = browser.comparison_open(outside);
                }
            }
        }
        if button(ui, "history-play-stop", "再生を停止", playing, None, None) {
            *action = Some(Action::Stop);
        }
    });
    if view.selection.first.is_some() && view.selection.first == view.selection.current {
        ui.label("初回と今回は同じ試行です。");
    } else if view.selection.first.is_some() && view.selection.first == view.selection.previous {
        ui.label("初回と前回は同じ試行です。");
    }
}
