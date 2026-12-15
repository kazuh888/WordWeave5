//! Confirmation and the most recent saved version for the selected trial.
//! A display selection never reassigns ownership of a running evaluation.
use super::*;

impl HistoryJobs {
    pub(in crate::app) fn confirming_advice(&self) -> bool {
        self.advice.confirming()
    }

    pub(super) fn confirmation_ui(&self, ui: &mut egui::Ui) -> Option<Action> {
        let consent = self.advice.prepared.borrow();
        let prepared = consent.as_ref()?;
        let p = prepared.preview()?;
        let saved = prepared.saved();
        // egui 0.31 can run several layout passes for a single input frame.
        let frame = ui
            .ctx()
            .cumulative_pass_nr()
            .saturating_sub(ui.ctx().output(|out| out.num_completed_passes as u64));
        let shown = self.local.confirmation_frame.get();
        let eligible = shown.is_some_and(|(id, first)| id == p.id && first < frame);
        if !eligible {
            self.local.confirmation_frame.set(Some((p.id, frame)));
            ui.scroll_to_cursor_animation(
                Some(egui::Align::Min),
                egui::style::ScrollAnimation::none(),
            );
            ui.ctx().request_repaint();
        }
        let mut action = None;
        ui.push_id((self.id, self.epoch), |ui| {
            ui.strong("Qwenの送信前の確認");
            ui.label(format!("試行　{}", saved.trial_id().as_str()));
            ui.label(format!("保存済みの原音　{}・{}・{:.2}秒", p.audio_label,
                p.audio_format.to_ascii_uppercase(), p.audio_info.duration_seconds));
            ui.label(format!("{} Hz・{}チャンネル・{} bytes",
                p.audio_info.sample_rate, p.audio_info.channels, p.audio_info.byte_len));
            if !saved.trial().input.audio.warnings.is_empty() {
                ui.strong("途中までの録音です。");
            }
            if button(ui, "history-advice-play", "送信する音声を再生", true) {
                action = Some(Action::AdvicePlay(p.id));
            }
            if self.local.advice_playback.is_some() && button(ui, "history-advice-stop", "再生を停止", true) {
                action = Some(Action::AdviceStop);
            }
            ui.strong("送信する英文");
            ui.add(egui::Label::new(p.reference.as_str()).wrap().selectable(true));
            ui.label(p.purpose);
            ui.label(p.recipient);
            ui.label(format!("指定モデル　{}\n指定の推論強度　{}", p.requested_model, p.requested_effort));
            ui.label("確認や再生だけでは送信しません。送信後に取り消しても、処理や課金が続く場合があります。");
            if let Some(message) = &self.local.notice {
                ui.strong(message);
            }
            if button(ui, "history-advice-send", "今回の音声と英文を送信", eligible)
                && eligible && action.is_none() {
                action = Some(Action::AdviceSend(p.id));
            }
            // Consume the inner confirmation's Escape before Modal::should_close
            // handles the outer reading dialog and retires its raw recording.
            let escape = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            if button(ui, "history-advice-cancel", "送信確認を取り消す", true) || escape {
                action = Some(Action::AdviceCancel);
            }
        });
        action
    }

    pub(super) fn advice_summary(
        &self,
        ui: &mut egui::Ui,
        saved: &SavedTrial,
        ready: bool,
        action: &mut Option<Action>,
    ) {
        ui.separator();
        ui.strong("保存済みの試行のQwen評価");
        ui.label(format!("試行　{}", saved.trial_id().as_str()));
        if let Some((trial, run)) = &self.last_advice {
            if trial != saved.trial_id() {
                ui.label(format!(
                    "直近の評価の保存先　試行 {}・実行 {}",
                    trial.as_str(),
                    run.as_str()
                ));
            }
        }
        match saved.advice_view() {
            Ok(Some(view)) if view.run.state == AdviceRunState::Sending => {
                // A live job or retained terminal already has more precise
                // status than its last durable in-flight marker.
                let current = self.target();
                if current.trial.as_ref() != Some(&view.run.trial)
                    || current.run.as_ref() != Some(&view.run.id)
                {
                    ui.strong("未確定のQwen評価");
                    show_result(ui, &view.run, None);
                    ui.label("「中断（未確定）の実行を確認」で保存候補を確認してください。");
                }
                return;
            }
            Ok(Some(view)) => {
                ui.label("保存済みのQwen評価");
                show_result(ui, &view.run, view.result.as_ref());
            }
            Ok(None) if saved.trial().advice.len() > 1 => {
                ui.label(format!(
                    "保存済みのQwen評価は{}件です。表示する版は未選択です。",
                    saved.trial().advice.len()
                ));
            }
            Ok(None) => {}
            Err(error) => {
                ui.strong("保存済みのQwen評価を確認できません。");
                ui.label(explain(error.kind));
            }
        }
        if self.pending.is_none() && self.active.is_none() && self.review.is_none() {
            let label = if saved.trial().advice.is_empty() {
                "Qwenの送信内容を確認"
            } else {
                "もう一度Qwenの送信内容を確認"
            };
            ui.label("保存済みの原音と英文を確認した後、今回の送信を選べます。");
            ui.push_id((saved.trial_id().as_str(), self.epoch), |ui| {
                if button(ui, "history-advice-prepare", label, ready) {
                    *action = Some(Action::AdvicePrepare);
                }
            });
        }
    }
}

pub(super) fn show_result(ui: &mut egui::Ui, run: &AdviceRun, result: Option<&AdviceResult>) {
    ui.label(format!("実行　{}", run.id.as_str()));
    if run.state == AdviceRunState::Sending {
        ui.strong("送信・結果不明。自動で再送信しません。");
        return;
    }
    if run.state == AdviceRunState::Interrupted {
        ui.strong("中断を確定しました。");
    }
    ui.label(match run.send {
        SendCertainty::NotSent => "未送信",
        SendCertainty::MayHaveBeenSent => "送信された可能性があります。自動で再送信しません。",
        SendCertainty::ResponseReceived => "応答を受信しました。",
    });
    if let Some(result) = result {
        ui.strong(match result.assessment {
            AdviceAssessment::Assessed => "評価済み",
            AdviceAssessment::ReferenceMismatch => "参照英文と不一致",
            AdviceAssessment::Unassessable => "評価不能",
        });
        ui.label(result.summary.as_str());
        if let Some(reason) = &result.unassessable_reason {
            ui.label(reason.as_str());
        }
        if let Some(heard) = &result.heard_text {
            ui.label(format!("Qwenが聞き取った内容　{heard}"));
        }
        for text in &result.strengths {
            ui.label(format!("良い点　{text}"));
        }
        for item in &result.improvements {
            ui.label(format!(
                "「{}」\n{}\n練習方法　{}",
                item.reference_excerpt, item.observation, item.practice
            ));
        }
        ui.label(format!(
            "指定モデル　{}\n指定の推論強度　{}\n返却モデル　{}\n返却された推論強度　{}",
            result.requested_model,
            result.requested_effort,
            result.actual_model.as_deref().unwrap_or("未取得"),
            result.actual_effort.as_deref().unwrap_or("未取得")
        ));
    } else if let Some(failure) = &run.failure {
        let code = serde_json::from_value(serde_json::Value::String(failure.code.clone())).ok();
        let disposition = if run.send == SendCertainty::NotSent {
            qwen_audio::SendDisposition::NotSent
        } else {
            qwen_audio::SendDisposition::MayHaveBeenSent
        };
        ui.label(
            code.map(|code| qwen_audio::SafeError::new(code, disposition).message())
                .unwrap_or("評価を完了できませんでした。"),
        );
    }
}

impl WordApp {
    pub(in crate::app) fn select_saved_advice(&mut self, saved: SavedTrial) {
        let changed = self
            .history_jobs
            .saved
            .as_ref()
            .is_none_or(|old| old.target() != saved.target());
        if changed {
            self.hide_unclaimed_advice();
            self.history_jobs.local.summary = None;
            self.history_jobs.saved = Some(saved);
            self.history_jobs.advance();
        }
    }

    pub(in crate::app) fn hide_unclaimed_advice(&mut self) {
        let _ = self.stop_advice_preview();
        if self.history_jobs.confirming_advice()
            || self
                .history_jobs
                .active
                .as_ref()
                .is_some_and(|a| a.phase == Phase::AdvicePrepare)
        {
            self.history_jobs.hide();
        }
    }

    pub(in crate::app) fn close_history_detail(&mut self) {
        self.hide_unclaimed_advice();
        self.history_jobs.local.detail = false;
    }

    pub(super) fn stop_advice_preview(&mut self) -> Result<(), String> {
        if self.history_jobs.local.advice_playback.is_some() {
            if !self.stop_speech() {
                return Err("原音の再生を停止できませんでした。".into());
            }
            self.history_jobs.local.advice_playback = None;
        }
        Ok(())
    }

    pub(super) fn play_advice_preview(&mut self, id: PreparedId) -> Result<(), String> {
        self.allow_history_action(false, true)?;
        let audio = {
            let j = &self.history_jobs;
            let shown = j.saved.as_ref().ok_or(STALE)?;
            let consent = j.advice.prepared.borrow();
            consent
                .as_ref()
                .filter(|p| {
                    p.preview().is_some_and(|preview| preview.id == id)
                        && p.saved().target() == shown.target()
                        && p.saved().trial().input == shown.trial().input
                })
                .and_then(PreparedAdvice::audio)
                .cloned()
                .ok_or(STALE)?
        };
        self.check_speech_start()?;
        if self
            .qwen_dialog
            .as_ref()
            .is_some_and(|dialog| !dialog.local_ready())
            || !self.stop_speech()
        {
            return Err("録音や再生が終了してから、原音を再生してください。".into());
        }
        self.history_jobs.local.advice_playback = None;
        self.speaker.play_wav(audio.playback_wav(), 1.0)?;
        self.history_jobs.local.advice_playback = Some(id);
        Ok(())
    }
}
