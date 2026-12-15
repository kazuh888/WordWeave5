//! Debug-only native capture of the real app using a new, synthetic store.
use super::*;

pub(super) fn synthetic_quote_diagnostic(baseline: &wordweave5::model::Entry) -> String {
    use wordweave5::material::{ChangeReason, Mode, Quote, Request};
    let mut conversation = wordweave5::chat::Conversation::new();
    let original = format!(
        "固定原文：利用者が選択した回答です。**強調**、改行と絵文字🦊を含む。\n{}",
        "根拠を一字ずつ比較するための合成回答。".repeat(16)
    );
    conversation
        .complete(
            "長文診断用の合成質問".into(),
            original,
            wordweave5::execution::Execution::default(),
        )
        .expect("synthetic quote exchange");
    conversation.exchanges[0].for_material = true;
    let request = Request::new(
        &conversation,
        &baseline.base,
        Mode::Correct,
        Some(baseline.clone()),
    )
    .expect("synthetic quote request");
    let mut candidate = baseline.clone();
    candidate.usage = "合成会話に沿った訂正案".into();
    let reason = ChangeReason {
        path: "/usage".into(),
        reason: "合成の説明".into(),
        quotes: vec![Quote {
            exchange_index: 0,
            role: "assistant".into(),
            quote: "原文に存在しない強調抜粋".into(),
        }],
    };
    let error = request
        .build_response(&serde_json::json!({"entry":candidate,"reasons":[reason]}).to_string())
        .expect_err("synthetic quote must fail verification");
    assert!(
        error.contains("対処"),
        "fixture did not produce a user diagnostic"
    );
    error
}

// The native preview uses only a constructed conversation and the real evidence validator.
fn synthetic_structured_notice(
    baseline: &wordweave5::model::Entry,
) -> wordweave5::material::MaterialDiagnostic {
    use wordweave5::material::{MaterialFailure, Mode, Request};
    let mut conversation = wordweave5::chat::Conversation::new();
    let original = format!("# provide infrastructure\n- run the synthetic setup\n- check power safely\n実改行とliteral \\nを区別する。**強調** 🦊\n{}\n固定元発言の終端MARKER🦊",
        "合成の手順を確認する。\n".repeat(48));
    conversation
        .complete(
            "合成の確認質問".into(),
            original,
            wordweave5::execution::Execution::default(),
        )
        .expect("synthetic notice exchange");
    conversation.exchanges[0].for_material = true;
    let request = Request::new(
        &conversation,
        &baseline.base,
        Mode::Correct,
        Some(baseline.clone()),
    )
    .expect("synthetic notice request");
    let mut candidate = baseline.clone();
    candidate.usage = "合成の説明更新".into();
    let quote = format!("# provide infrastructure\n- run the synthetic setup\n- check power safely\n{}\n引用の終端MARKER🐺",
        "合成の誤引用。\n".repeat(24));
    let response = serde_json::json!({"entry":candidate,"reasons":[{"path":"/usage",
        "reason":"合成の変更理由","quotes":[{"exchange_index":0,"role":"assistant","quote":quote}]}]}).to_string();
    match request
        .build_response_detailed(&response)
        .expect_err("synthetic quote mismatch")
    {
        MaterialFailure::Evidence(detail) => detail,
        other => panic!("expected synthetic evidence, got {other:?}"),
    }
}

// U6: fixed, synthetic GFM in both evidence strings; strict quote mismatch opens comparison.
fn synthetic_gfm_notice(
    baseline: &wordweave5::model::Entry,
) -> wordweave5::material::MaterialDiagnostic {
    use wordweave5::material::{MaterialFailure, Mode, Request};
    let mut conversation = wordweave5::chat::Conversation::new();
    let original = "通常の重要と **重要**。\n\n| 番号 | 日本語 | English | コード | 補足 | 最終列 |\n| --- | --- | --- | --- | --- | --- |\n| 一 | 長い日本語の合成セルを繰り返して折返しを確認する | supercalifragilisticexpialidocious | `a\\|b` | 合成の補足説明を折り返す | 横スクロール終端① |\n| 二 | 末尾まで到達するための合成行 | synthetic ending | `tail` | 二行目の補足 | 横スクロール終端② |\n\n原文末尾GFM🦊";
    conversation
        .complete(
            "合成の表を確認する質問".into(),
            original.into(),
            wordweave5::execution::Execution::default(),
        )
        .expect("synthetic GFM exchange");
    conversation.exchanges[0].for_material = true;
    let request = Request::new(
        &conversation,
        &baseline.base,
        Mode::Correct,
        Some(baseline.clone()),
    )
    .expect("synthetic GFM request");
    let mut candidate = baseline.clone();
    candidate.usage = "GFMの合成訂正案".into();
    let quote = original.replace("原文末尾GFM🦊", "誤引用末尾GFM🐺");
    let response = serde_json::json!({"entry":candidate,"reasons":[{"path":"/usage",
        "reason":"合成の変更理由","quotes":[{"exchange_index":0,"role":"assistant","quote":quote}]}]}).to_string();
    match request
        .build_response_detailed(&response)
        .expect_err("synthetic GFM quote mismatch")
    {
        MaterialFailure::Evidence(detail) => detail,
        other => panic!("expected GFM evidence mismatch, got {other:?}"),
    }
}

fn visible_notice_button(ctx: &egui::Context, label: &str, full: bool) -> Option<egui::Pos2> {
    fn find(shape: &egui::Shape, clip: egui::Rect, label: &str, full: bool) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                (if full {
                    clip.contains_rect(rect)
                } else {
                    clip.contains(rect.center())
                })
                .then_some(rect.center())
            }
            egui::Shape::Vec(parts) => parts.iter().find_map(|part| find(part, clip, label, full)),
            _ => None,
        }
    }
    let layers: Vec<_> = if full {
        vec![egui::LayerId::new(
            egui::Order::Middle,
            egui::Id::new("教材の根拠と差分を確認"),
        )]
    } else {
        ctx.memory(|memory| memory.layer_ids().collect())
    };
    ctx.graphics(|graphics| {
        layers.into_iter().find_map(|layer| {
            graphics
                .get(layer)?
                .all_entries()
                .find_map(|entry| find(&entry.shape, entry.clip_rect, label, full))
        })
    })
}

fn gfm_visible_area(ctx: &egui::Context, app: &WordApp) -> egui::Rect {
    let screen = ctx.screen_rect();
    if app.page != Page::Chat {
        return screen;
    }
    let id = &app.progress.chats[app.chat_selected].id;
    let answer_id = egui::Id::new(("chat-copy-answer", id, 0));
    ctx.data(|data| data.get_temp::<egui::Rect>(answer_id.with("clip")))
        .unwrap_or(egui::Rect::NOTHING)
        .intersect(screen)
}

fn visible_gfm_header(ctx: &egui::Context, viewport: egui::Rect) -> Option<egui::Pos2> {
    fn find(shape: &egui::Shape, clip: egui::Rect) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == "番号" => {
                let mesh = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                clip.contains_rect(mesh).then_some(mesh.center())
            }
            egui::Shape::Vec(parts) => parts.iter().find_map(|part| find(part, clip)),
            _ => None,
        }
    }
    let layers: Vec<_> = ctx.memory(|memory| memory.layer_ids().collect());
    ctx.graphics(|graphics| {
        layers.into_iter().find_map(|layer| {
            graphics
                .get(layer)?
                .all_entries()
                .find_map(|entry| find(&entry.shape, entry.clip_rect.intersect(viewport)))
        })
    })
}

fn visible_notice_glyphs(ctx: &egui::Context, marker: &str, viewport: egui::Rect) -> Vec<bool> {
    visible_notice_glyphs_in_layer(ctx, marker, viewport, None)
}

fn visible_notice_glyphs_in_layer(
    ctx: &egui::Context,
    marker: &str,
    viewport: egui::Rect,
    layer: Option<egui::LayerId>,
) -> Vec<bool> {
    visible_glyphs_in_layer(ctx, marker, viewport, layer, false)
}

fn visible_glyphs_in_layer(
    ctx: &egui::Context,
    marker: &str,
    viewport: egui::Rect,
    layer: Option<egui::LayerId>,
    exact_ink: bool,
) -> Vec<bool> {
    fn found(
        shape: &egui::Shape,
        clip: egui::Rect,
        marker: &str,
        seen: &mut [bool],
        pixels_per_point: f32,
        exact_ink: bool,
    ) {
        match shape {
            egui::Shape::Text(text) => {
                if exact_ink && text.galley.text() != marker {
                    return;
                }
                let mut content = String::new();
                let mut visible = Vec::new();
                for row in &text.galley.rows {
                    for glyph in &row.glyphs {
                        content.push(glyph.chr);
                        let local_left_top = glyph.pos.to_vec2() + glyph.uv_rect.offset;
                        let left_top = text.pos
                            + egui::vec2(
                                (local_left_top.x * pixels_per_point).round() / pixels_per_point,
                                (local_left_top.y * pixels_per_point).round() / pixels_per_point,
                            );
                        let glyph_rect = egui::Rect::from_min_size(left_top, glyph.uv_rect.size);
                        visible.push(
                            (exact_ink && glyph.chr.is_whitespace())
                                || (!glyph.uv_rect.is_nothing() && clip.contains_rect(glyph_rect)),
                        );
                    }
                }
                if exact_ink {
                    if content == marker && visible.into_iter().all(|glyph| glyph) {
                        seen.fill(true);
                    }
                    return;
                }
                for (byte_index, _) in content.match_indices(marker) {
                    let start = content[..byte_index].chars().count();
                    let count = seen.len();
                    for (stored, visible_now) in seen.iter_mut().zip(&visible[start..start + count])
                    {
                        *stored |= *visible_now;
                    }
                }
            }
            egui::Shape::Vec(parts) => {
                for part in parts {
                    found(part, clip, marker, seen, pixels_per_point, exact_ink);
                }
            }
            _ => {}
        }
    }
    let mut seen = vec![false; marker.chars().count()];
    let layers: Vec<_> = if let Some(layer) = layer {
        vec![layer]
    } else {
        ctx.memory(|memory| memory.layer_ids().collect())
    };
    let pixels_per_point = ctx.pixels_per_point();
    ctx.graphics(|graphics| {
        for layer in layers {
            if let Some(list) = graphics.get(layer) {
                for entry in list.all_entries() {
                    found(
                        &entry.shape,
                        entry.clip_rect.intersect(viewport),
                        marker,
                        &mut seen,
                        pixels_per_point,
                        exact_ink,
                    );
                }
            }
        }
    });
    seen
}

fn visible_notice_row(ctx: &egui::Context, marker: &str) -> bool {
    visible_notice_glyphs(ctx, marker, ctx.screen_rect())
        .into_iter()
        .all(|seen| seen)
}

fn capture_error(message: impl Into<String>) -> eframe::Error {
    eframe::Error::AppCreation(Box::new(std::io::Error::other(message.into())))
}

#[cfg(not(feature = "early-trial"))]
mod comparison_preview {
    use super::*;
    use wordweave5::audio_history::{
        compare::ExclusionReason,
        hash_capture, hash_reference,
        jobs::{
            CalendarDate, DraftMetadata, HistoryPeriod, HistoryWorker, PersistOutcome, SaveDraft,
            SavedTrial,
        },
        AnalysisRun, AnalysisRunState, BlobRef, CaptureProfile, DecoderIdentity,
        FrozenHistoryRequest, HistoryError, HistoryMutation, HistoryQuota, HistoryWriter,
        MatchEvidence, OperationId, Origin, PracticeClaim, PrepareOutcome, PublishOutcome,
        RecordedAt, RootRef, RunId, Sha256, SourceTag, TrialId,
    };
    use wordweave5::store::{HistoryCommitOutcome, ProgressHistoryHead};

    const COMPARE_RATE: u32 = 16_000;
    const COMPARE_FRAMES: usize = 19_200;
    const COMPARE_FIRST: i64 = 1_797_346_800_000;

    fn fixture_hash(bytes: &[u8]) -> Result<Sha256, String> {
        Sha256::parse(&wordweave5::assets::sha256(bytes)?).map_err(|error| format!("{error:?}"))
    }

    fn fixture_at(index: usize) -> RecordedAt {
        RecordedAt {
            utc_millis: COMPARE_FIRST + index as i64 * 86_400_000,
            offset_minutes: 540,
        }
    }

    fn history_fixture_error(error: HistoryError) -> String {
        format!("合成比較履歴を保存できません。{:?}", error.kind)
    }

    fn comparison_pcm(hz: Option<f64>) -> Vec<i16> {
        (0..COMPARE_FRAMES)
            .map(|sample| {
                if let Some(hz) = hz {
                    let t = sample as f64 / f64::from(COMPARE_RATE);
                    let envelope = if (0.20..0.65).contains(&t) {
                        96.0
                    } else {
                        4096.0
                    };
                    return ((std::f64::consts::TAU * hz * t).sin() * envelope).round() as i16;
                }
                0
            })
            .collect()
    }

    fn comparison_wav(pcm: &[i16]) -> Vec<u8> {
        let pcm_bytes = (pcm.len() * 2) as u32;
        let mut wav = Vec::with_capacity(44 + pcm_bytes as usize);
        wav.extend(b"RIFF");
        wav.extend((36 + pcm_bytes).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(COMPARE_RATE.to_le_bytes());
        wav.extend((COMPARE_RATE * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(pcm_bytes.to_le_bytes());
        for sample in pcm {
            wav.extend(sample.to_le_bytes());
        }
        wav
    }

    struct ComparisonPitch {
        hz: Option<f64>,
        identity: acoustic_analysis::EngineIdentity,
    }

    impl acoustic_analysis::PitchBackend for ComparisonPitch {
        fn identity(&self) -> Option<acoustic_analysis::EngineIdentity> {
            Some(self.identity.clone())
        }

        fn extract(
            &self,
            _pcm: acoustic_analysis::MonoPcm<'_>,
            _profile: &acoustic_analysis::PitchProfile,
            _deadline: Instant,
            _cancel: &tokio_util::sync::CancellationToken,
        ) -> Result<acoustic_analysis::PitchTrack, acoustic_analysis::AnalysisError> {
            use acoustic_analysis::{MissingReason, PitchTrack, SampleValue, TimedValue};
            let value = self.hz.map_or(
                SampleValue::Missing(MissingReason::Unvoiced),
                SampleValue::Finite,
            );
            Ok(PitchTrack {
                frames: [0.031, 0.057, 0.094, 0.810, 1.130]
                    .map(|time_seconds| TimedValue {
                        time_seconds,
                        value: value.clone(),
                    })
                    .into(),
            })
        }
    }

    struct ComparisonCaptureFixture {
        root: RootRef,
        expected: Vec<(TrialId, RunId, Option<f64>)>,
        excluded: TrialId,
    }

    fn commit_comparison_fixture(
        store: &mut Storage,
        saved: &SavedTrial,
        mutation: HistoryMutation,
        payloads: Vec<Arc<[u8]>>,
        sequence: &mut u32,
    ) -> Result<SavedTrial, String> {
        *sequence += 1;
        let operation = OperationId::parse(&format!("50000000-0000-4000-8000-{:012x}", *sequence))
            .map_err(|error| format!("{error:?}"))?;
        let frozen =
            FrozenHistoryRequest::new(mutation, payloads).map_err(history_fixture_error)?;
        let published = {
            let mut writer = HistoryWriter::new(store, &ProgressHistoryHead, HistoryQuota::v1())
                .map_err(history_fixture_error)?;
            let PrepareOutcome::Ready(prepared) = writer
                .prepare(operation, Some(saved.root()), &frozen)
                .map_err(history_fixture_error)?
            else {
                return Err("新規の合成比較操作を準備できません。".into());
            };
            let PublishOutcome::Published(published) =
                writer.publish(&prepared).map_err(history_fixture_error)?
            else {
                return Err("合成比較操作を公開できません。".into());
            };
            published
        };
        let HistoryCommitOutcome::Committed(committed) = store
            .commit_history(&published, None)
            .map_err(history_fixture_error)?
        else {
            return Err("合成比較操作を保存できません。".into());
        };
        HistoryWriter::new(store, &ProgressHistoryHead, HistoryQuota::v1())
            .and_then(|mut writer| writer.finish(&committed))
            .map_err(history_fixture_error)?;
        HistoryWorker::for_store(store)
            .and_then(|worker| worker.load_saved(saved.trial_id()))
            .map_err(history_fixture_error)
    }

    fn seed_comparison_capture(store: &mut Storage) -> Result<ComparisonCaptureFixture, String> {
        use acoustic_analysis::{
            AnalysisLimits, AnalysisProfile, AnalysisRequest, AnalysisStatus, EngineIdentity,
            PcmView,
        };
        use std::sync::atomic::AtomicBool;
        let mut capture = CaptureProfile {
            device: Some("合成マイク".into()),
            distance: Some("20 cm".into()),
            gain: Some("固定".into()),
            environment: Some("合成室".into()),
            confirmed_at: Some(fixture_at(0)),
            version: fixture_hash(b"capture seed")?,
        };
        capture.version = hash_capture(&capture).map_err(history_fixture_error)?;
        let reference = "The weather will be clear again tomorrow.";
        let profile = AnalysisProfile::v1();
        let engine = EngineIdentity {
            name: "synthetic-pitch".into(),
            version: "1".into(),
            binary_sha256: Some(fixture_hash(b"pitch fixture backend")?.as_str().into()),
            script_sha256: Some(fixture_hash(b"pitch fixture data")?.as_str().into()),
        };
        let decoder = DecoderIdentity {
            name: "synthetic-pcm".into(),
            version: "1".into(),
            binary_sha256: Some(fixture_hash(b"PCM fixture")?),
        };
        let mut sequence = 0;
        let mut expected = Vec::new();
        let mut reference_trial = None;
        for (index, hz) in [Some(176.0), None, Some(193.0), Some(201.0), Some(150.0)]
            .into_iter()
            .enumerate()
        {
            let is_reference = index == 4;
            let at = fixture_at(index);
            let pcm = comparison_pcm(hz);
            let wav = comparison_wav(&pcm);
            let pcm_hash = fixture_hash(&wav[44..])?;
            let audio =
                qwen_audio::AudioInput::parse(wav).map_err(|error| error.message().to_owned())?;
            let draft = SaveDraft::new(
                audio,
                DraftMetadata {
                    source: SourceTag {
                        host: "wordweave5".into(),
                        id: "native-comparison-fixture".into(),
                        version: "1".into(),
                    },
                    reference: reference.into(),
                    origin: Origin::CapturedWav,
                    warnings: Vec::new(),
                    capture: capture.clone(),
                    claim: if is_reference {
                        PracticeClaim::Reference
                    } else {
                        PracticeClaim::Practice {
                            performed_at: at,
                            self_speaker_confirmed_at: at,
                            time_confirmed_at: at,
                            duplicate_confirmed: false,
                        }
                    },
                },
            )
            .map_err(history_fixture_error)?;
            let saved = {
                let mut worker = HistoryWorker::for_store(store).map_err(history_fixture_error)?;
                let attempt = worker.freeze(draft).map_err(history_fixture_error)?;
                match worker.persist(&attempt, &AtomicBool::new(false)).outcome {
                    PersistOutcome::Committed(saved) => saved,
                    PersistOutcome::Failed(error) | PersistOutcome::Unconfirmed(error) => {
                        return Err(history_fixture_error(error))
                    }
                    _ => return Err("合成音声の保存を確認できません。".into()),
                }
            };
            if is_reference {
                reference_trial = Some((saved.root().clone(), saved.trial_id().clone()));
                continue;
            }
            // The fixture records known synthetic evidence. No playback or user record is used.
            let saved = commit_comparison_fixture(
                store,
                &saved,
                HistoryMutation::AddMatchEvidence {
                    target: saved.target().clone(),
                    evidence: MatchEvidence::HumanConfirmed {
                        at,
                        audio: saved.audio_hash().clone(),
                        reference: hash_reference(reference).map_err(history_fixture_error)?,
                    },
                },
                Vec::new(),
                &mut sequence,
            )?;
            let report = acoustic_analysis::analyze(
                AnalysisRequest {
                    pcm: PcmView::new(&pcm, COMPARE_RATE, 1)
                        .map_err(|error| format!("{:?}", error.kind))?,
                    profile: &profile,
                    limits: &AnalysisLimits::v1(),
                },
                &ComparisonPitch {
                    hz,
                    identity: engine.clone(),
                },
                &tokio_util::sync::CancellationToken::new(),
            )
            .map_err(|error| format!("合成音声の解析に失敗しました。{:?}", error.kind))?;
            report
                .validate()
                .map_err(|error| format!("合成解析版を検証できません。{:?}", error.kind))?;
            let id = RunId::parse(&format!("60000000-0000-4000-8000-{index:012x}"))
                .map_err(|error| format!("{error:?}"))?;
            let mut run = AnalysisRun {
                schema_version: 1,
                id: id.clone(),
                trial: saved.trial_id().clone(),
                audio: saved.audio_hash().clone(),
                pcm: pcm_hash,
                decoder: decoder.clone(),
                profile: profile.clone(),
                state: AnalysisRunState::Running,
                started_at: at,
                ended_at: None,
                result: None,
                failure: None,
            };
            let saved = commit_comparison_fixture(
                store,
                &saved,
                HistoryMutation::AddAnalysisRun {
                    target: saved.target().clone(),
                    run: run.clone(),
                },
                Vec::new(),
                &mut sequence,
            )?;
            run.state = match report.status {
                AnalysisStatus::Complete => AnalysisRunState::Complete,
                AnalysisStatus::Partial => AnalysisRunState::Partial,
            };
            run.ended_at = Some(RecordedAt {
                utc_millis: at.utc_millis + 100,
                ..at
            });
            let payload: Arc<[u8]> = serde_json::to_vec(&report)
                .map_err(|error| error.to_string())?
                .into();
            run.result = Some(BlobRef {
                sha256: fixture_hash(&payload)?,
                bytes: payload.len() as u64,
            });
            let saved = commit_comparison_fixture(
                store,
                &saved,
                HistoryMutation::AddAnalysisRun {
                    target: saved.target().clone(),
                    run,
                },
                vec![payload],
                &mut sequence,
            )?;
            expected.push((saved.trial_id().clone(), id, hz));
        }
        let (root, excluded) = reference_trial.ok_or("参考音声を保存できません。")?;
        Ok(ComparisonCaptureFixture {
            root,
            expected,
            excluded,
        })
    }

    #[derive(Clone, Copy)]
    enum ComparisonCaptureStep {
        Baseline,
        Current,
        Period,
        Detail,
        Paint,
    }

    pub(super) struct ComparisonCapture {
        fixture: ComparisonCaptureFixture,
        step: ComparisonCaptureStep,
    }

    impl ComparisonCapture {
        pub(super) fn new(store: &mut Storage) -> Result<Self, String> {
            Ok(Self {
                fixture: seed_comparison_capture(store)?,
                step: ComparisonCaptureStep::Baseline,
            })
        }

        pub(super) fn current(&self) -> &TrialId {
            &self.fixture.expected[3].0
        }

        // Drive the same dispatcher as the browser buttons. Each step waits for
        // the adopted root/view/selection from the previous step's real reader.
        pub(super) fn advance(&mut self, app: &mut WordApp) -> Result<(), String> {
            use crate::app::audio_history_ui::Action;
            if !app.history_preview_ready(None) {
                return Ok(());
            }
            let Some((view, _)) = app.history_jobs.browser.comparison_view() else {
                return Ok(());
            };
            if view.root.as_ref() != Some(&self.fixture.root) {
                return Err("合成履歴の保存版が一致しません。".into());
            }
            let (step, action) = match self.step {
                ComparisonCaptureStep::Baseline => (
                    ComparisonCaptureStep::Current,
                    Action::Baseline(self.fixture.expected[0].0.clone()),
                ),
                ComparisonCaptureStep::Current => {
                    let (id, run, _) = &self.fixture.expected[0];
                    if !view
                        .baseline
                        .as_ref()
                        .is_some_and(|basis| &basis.trial == id && &basis.run == run)
                    {
                        return Err("合成比較の基準を採用できません。".into());
                    }
                    (
                        ComparisonCaptureStep::Period,
                        Action::Current(self.current().clone()),
                    )
                }
                ComparisonCaptureStep::Period => {
                    let date = |day| CalendarDate {
                        year: 2026,
                        month: 12,
                        day,
                    };
                    let period = HistoryPeriod::from_dates(date(16), date(20), 540)
                        .map_err(|error| format!("{error:?}"))?;
                    (
                        ComparisonCaptureStep::Detail,
                        Action::Period(Some(period), 540),
                    )
                }
                ComparisonCaptureStep::Detail => {
                    if !self.fixture_matches(view) {
                        return Err("合成系列の採用値を確認できません。".into());
                    }
                    (
                        ComparisonCaptureStep::Paint,
                        Action::Open(self.current().clone()),
                    )
                }
                ComparisonCaptureStep::Paint => return Ok(()),
            };
            self.step = step;
            app.apply_audio_history_action(action);
            Ok(())
        }

        fn fixture_matches(
            &self,
            view: &wordweave5::audio_history::jobs::HistoryViewModel,
        ) -> bool {
            use acoustic_analysis::{MissingReason, SampleValue};
            let expected = &self.fixture.expected;
            view.root.as_ref() == Some(&self.fixture.root)
                && view.selection.current.as_ref() == Some(self.current())
                && view.points.iter().eq(expected.iter().map(|row| &row.0))
                && view.visible_points == view.points
                && view.excluded_count == 1
                && view
                    .rows
                    .get(&self.fixture.excluded)
                    .is_some_and(|row| row.reasons.contains(&ExclusionReason::ReferenceAudio))
                && expected.iter().all(|(id, run, hz)| {
                    view.rows.get(id).is_some_and(|row| {
                        row.summary.selected_run.as_ref() == Some(run)
                            && row.summary.values.as_ref().is_some_and(|values| {
                                values.f0_median_hz
                                    == hz.map_or(
                                        SampleValue::Missing(MissingReason::Unvoiced),
                                        SampleValue::Finite,
                                    )
                            })
                    })
                })
        }

        pub(super) fn ready(&self, app: &WordApp) -> bool {
            matches!(self.step, ComparisonCaptureStep::Paint)
                && app.history_preview_ready(Some(self.current()))
                && app
                    .history_jobs
                    .browser
                    .comparison_view()
                    .is_some_and(|(view, detail)| {
                        self.fixture_matches(view)
                            && detail.is_some_and(|detail| {
                                detail.key.analysis.as_ref() == Some(&self.fixture.expected[3].1)
                            })
                    })
        }
    }
}

#[cfg(not(feature = "early-trial"))]
#[derive(Clone, Copy)]
enum HistoryCaptureMode {
    List,
    Detail,
    Compare,
}

#[cfg(not(feature = "early-trial"))]
fn run_history_capture(args: &[String], output: PathBuf) -> eframe::Result<()> {
    let usage =
        || capture_error("--ui-check PNG_PATH --audio-history list|detail|compare [--small]");
    let [_, check, _, option, mode, tail @ ..] = args else {
        return Err(usage());
    };
    let small = matches!(tail, [flag] if flag == "--small");
    if check != "--ui-check" || option != "--audio-history" || !(tail.is_empty() || small) {
        return Err(usage());
    }
    let mode = match mode.as_str() {
        "list" => HistoryCaptureMode::List,
        "detail" => HistoryCaptureMode::Detail,
        "compare" => HistoryCaptureMode::Compare,
        _ => return Err(usage()),
    };
    let root = std::env::temp_dir().join(format!(
        "ww-visual-{}-{}",
        std::process::id(),
        chrono::Utc::now()
            .timestamp_nanos_opt()
            .expect("system time"),
    ));
    std::fs::create_dir(&root)
        .map_err(|error| capture_error(format!("合成データ用の保存先を作成できません。{error}")))?;
    let mut store = Storage::at(root.join("data")).map_err(capture_error)?;
    let (detail, comparison) = match mode {
        HistoryCaptureMode::Compare => (
            None,
            Some(comparison_preview::ComparisonCapture::new(&mut store).map_err(capture_error)?),
        ),
        HistoryCaptureMode::List | HistoryCaptureMode::Detail => {
            let fixture = seed_history_capture(&store).map_err(capture_error)?;
            (
                matches!(mode, HistoryCaptureMode::Detail).then_some(fixture.detail),
                None,
            )
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("WordWeave 5 — UI確認（実データ不使用）")
            .with_inner_size(if small {
                [820.0, 650.0]
            } else {
                [1150.0, 950.0]
            }),
        persist_window: false,
        ..Default::default()
    };
    let outcome = std::rc::Rc::new(std::cell::RefCell::new(None));
    let reporting = outcome.clone();
    eframe::run_native(
        "WordWeave UI check",
        options,
        Box::new(move |cc| {
            let mut app = WordApp::new_with_storage(&cc.egui_ctx, Ok(store));
            app.qwen_store = super::qwen_reading_ui::preview_data::Store::new(None);
            app.qwen_probe_transport = Some(super::qwen_settings::synthetic_transport());
            if let Some(error) = &app.fatal {
                return Err(Box::new(std::io::Error::other(error.clone())));
            }
            let zoom = if small { 1.6 } else { 0.8 };
            cc.egui_ctx.set_zoom_factor(zoom);
            app.open_audio_history_preview();
            Ok(Box::new(HistoryCapture {
                app,
                output,
                detail,
                comparison,
                outcome: reporting,
                zoom,
                frames: 0,
                detail_requested: false,
                visible_since: None,
                deadline: Instant::now() + Duration::from_secs(15),
                ticket: egui::UserData::new("WordWeave audio history preview"),
                requested: false,
                scroll: false,
            }))
        }),
    )?;
    let result = outcome.borrow_mut().take();
    result
        .unwrap_or_else(|| Err("音読履歴の撮影を完了する前に画面が閉じられました。".into()))
        .map_err(capture_error)
}

#[cfg(not(feature = "early-trial"))]
struct HistoryCaptureFixture {
    detail: wordweave5::audio_history::TrialId,
}

#[cfg(not(feature = "early-trial"))]
fn seed_history_capture(store: &Storage) -> Result<HistoryCaptureFixture, String> {
    use std::sync::atomic::AtomicBool;
    use wordweave5::audio_history::{jobs::*, *};

    fn static_wav(sample: i16) -> Vec<u8> {
        let mut bytes = b"RIFF".to_vec();
        bytes.extend(1636u32.to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(8000u32.to_le_bytes());
        bytes.extend(16000u32.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(1600u32.to_le_bytes());
        for _ in 0..800 {
            bytes.extend(sample.to_le_bytes());
        }
        bytes
    }

    let report_error = |error: HistoryError| format!("合成履歴を作成できません。{:?}", error.kind);
    let mut worker = HistoryWorker::for_store(store).map_err(report_error)?;
    let mut reference_trial = None;
    for (index, sample) in [120, 180, 250].into_iter().enumerate() {
        let reference = index == 2;
        let at = RecordedAt {
            utc_millis: 1_797_346_800_000 + index as i64 * 3_600_000,
            offset_minutes: 540,
        };
        let mut capture = CaptureProfile {
            device: Some("合成機器".into()),
            distance: Some("固定距離".into()),
            gain: Some("固定ゲイン".into()),
            environment: Some("合成室".into()),
            confirmed_at: Some(at),
            version: hash_reference("initial").map_err(report_error)?,
        };
        capture.version = hash_capture(&capture).map_err(report_error)?;
        let audio = qwen_audio::AudioInput::parse(static_wav(sample))
            .map_err(|error| error.message().to_owned())?;
        let draft = SaveDraft::new(
            audio,
            DraftMetadata {
                source: SourceTag {
                    host: "WordWeave5".into(),
                    id: "visual-history-fixture".into(),
                    version: "1".into(),
                },
                reference: format!(
                    "{}\nFIXED-END-5AU",
                    "This is the original synthetic pronunciation example. ".repeat(12)
                ),
                origin: Origin::CapturedWav,
                warnings: if reference {
                    vec![CaptureWarning::PartialRecording]
                } else {
                    Vec::new()
                },
                capture,
                claim: if reference {
                    PracticeClaim::Reference
                } else {
                    PracticeClaim::Practice {
                        performed_at: at,
                        self_speaker_confirmed_at: at,
                        time_confirmed_at: at,
                        duplicate_confirmed: false,
                    }
                },
            },
        )
        .map_err(report_error)?;
        let attempt = worker.freeze(draft).map_err(report_error)?;
        let saved = match worker.persist(&attempt, &AtomicBool::new(false)).outcome {
            PersistOutcome::Committed(saved) => saved,
            PersistOutcome::Failed(error) | PersistOutcome::Unconfirmed(error) => {
                return Err(report_error(error))
            }
            _ => return Err("合成音声を保存できませんでした。".into()),
        };
        if reference {
            reference_trial = Some(saved.trial_id().clone());
        }
    }
    reference_trial
        .map(|detail| HistoryCaptureFixture { detail })
        .ok_or_else(|| "撮影する合成試行を確認できません。".into())
}

#[cfg(not(feature = "early-trial"))]
struct HistoryCapture {
    app: WordApp,
    output: PathBuf,
    detail: Option<wordweave5::audio_history::TrialId>,
    comparison: Option<comparison_preview::ComparisonCapture>,
    outcome: std::rc::Rc<std::cell::RefCell<Option<Result<(), String>>>>,
    zoom: f32,
    frames: usize,
    detail_requested: bool,
    visible_since: Option<usize>,
    deadline: Instant,
    ticket: egui::UserData,
    requested: bool,
    scroll: bool,
}

#[cfg(not(feature = "early-trial"))]
impl HistoryCapture {
    fn complete(&mut self, ctx: &egui::Context, result: Result<(), String>) {
        self.outcome.replace(Some(result));
        self.app.close_history_detail();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn visible(&self, ctx: &egui::Context) -> bool {
        let markers: &[&str] = if self.comparison.is_some() {
            &["数値の変化", "基本周波数の中央値", "201.0 Hz"]
        } else if self.detail.is_some() {
            &["保存した英文"]
        } else {
            &["本人・日時確認済み"]
        };
        let modal = egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("audio-history-local"),
        );
        markers.iter().all(|marker| {
            visible_glyphs_in_layer(
                ctx,
                marker,
                ctx.screen_rect(),
                Some(modal),
                self.comparison.is_some(),
            )
            .into_iter()
            .all(|visible| visible)
        })
    }
}

#[cfg(not(feature = "early-trial"))]
impl eframe::App for HistoryCapture {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        input
            .events
            .retain(|event| matches!(event, egui::Event::Screenshot { .. }));
        input.dropped_files.clear();
        input.hovered_files.clear();
        if self.scroll && self.frames % 4 == 0 {
            if let Some(area) = ctx.memory(|m| m.area_rect(egui::Id::new("audio-history-local"))) {
                let visible_area = area.intersect(ctx.screen_rect());
                if visible_area.is_positive() {
                    input
                        .events
                        .push(egui::Event::PointerMoved(visible_area.center()));
                    input.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(
                            0.0,
                            if self.comparison.is_some() {
                                -45.0
                            } else {
                                -75.0
                            },
                        ),
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.outcome.borrow().is_some() {
            return;
        }
        if ctx.zoom_factor() != self.zoom {
            ctx.set_zoom_factor(self.zoom);
        }
        self.app.update_ui(ctx);
        self.frames += 1;

        if let Some(comparison) = self.comparison.as_mut() {
            if let Err(error) = comparison.advance(&mut self.app) {
                self.complete(ctx, Err(error));
                return;
            }
        } else if self.detail.is_some()
            && !self.detail_requested
            && self.app.history_preview_ready(None)
        {
            let detail = self.detail.clone().expect("detail capture fixture");
            self.detail_requested = true;
            if let Err(error) = self.app.open_audio_history_trial(detail) {
                self.complete(ctx, Err(error));
                return;
            }
        }

        let ready = match &self.comparison {
            Some(comparison) => comparison.ready(&self.app),
            None => self.app.history_preview_ready(self.detail.as_ref()),
        };
        let visible = ready && self.visible(ctx);
        self.scroll = ready && !visible && !self.requested;
        if visible {
            let since = *self.visible_since.get_or_insert(self.frames);
            if !self.requested && self.frames >= since + 2 {
                self.requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(self.ticket.clone()));
            }
        } else {
            self.visible_since = None;
        }

        if self.requested {
            let image = ctx.input(|input| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::Screenshot {
                        image, user_data, ..
                    } if user_data == &self.ticket => Some(image.clone()),
                    _ => None,
                })
            });
            if let Some(image) = image {
                if visible && image.width() > 0 && image.height() > 0 {
                    let pixels: Vec<u8> = image
                        .pixels
                        .iter()
                        .flat_map(|pixel| pixel.to_array())
                        .collect();
                    let saved = image::save_buffer(
                        &self.output,
                        &pixels,
                        image.width() as u32,
                        image.height() as u32,
                        image::ColorType::Rgba8,
                    )
                    .map_err(|error| error.to_string());
                    self.complete(ctx, saved);
                    return;
                }
                self.requested = false;
            }
        }

        if Instant::now() >= self.deadline {
            let target = self.detail.as_ref().or_else(|| {
                self.comparison
                    .as_ref()
                    .map(|comparison| comparison.current())
            });
            let message = format!("音読履歴の撮影に必要な表示を確認できません。対象={target:?} 読取り完了={ready} 表示確認={visible} {}",
                self.app.history_preview_diagnostic());
            self.complete(ctx, Err(message));
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(25));
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        eframe::App::on_exit(&mut self.app, gl);
    }
}

pub(crate) fn run() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let output = args
        .iter()
        .position(|s| s == "--ui-check")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from)
        .expect("--ui-check PNG_PATH");
    if args.iter().any(|arg| arg == "--audio-history") {
        #[cfg(feature = "early-trial")]
        return Err(capture_error(
            "音読履歴の画面確認は通常版のデバッグビルドで使用できます。",
        ));
        #[cfg(not(feature = "early-trial"))]
        return run_history_capture(&args, output);
    }
    let small = args.iter().any(|s| s == "--small");
    let qwen_state = args
        .iter()
        .position(|s| s == "--qwen-reading")
        .and_then(|i| args.get(i + 1))
        .cloned();
    if let Some(state) = &qwen_state {
        assert!(
            [
                "input",
                "confirm",
                "running",
                "result",
                "failed",
                "settings",
                "connections",
                "mismatch",
                "unassessable",
                "jsonfailed",
                "fieldsfailed",
                "responsefailed",
                "unconfigured",
                "probe-running",
                "probe-success",
                "probe-auth",
                "probe-permission",
                "probe-unsupported",
                "probe-missing",
                "probe-cancelled",
                "probe-timeout",
                "probe-invalid",
                "probe-network",
                "probe-rate-limit"
            ]
            .contains(&state.as_str()),
            "unknown Qwen preview state"
        );
    }
    let qwen_scale = args
        .iter()
        .position(|s| s == "--qwen-scale")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(1.0);
    assert!(
        [0.8, 1.0, 1.25, 1.5, 1.6, 2.0].contains(&qwen_scale),
        "unsupported Qwen preview scale"
    );
    let empty = args.iter().any(|s| s == "--empty");
    let study = args.iter().any(|s| s == "--study");
    let active = args.iter().any(|s| s == "--active");
    let page = args
        .iter()
        .position(|s| s == "--page")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let path_error = args.iter().any(|s| s == "--path-error");
    let path_guidance = args.iter().any(|s| s == "--path-guidance");
    let feedback = args.iter().any(|s| s == "--feedback");
    let voice = args.iter().any(|s| s == "--voice");
    let chat_empty = args.iter().any(|s| s == "--chat-empty");
    let chat_filled = args.iter().any(|s| s == "--chat-filled");
    let chat_rename = args.iter().any(|s| s == "--chat-rename");
    let chat_attachments = args.iter().any(|s| s == "--chat-attachments");
    let chat_consent = args.iter().any(|s| s == "--chat-consent");
    let chat_drop_confirm = args.iter().any(|s| s == "--chat-drop-confirm");
    let chat_media_entry = args.iter().any(|s| s == "--chat-media-entry");
    let chat_media_ink = args.iter().any(|s| s == "--chat-media-ink");
    let chat_media_exit = args.iter().any(|s| s == "--chat-media-exit");
    let chat_media_table_tall = args.iter().any(|s| s == "--chat-media-table-tall");
    let chat_media_preview_image = args.iter().any(|s| s == "--chat-media-preview-image");
    let chat_media_preview_file = args.iter().any(|s| s == "--chat-media-preview-file");
    let chat_media_resize = args.iter().any(|s| s == "--chat-media-resize");
    let chat_media_table = chat_media_table_tall
        || chat_media_preview_image
        || chat_media_preview_file
        || chat_media_resize
        || args.iter().any(|s| s == "--chat-media-table");
    let material_review = args.iter().any(|s| s == "--material-review");
    let material_context = args.iter().any(|s| s == "--material-context");
    let material_context_tail = args.iter().any(|s| s == "--material-context-tail");
    assert!(
        !material_context_tail || material_context,
        "--material-context-tail requires --material-context"
    );
    assert!(
        !material_context || material_review,
        "--material-context requires --material-review"
    );
    let material_detail = args.iter().any(|s| s == "--material-detail");
    let material_mode = args.iter().any(|s| s == "--material-mode");
    let material_scroll = args.iter().any(|s| s == "--material-scroll");
    let palette_preview = args.iter().any(|s| s == "--palette-preview");
    let palette_saved = args.iter().any(|s| s == "--palette-saved");
    let daily_limit = args
        .iter()
        .any(|s| s == "--daily-limit" || s == "--daily-limit-after-jump");
    let daily_limit_after_jump = args.iter().any(|s| s == "--daily-limit-after-jump");
    let quote_long = args
        .iter()
        .any(|s| s == "--quote-long" || s == "--quote-long-scroll");
    let quote_long_scroll = args.iter().any(|s| s == "--quote-long-scroll");
    let notice_structured = args.iter().any(|s| s == "--notice-structured");
    let notice_compare = args
        .iter()
        .any(|s| s == "--notice-compare" || s == "--notice-raw" || s == "--notice-end");
    let notice_raw = args
        .iter()
        .any(|s| s == "--notice-raw" || s == "--notice-end");
    let notice_end = args.iter().any(|s| s == "--notice-end");
    let gfm_notice = args
        .iter()
        .any(|s| s == "--gfm-notice" || s == "--gfm-notice-end");
    let gfm_notice_end = args.iter().any(|s| s == "--gfm-notice-end");
    let gfm_chat = args.iter().any(|s| s == "--gfm-chat");
    let gfm_receipt = args.iter().any(|s| s == "--gfm-receipt");
    let gfm_table_right = args.iter().any(|s| s == "--gfm-table-right");
    assert!(
        !gfm_table_right || gfm_notice || gfm_chat,
        "--gfm-table-right requires --gfm-notice or --gfm-chat"
    );
    // create_dir (not create_dir_all) refuses an existing destination.
    let root = std::env::temp_dir().join(format!(
        "ww-visual-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap()
    ));
    std::fs::create_dir(&root).expect("create isolated visual-check directory");
    let store = Storage::at(root.join("data")).expect("isolated store");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("WordWeave 5 — UI確認（実データ不使用）")
            .with_inner_size(if args.iter().any(|s| s == "--qwen-minimum") {
                // Reading preview at the real minimum, retaining --small's 480px stress fixture.
                [820.0, 650.0]
            } else if small
                && qwen_state.as_deref().is_some_and(|state| {
                    state == "settings" || state == "connections" || state.starts_with("probe-")
                })
            {
                // Match main.rs: the actual application cannot shrink below this.
                [820.0, 650.0]
            } else if small && qwen_state.is_some() {
                [480.0, 640.0]
            } else if small {
                [820.0, 650.0]
            } else {
                [1150.0, 950.0]
            }),
        ..Default::default()
    };
    eframe::run_native(
        "WordWeave UI check",
        options,
        Box::new(move |cc| {
            let mut app = WordApp::new_with_storage(&cc.egui_ctx, Ok(store));
            // All native previews use fake credentials, including the AI settings page.
            app.qwen_store = super::qwen_reading_ui::preview_data::Store::configured();
            app.qwen_probe_transport = Some(super::qwen_settings::synthetic_transport());
            if empty {
                app.deck.clear();
            }
            if study {
                app.page = Page::Study;
            }
            if active {
                app.start(5);
                if let Some(task) = app.current.as_mut() {
                    task.introduce = false;
                }
            }
            if let Some(page) = page.as_deref() {
                app.page = match page {
                    "study" => Page::Study,
                    "materials" => Page::Deck,
                    "words" => Page::Words,
                    "chat" => Page::Chat,
                    "records" => Page::Stats,
                    "settings" => Page::Settings,
                    _ => Page::Home,
                };
            }
            if let Some(section) = args
                .iter()
                .position(|s| s == "--settings-section")
                .and_then(|index| args.get(index + 1))
            {
                app.page = Page::Settings;
                app.settings_section = match section.as_str() {
                    "voice" => settings_ui::SettingsSection::Voice,
                    "connection" => settings_ui::SettingsSection::Connection,
                    "data" => settings_ui::SettingsSection::Data,
                    "help" => settings_ui::SettingsSection::Help,
                    _ => settings_ui::SettingsSection::Learning,
                };
            }
            if args.iter().any(|s| s == "--vocabulary-file") {
                app.page = Page::Words;
                cc.egui_ctx
                    .data_mut(|d| d.insert_temp(egui::Id::new("preview-vocabulary-file"), true));
            }
            if args.iter().any(|s| s == "--settings-zoom") {
                app.page = Page::Settings;
                app.begin_settings_edit();
                app.settings_editor.zoom_open = true;
            }
            if args.iter().any(|s| s == "--material-import") {
                let mut changed = app.deck[0].clone();
                changed.meaning = "確認用の変更された意味".into();
                let mut added = changed.clone();
                added.id = "preview_new_material".into();
                added.base = "preview phrase".into();
                app.pending_import = Some(vec![changed, added]);
            }
            if chat_empty
                || chat_filled
                || chat_rename
                || chat_attachments
                || chat_consent
                || chat_drop_confirm
                || chat_media_entry
                || chat_media_ink
                || chat_media_exit
                || chat_media_table
            {
                if app.progress.chats.is_empty() {
                    app.progress
                        .chats
                        .push(wordweave5::chat::Conversation::new());
                }
                app.chat_selected = 0;
            }
            if args.iter().any(|s| s == "--records-filled") {
                let today = chrono::Local::now().date_naive();
                for (offset, seconds) in [360, 420, 0, 120, 480, 300, 0].into_iter().enumerate() {
                    let date = (today - chrono::Duration::days(offset as i64)).to_string();
                    app.progress.study_seconds.insert(date.clone(), seconds);
                    for index in 0..seconds / 60 {
                        app.progress.reviews.push(wordweave5::store::Review {
                            key: format!("sample-{}:recall", index % 4),
                            at: 0,
                            date: date.clone(),
                            grade: Grade::Good,
                            assisted: false,
                            method: "keyboard".into(),
                            first: offset == 5,
                            elapsed_days: 1.0,
                            seconds: 60,
                            self_assessed: true,
                        });
                    }
                }
            }
            if chat_filled {
                let chat = &mut app.progress.chats[0];
                chat.complete(
                    "海外出張で使う自己紹介を練習したいです。".into(),
                    "Of course. Let's start with your name, role, and the purpose of your visit."
                        .into(),
                    wordweave5::execution::Execution::default(),
                )
                .expect("synthetic chat exchange");
                chat.complete(
                    "I work as a software engineer. は自然ですか？".into(),
                    "Yes, it is natural. You can also say, “I'm a software engineer,” in conversation.".into(),
                    wordweave5::execution::Execution::default(),
                ).expect("second synthetic chat exchange");
                let mut previous = wordweave5::chat::Conversation::new();
                previous.title = "空港での会話練習".into();
                previous
                    .complete(
                        "Could you tell me where the baggage claim is?".into(),
                        "Certainly. Follow the signs to the first floor.".into(),
                        wordweave5::execution::Execution::default(),
                    )
                    .expect("synthetic previous conversation");
                app.progress.chats.push(previous);
            }
            if chat_attachments || chat_consent || chat_media_table {
                let store = wordweave5::assets::AssetStore::new(
                    app.storage.as_ref().expect("isolated store").dir.clone(),
                );
                let mut png = std::io::Cursor::new(Vec::new());
                image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                    16,
                    12,
                    image::Rgba([130, 193, 238, 255]),
                ))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
                let image = store
                    .put(wordweave5::assets::AssetKind::ImagePng, &png.into_inner())
                    .unwrap();
                let mut wav = Vec::new();
                wav.extend_from_slice(b"RIFF");
                wav.extend_from_slice(&38u32.to_le_bytes());
                wav.extend_from_slice(b"WAVEfmt ");
                wav.extend_from_slice(&16u32.to_le_bytes());
                wav.extend_from_slice(&1u16.to_le_bytes());
                wav.extend_from_slice(&1u16.to_le_bytes());
                wav.extend_from_slice(&8000u32.to_le_bytes());
                wav.extend_from_slice(&16000u32.to_le_bytes());
                wav.extend_from_slice(&2u16.to_le_bytes());
                wav.extend_from_slice(&16u16.to_le_bytes());
                wav.extend_from_slice(b"data");
                wav.extend_from_slice(&2u32.to_le_bytes());
                wav.extend_from_slice(&0i16.to_le_bytes());
                let audio = store
                    .put(wordweave5::assets::AssetKind::AudioWav, &wav)
                    .unwrap();
                let file = store
                    .put(
                        wordweave5::assets::AssetKind::FileBlob,
                        "旅先での挨拶を練習する。\nPlease help me practice.".as_bytes(),
                    )
                    .unwrap();
                if chat_media_preview_image {
                    app.preview_asset(&image);
                }
                if chat_media_preview_file {
                    app.preview_file_asset(&file, "trip-notes.txt");
                }
                let items = vec![
                    wordweave5::chat::Attachment {
                        original: image.clone(),
                        image: Some(image),
                        background: None,
                        file_name: Some("airport.png".into()),
                        source_text: "airport.png".into(),
                        transcript: None,
                    },
                    wordweave5::chat::Attachment {
                        original: audio,
                        image: None,
                        background: None,
                        file_name: Some("greeting.wav".into()),
                        source_text: "greeting.wav".into(),
                        transcript: None,
                    },
                    wordweave5::chat::Attachment {
                        original: file,
                        image: None,
                        background: None,
                        file_name: Some("trip-notes.txt".into()),
                        source_text: "trip-notes.txt".into(),
                        transcript: None,
                    },
                ];
                let chat = &mut app.progress.chats[0];
                chat.draft = "添付の内容を使って旅行英語を練習したい。".into();
                chat.draft_attachments = items;
                if chat_attachments {
                    chat.complete(
                        chat.draft.clone(),
                        "空港での挨拶から始めましょう。".into(),
                        wordweave5::execution::Execution::default(),
                    )
                    .unwrap();
                } else if chat_consent {
                    app.pending_chat_file_send = Some(ChatFileConsent {
                        chat_id: chat.id.clone(),
                        question: chat.draft.clone(),
                        attachment_ids: chat
                            .draft_attachments
                            .iter()
                            .map(|a| a.original.id.clone())
                            .collect(),
                        attachment_names: chat
                            .draft_attachments
                            .iter()
                            .map(|a| a.file_name.clone())
                            .collect(),
                        labels: vec![
                            "画像：airport.png".into(),
                            "音声：greeting.wav".into(),
                            "ファイル：trip-notes.txt".into(),
                        ],
                        text_names: vec!["trip-notes.txt".into()],
                    });
                }
            }
            if chat_rename {
                let chat = &app.progress.chats[app.chat_selected];
                app.pending_chat_rename = Some((chat.id.clone(), chat.title.clone()));
            }
            if chat_drop_confirm {
                let drop_dir = app.storage.as_ref().expect("isolated store").dir.clone();
                let text_path = drop_dir.join("travel-note.txt");
                let image_path = drop_dir.join("airport-photo.png");
                std::fs::write(&text_path, "Practice a greeting at the airport.").unwrap();
                image::RgbImage::new(1, 1).save(&image_path).unwrap();
                let chat = &mut app.progress.chats[app.chat_selected];
                chat.draft = "空港での挨拶を練習したい。".into();
                app.pending_chat_drop = Some(ChatDropProposal {
                    chat_id: chat.id.clone(),
                    files: vec![text_path, image_path],
                    unsupported: 0,
                });
            }
            if chat_media_entry || chat_media_ink || chat_media_exit || chat_media_table {
                app.page = Page::Chat;
                app.chat_media_open = true;
                if chat_media_table_tall {
                    app.chat_media_table_height = 360.0;
                }
                if chat_media_entry || chat_media_table {
                    app.annotation.text = "Please review the attached sentence.".into();
                } else if chat_media_ink {
                    app.annotation.text = "Please review the attached sentence.".into();
                    app.annotation.freeze(&cc.egui_ctx).unwrap();
                } else {
                    app.annotation.freeze_blank(&cc.egui_ctx).unwrap();
                    app.exit_media_requested = true;
                }
            }
            if material_review || material_mode {
                use wordweave5::material::{ChangeReason, Draft, Mode, Quote, Snapshot, Source};
                app.page = Page::Chat;
                app.chat_material_open = true;
                if app.progress.chats.is_empty() {
                    app.progress
                        .chats
                        .push(wordweave5::chat::Conversation::new());
                }
                app.chat_selected = 0;
                app.material_base = app.deck[0].base.clone();
                app.material_target = app.deck[0].id.clone();
                app.material_mode = Mode::Correct;
                if material_review {
                    let chat = &mut app.progress.chats[0];
                    chat.complete(
                        "Please improve this synthetic paragraph for a client email.".into(),
                        "Use a **clear phrase** in the client email.\n\n| 語 | 意味 |\n| --- | --- |\n| **clear phrase** | **明確な表現** |\n| together | 一緒に |\n\n固定回答の末尾。".into(),
                        wordweave5::execution::Execution::default(),
                    ).expect("synthetic material conversation");
                    let baseline = app.deck[0].clone();
                    let mut candidate = baseline.clone();
                    candidate.meaning = "合成教材の更新後の意味。長い日本語とEnglish wordsを交え、比較画面の折返しを確認する。".repeat(3);
                    candidate.usage =
                        "In a client email, explain the next action precisely. ".repeat(7);
                    candidate.replacements.push(wordweave5::model::Replacement {
                        phrase: "strengthen".into(),
                        meaning: "合成の強化する意味".into(),
                        conditions: "顧客への改善提案を明確にする場合".into(),
                    });
                    app.progress.material_draft = Some(Draft {
                        mode: Mode::Correct,
                        baseline: Some(baseline),
                        candidate: candidate.clone(),
                        source: Source {
                            entry_id: candidate.id.clone(),
                            conversation_id: chat.id.clone(),
                            exchange_indices: vec![0],
                            at: 123,
                            mode: Mode::Correct,
                            snapshots: vec![Snapshot {
                                exchange_index: 0,
                                exchange: chat.exchanges[0].clone(),
                            }],
                        },
                        notices: vec!["合成案：実教材・実会話は使用していない。".into()],
                        reasons: vec![
                            ChangeReason {
                                path: "/meaning".into(),
                                reason: "顧客向けに意味を詳しくした合成理由".into(),
                                quotes: vec![Quote {
                                    exchange_index: 0,
                                    role: "user".into(),
                                    quote: "client email".into(),
                                }],
                            },
                            ChangeReason {
                                path: "/usage".into(),
                                reason: "使い方を明確にした合成理由".into(),
                                quotes: vec![Quote {
                                    exchange_index: 0,
                                    role: "assistant".into(),
                                    quote: "clear phrase".into(),
                                }],
                            },
                        ],
                        generated: Some(candidate),
                    });
                }
            }
            if material_detail {
                app.page = Page::Deck;
                app.selected = 0;
                app.deck[0].replacements = vec![
                    wordweave5::model::Replacement {
                        phrase: "strengthen".into(),
                        meaning: "合成の強化する意味".into(),
                        conditions: "合成の顧客向け業務メールで使う場合".into(),
                    },
                    wordweave5::model::Replacement {
                        phrase: "reinforce".into(),
                        meaning: "合成の補強する意味".into(),
                        conditions: "合成の長い文脈で意味の違いを確認する場合。".repeat(5),
                    },
                ];
            }
            if voice {
                app.input = Input::Voice;
            }
            if args.iter().any(|s| s == "--candidates") {
                cc.egui_ctx.data_mut(|d| {
                    d.insert_temp(egui::Id::new("preview-vocabulary-candidates"), true)
                });
            }
            if args.iter().any(|s| s == "--word-file-help") {
                cc.egui_ctx.data_mut(|d| {
                    d.insert_temp(egui::Id::new("preview-vocabulary-file-help"), true)
                });
            }
            if args.iter().any(|s| s == "--words-filled") {
                app.provided_words = "take\nlook forward to\nas soon as".into();
            }
            if args.iter().any(|s| s == "--speech-selected") {
                app.speech_selected = Some(super::audio_controls::SpeechButton::Toggle);
            }
            if args.iter().any(|s| s == "--finished") {
                app.start(5);
                if let Some(session) = app.session.as_mut() {
                    session.elapsed = Duration::from_secs(300);
                }
                if !empty {
                    app.grade(Grade::Good);
                }
                app.finish();
            }
            if feedback {
                app.revealed = true;
            }
            if path_error || path_guidance {
                app.message = "指定したCodex実行ファイルがありません。設定で実在するファイルを選ぶか、実行ファイル欄をcodexに変更してPATHから自動検出してください。".into();
                app.last_notification_alerts[1] = app.message.clone();
            }
            if path_guidance {
                app.open_codex_path_guidance();
            }
            if palette_preview || palette_saved {
                if page.is_none() {
                    app.page = Page::Settings;
                }
                app.begin_color_editor();
                let editor = app.color_editor.as_mut().expect("synthetic palette editor");
                editor.draft.page = wordweave5::store::TintChoice {
                    rgb: [0, 0, 255],
                    depth: 100,
                };
                editor.draft.input = wordweave5::store::TintChoice {
                    rgb: [255, 0, 0],
                    depth: 100,
                };
                editor.page_hex = "#0000FF".into();
                editor.input_hex = "#FF0000".into();
                editor.page_depth_text = "100".into();
                editor.input_depth_text = "100".into();
                if palette_saved {
                    app.save_color_editor()
                        .expect("save only synthetic palette");
                    app.notification_open = true;
                    app.message = "合成データの配色を保存した。".into();
                }
            }
            if daily_limit {
                app.progress.settings.ai_daily_limit = 1;
                app.progress.ai_calls.insert(today(), 1);
                assert!(
                    !app.reserve_generation(),
                    "synthetic daily limit must reject"
                );
                if daily_limit_after_jump {
                    // The actual click/recheck path is exercised in the headless UI test.
                    // Capture only its resulting view with isolated synthetic state.
                    app.page = Page::Settings;
                    app.settings_section = settings_ui::SettingsSection::Connection;
                    app.daily_limit_guidance = true;
                    app.daily_limit_focus_pending = true;
                    app.notification_open = false;
                }
            }
            if quote_long {
                app.notify_error(synthetic_quote_diagnostic(&app.deck[0]));
                app.notification_open = true;
            }
            if notice_structured {
                app.notify_material_diagnostic(synthetic_structured_notice(&app.deck[0]));
                app.notification_open = true;
            }
            if gfm_notice {
                app.notify_material_diagnostic(synthetic_gfm_notice(&app.deck[0]));
                app.material_notice.as_mut().unwrap().comparison_open = true;
                app.notification_open = true;
            }
            if gfm_chat {
                app.page = Page::Chat;
                if app.progress.chats.is_empty() {
                    app.progress
                        .chats
                        .push(wordweave5::chat::Conversation::new());
                }
                app.chat_selected = 0;
                app.progress.chats[0].complete(
                    "あなたの原文 **重要** は記号のまま。".into(),
                    "通常の重要と **重要**。\n\n| 番号 | 日本語 | English | コード | 補足 | 最終列 |\n| --- | --- | --- | --- | --- | --- |\n| 一 | 長い日本語の合成セルを繰り返して折返しを確認する | supercalifragilisticexpialidocious | `a\\|b` | 合成の補足説明を折り返す | 横スクロール終端① |\n| 二 | 末尾まで到達するための合成行 | synthetic ending | `tail` | 二行目の補足 | 横スクロール終端② |\n\n回答末尾GFM🦊".into(),
                    wordweave5::execution::Execution::default(),
                ).expect("synthetic GFM chat");
            }
            if gfm_receipt {
                app.page = Page::Chat;
                if app.progress.chats.is_empty() {
                    app.progress
                        .chats
                        .push(wordweave5::chat::Conversation::new());
                }
                app.chat_selected = 0;
                app.notify_material_registered("clarity".into());
            }
            if args.iter().any(|s| s == "--notice") {
                app.notification_open = true;
            }
            if let Some(state) = &qwen_state {
                app.page = Page::Deck;
                app.selected = 0;
                app.deck[0].example = super::qwen_reading_ui::preview_data::REFERENCE.into();
                app.deck[0].base = "within".into();
                if state == "settings" || state == "connections" || state.starts_with("probe-") {
                    app.page = Page::Settings;
                    app.settings_section = super::settings_ui::SettingsSection::Connection;
                    app.qwen_settings_focus = state == "settings";
                } else {
                    app.qwen_dialog = Some(super::qwen_reading_ui::synthetic_dialog(
                        &app.deck[0],
                        state,
                        args.iter().any(|s| s == "--qwen-tail"),
                    ));
                }
                cc.egui_ctx.set_zoom_factor(qwen_scale);
            } else {
                cc.egui_ctx.set_zoom_factor(if small { 1.6 } else { 0.8 });
            }
            if args.iter().any(|s| s == "--backup-restore") {
                let backup = root.join("backup");
                app.progress
                    .chats
                    .push(wordweave5::chat::Conversation::new());
                app.storage
                    .as_ref()
                    .expect("synthetic store")
                    .save(&app.progress)
                    .expect("seed synthetic progress");
                app.export_backup_to(&backup).expect("synthetic export");
                app.prepare_restore_from(backup)
                    .expect("synthetic restore preview");
            }
            Ok(Box::new(Capture {
                app,
                output,
                frames: 0,
                qwen_zoom: qwen_state.as_ref().map(|_| qwen_scale),
                qwen_navigate: qwen_state.as_deref() == Some("connections"),
                qwen_editor_preview: qwen_state
                    .as_ref()
                    .filter(|state| state.as_str() == "settings" || state.starts_with("probe-"))
                    .map(|state| (state.clone(), args.iter().any(|s| s == "--qwen-tail"))),
                speech: args.iter().any(|s| s == "--speech"),
                speech_playing: args.iter().any(|s| s == "--speech-selected"),
                word_file_help: args.iter().any(|s| s == "--word-file-help"),
                media_check: chat_media_entry
                    || chat_media_ink
                    || chat_media_exit
                    || chat_media_table,
                material_scroll: material_scroll
                    && (material_review || material_detail || material_mode),
                material_context,
                material_context_tail,
                notice_scroll: quote_long_scroll,
                notice_buttons: if material_context {
                    vec!["生成時の固定会話を展開"]
                } else if notice_structured && notice_raw {
                    vec!["引用と元の回答を確認", "原文を表示"]
                } else if notice_structured && notice_compare {
                    vec!["引用と元の回答を確認"]
                } else {
                    vec![]
                },
                notice_button_index: 0,
                notice_button_position: None,
                notice_button_pressed: false,
                notice_finished_frame: None,
                notice_body_scroll: notice_structured && notice_compare,
                notice_end_scroll: notice_structured && notice_end || gfm_notice_end,
                notice_tail_visible: false,
                notice_tail_marker: if gfm_notice_end {
                    "原文末尾GFM🦊"
                } else {
                    "固定元発言の終端MARKER🦊"
                },
                gfm_table_right,
                gfm_table_reached: false,
                gfm_table_pointer: None,
                gfm_horizontal_hover_frame: None,
                gfm_horizontal_sent: false,
                gfm_table_seen: vec![false; "横スクロール終端②".chars().count()],
                gfm_marker_since: None,
                gfm_capture_mask: None,
                gfm_capture_target: None,
                palette_preview,
                media_resize: chat_media_resize.then_some(MediaResizeCheck {
                    drag_distance: if small { 80.0 } else { 300.0 },
                    start: egui::Pos2::ZERO,
                    initial_width: 0.0,
                    released_width: None,
                }),
            }))
        }),
    )
}

struct Capture {
    app: WordApp,
    output: PathBuf,
    frames: usize,
    qwen_zoom: Option<f32>,
    qwen_navigate: bool,
    qwen_editor_preview: Option<(String, bool)>,
    speech: bool,
    speech_playing: bool,
    word_file_help: bool,
    media_check: bool,
    material_scroll: bool,
    material_context: bool,
    material_context_tail: bool,
    notice_scroll: bool,
    notice_buttons: Vec<&'static str>,
    notice_button_index: usize,
    notice_button_position: Option<egui::Pos2>,
    notice_button_pressed: bool,
    notice_finished_frame: Option<usize>,
    notice_body_scroll: bool,
    notice_end_scroll: bool,
    notice_tail_visible: bool,
    notice_tail_marker: &'static str,
    gfm_table_right: bool,
    gfm_table_reached: bool,
    gfm_table_pointer: Option<egui::Pos2>,
    gfm_horizontal_hover_frame: Option<usize>,
    gfm_horizontal_sent: bool,
    gfm_table_seen: Vec<bool>,
    gfm_marker_since: Option<usize>,
    gfm_capture_mask: Option<Vec<bool>>,
    gfm_capture_target: Option<PathBuf>,
    palette_preview: bool,
    media_resize: Option<MediaResizeCheck>,
}

struct MediaResizeCheck {
    drag_distance: f32,
    start: egui::Pos2,
    initial_width: f32,
    released_width: Option<f32>,
}

impl eframe::App for Capture {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.app.backup_restore.is_some() {
            eframe::App::raw_input_hook(&mut self.app, ctx, input);
            return;
        }
        self.app.settings_zoom_input(ctx, input);
        if self.material_scroll && (self.frames == 8 || self.frames == 12) {
            let rect = if self.app.page == Page::Deck {
                ctx.screen_rect()
            } else {
                ctx.memory(|memory| memory.area_rect(egui::Id::new("教材の根拠と差分を確認")))
                    .unwrap_or_else(|| ctx.screen_rect())
            };
            let fallback = rect.left_top()
                + egui::vec2(
                    rect.width()
                        * if self.app.page == Page::Deck {
                            0.72
                        } else {
                            0.5
                        },
                    rect.height()
                        * if self.app.page == Page::Deck {
                            0.72
                        } else {
                            0.45
                        },
                );
            let pointer = ctx
                .data(|data| {
                    data.get_temp::<egui::Rect>(egui::Id::new("material-change-list-viewport"))
                })
                .filter(|_| self.app.page == Page::Chat)
                .filter(|pane| pane.is_positive() && ctx.screen_rect().contains(pane.center()))
                .map(|pane| pane.center())
                .unwrap_or(fallback);
            input.events.push(egui::Event::PointerMoved(pointer));
            input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(
                    0.0,
                    if self.app.page == Page::Deck {
                        -180.0
                    } else {
                        -220.0
                    },
                ),
                modifiers: egui::Modifiers::NONE,
            });
        }
        if self.notice_scroll && (self.frames == 8 || self.frames == 12) {
            let rect = ctx
                .memory(|memory| memory.area_rect(egui::Id::new("notification-details-v2")))
                .expect("synthetic quote notification window");
            let pointer = rect.left_top() + egui::vec2(rect.width() * 0.55, rect.height() * 0.45);
            input.events.push(egui::Event::PointerMoved(pointer));
            input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -220.0),
                modifiers: egui::Modifiers::NONE,
            });
        }
        if self.notice_button_index < self.notice_buttons.len() {
            if let Some(pos) = self.notice_button_position {
                input.events.push(egui::Event::PointerMoved(pos));
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: !self.notice_button_pressed,
                    modifiers: egui::Modifiers::NONE,
                });
                if self.notice_button_pressed {
                    self.notice_button_index += 1;
                    self.notice_button_position = None;
                    self.notice_button_pressed = false;
                    if self.notice_button_index == self.notice_buttons.len() {
                        self.notice_finished_frame = Some(self.frames);
                    }
                } else {
                    self.notice_button_pressed = true;
                }
            } else if self.frames > 4 {
                let area = if self.material_context {
                    ctx.data(|data| {
                        data.get_temp::<egui::Rect>(egui::Id::new(
                            "material-change-detail-viewport",
                        ))
                    })
                } else {
                    ctx.memory(|memory| {
                        memory.area_rect(egui::Id::new("notification-details-material-v1"))
                    })
                };
                if let Some(rect) = area {
                    let pointer = rect.center();
                    input.events.push(egui::Event::PointerMoved(pointer));
                    if !self.material_context || self.frames % 4 == 0 {
                        input.events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(
                                0.0,
                                if self.material_context { -12.0 } else { -120.0 },
                            ),
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                }
            }
        } else if self.notice_end_scroll
            || self.notice_body_scroll
                && self
                    .notice_finished_frame
                    .is_some_and(|finished| self.frames <= finished + 4)
        {
            if let Some(rect) = ctx.memory(|memory| {
                memory.area_rect(egui::Id::new("notification-details-material-v1"))
            }) {
                let pointer = rect.center();
                input.events.push(egui::Event::PointerMoved(pointer));
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(
                        0.0,
                        if self.notice_end_scroll {
                            -1800.0
                        } else {
                            -150.0
                        },
                    ),
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        if self.material_context
            && self.notice_finished_frame.is_some()
            && self.gfm_marker_since.is_none()
            && self.gfm_capture_target.is_none()
        {
            if let Some(rect) = ctx.data(|data| {
                data.get_temp::<egui::Rect>(egui::Id::new("material-change-detail-viewport"))
            }) {
                input.events.push(egui::Event::PointerMoved(rect.center()));
                if self.frames % 4 == 0 {
                    input.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -12.0),
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
        }
        if self.gfm_table_right
            && !self.gfm_table_reached
            && self.gfm_capture_target.is_none()
            && (8..=500).contains(&self.frames)
            && self.gfm_marker_since.is_none()
        {
            let viewport = gfm_visible_area(ctx, &self.app);
            if self
                .gfm_table_pointer
                .is_some_and(|pointer| !viewport.contains(pointer))
            {
                self.gfm_table_pointer = None;
                self.gfm_horizontal_hover_frame = None;
            }
            if let Some(pointer) = self.gfm_table_pointer.filter(|_| !self.gfm_horizontal_sent) {
                input.events.push(egui::Event::PointerMoved(pointer));
                if self
                    .gfm_horizontal_hover_frame
                    .is_some_and(|frame| self.frames > frame)
                {
                    input.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(-500.0, 0.0),
                        modifiers: egui::Modifiers::NONE,
                    });
                    self.gfm_horizontal_sent = true;
                } else {
                    self.gfm_horizontal_hover_frame = Some(self.frames);
                }
            } else if self.frames % 4 == 0 {
                let pointer = if self.app.page == Page::Chat {
                    (viewport.width() > 1.0 && viewport.height() > 1.0).then_some(viewport.center())
                } else {
                    Some(
                        ctx.memory(|memory| {
                            memory.area_rect(egui::Id::new("notification-details-material-v1"))
                        })
                        .expect("synthetic GFM notification window")
                        .center(),
                    )
                };
                if let Some(pointer) = pointer {
                    input.events.push(egui::Event::PointerMoved(pointer));
                    input.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -10.0),
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
        }
        let Some(check) = &mut self.media_resize else {
            return;
        };
        // Exercise egui's actual edge-drag path in the isolated native capture.
        input.events.retain(|event| {
            !matches!(
                event,
                egui::Event::PointerMoved(_)
                    | egui::Event::PointerButton { .. }
                    | egui::Event::PointerGone
            )
        });
        if self.frames == 8 {
            let rect = ctx
                .memory(|memory| memory.area_rect(egui::Id::new("ファイル・音声・手書きを添付")))
                .expect("media dialog");
            check.initial_width = rect.width();
            check.start = rect.right_center() - egui::vec2(1.0, 0.0);
            input.events.push(egui::Event::PointerMoved(check.start));
        } else if self.frames == 9 || self.frames == 11 {
            let pressed = self.frames == 9;
            let pos =
                check.start - egui::vec2(if pressed { 0.0 } else { check.drag_distance }, 0.0);
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        } else if self.frames == 10 {
            input.events.push(egui::Event::PointerMoved(
                check.start - egui::vec2(check.drag_distance, 0.0),
            ));
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(zoom) = self.qwen_zoom {
            if ctx.zoom_factor() != zoom {
                ctx.set_zoom_factor(zoom);
                ctx.request_repaint();
            }
        }
        // Exercise the real navigation after startup zoom/font layout settles.
        if self.qwen_navigate && self.frames == 3 {
            self.app.go_to_qwen_settings();
        }
        // Do not consume editor focus/scroll requests in the initial native
        // sizing viewport. The first real layout starts after zoom settles.
        if let Some((state, tail)) = &self.qwen_editor_preview {
            if self.frames == 3 {
                self.app.qwen_settings = Some(super::qwen_settings::synthetic_editor(
                    self.app.qwen_store.clone(),
                    state,
                ));
                self.app.qwen_settings_focus = false;
            }
            if *tail && (3..=8).contains(&self.frames) {
                if let Some(editor) = self.app.qwen_settings.as_mut() {
                    editor.preview_tail = true;
                }
            }
        }
        if self.speech {
            egui::TopBottomPanel::bottom("status").show(ctx, |ui| self.app.status_summary(ui));
            self.app.speech_panel(
                ctx,
                &media::PlaybackSnapshot {
                    loaded: true,
                    can_seek: true,
                    position_seconds: 2.8,
                    duration_seconds: 12.0,
                    rate: 1.0,
                    playing: self.speech_playing,
                    ..Default::default()
                },
            );
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("読み上げ操作の表示確認（模擬状態・音声再生なし）");
            });
        } else if self.word_file_help {
            egui::CentralPanel::default().show(ctx, |ui| self.app.words_page(ui));
        } else {
            self.app.update_ui(ctx);
        }
        if self.notice_button_index < self.notice_buttons.len()
            && self.notice_button_position.is_none()
            && !self.notice_button_pressed
        {
            self.notice_button_position = visible_notice_button(
                ctx,
                self.notice_buttons[self.notice_button_index],
                self.material_context,
            );
        }
        if self.material_context
            && self.notice_finished_frame.is_some()
            && self.gfm_capture_target.is_none()
        {
            let marker = if self.material_context_tail {
                "固定回答の末尾。"
            } else {
                "明確な表現"
            };
            let visible = ctx
                .data(|data| {
                    data.get_temp::<egui::Rect>(egui::Id::new("material-change-detail-viewport"))
                })
                .is_some_and(|viewport| {
                    visible_notice_glyphs_in_layer(
                        ctx,
                        marker,
                        viewport,
                        Some(egui::LayerId::new(
                            egui::Order::Middle,
                            egui::Id::new("教材の根拠と差分を確認"),
                        )),
                    )
                    .into_iter()
                    .all(|seen| seen)
                });
            if visible {
                self.gfm_marker_since.get_or_insert(self.frames);
            } else {
                self.gfm_marker_since = None;
            }
        }
        if self.notice_end_scroll {
            self.notice_tail_visible |= visible_notice_row(ctx, self.notice_tail_marker);
        }
        if self.gfm_table_right {
            let viewport = gfm_visible_area(ctx, &self.app);
            if self.frames >= 8 && self.gfm_table_pointer.is_none() {
                self.gfm_table_pointer = visible_gfm_header(ctx, viewport);
            }
            let visible_now = visible_notice_glyphs(ctx, "横スクロール終端②", viewport);
            let new_glyph = visible_now
                .iter()
                .zip(&self.gfm_table_seen)
                .any(|(visible, seen)| *visible && !*seen);
            if new_glyph {
                let since = *self.gfm_marker_since.get_or_insert(self.frames);
                if self.frames >= since + 3 && self.gfm_capture_target.is_none() {
                    let complete = visible_now
                        .iter()
                        .zip(&self.gfm_table_seen)
                        .all(|(visible, seen)| *visible || *seen);
                    let target = if complete {
                        self.output.clone()
                    } else {
                        self.output.with_file_name(format!(
                            "{}-part{}.png",
                            self.output.file_stem().unwrap().to_string_lossy(),
                            self.gfm_table_seen.iter().filter(|seen| **seen).count() + 1
                        ))
                    };
                    self.gfm_capture_mask = Some(visible_now);
                    self.gfm_capture_target = Some(target);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                }
            } else {
                self.gfm_marker_since = None;
            }
        }
        if let Some(check) = &mut self.media_resize {
            if self.frames >= 11 {
                let width = ctx
                    .memory(|memory| {
                        memory.area_rect(egui::Id::new("ファイル・音声・手書きを添付"))
                    })
                    .unwrap()
                    .width();
                let released = *check.released_width.get_or_insert(width);
                assert!(
                    released < check.initial_width - check.drag_distance * 0.5,
                    "native capture must actually shrink the dialog: {} -> {released}",
                    check.initial_width
                );
                assert!(
                    (width - released).abs() <= 1.0,
                    "dialog grew while idle: released={released}, frame={}, width={width}",
                    self.frames
                );
                if self.frames == 71 {
                    eprintln!(
                        "native resize verified: {} -> {released}, idle 60 frames, final {width}",
                        check.initial_width
                    );
                }
            }
        }
        for event in ctx.input(|i| i.events.clone()) {
            if let egui::Event::Screenshot { image, .. } = event {
                let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
                let target = if self.gfm_table_right {
                    self.gfm_capture_target
                        .take()
                        .unwrap_or_else(|| self.output.clone())
                } else {
                    self.output.clone()
                };
                image::save_buffer(
                    &target,
                    &bytes,
                    image.width() as u32,
                    image.height() as u32,
                    image::ColorType::Rgba8,
                )
                .expect("save screenshot");
                if self.gfm_table_right {
                    if let Some(mask) = self.gfm_capture_mask.take() {
                        for (seen, visible) in self.gfm_table_seen.iter_mut().zip(mask) {
                            *seen |= visible;
                        }
                        self.gfm_table_reached = self.gfm_table_seen.iter().all(|seen| *seen);
                        self.gfm_marker_since = None;
                        if !self.gfm_table_reached {
                            continue;
                        }
                    }
                    assert!(
                        self.gfm_table_reached,
                        "native GFM preview did not reach the table's last column"
                    );
                }
                if self.palette_preview {
                    // Screenshot is already saved; discard only this isolated fixture's draft
                    // so the normal unsaved-palette close guard does not block the capture exit.
                    self.app.cancel_color_editor();
                }
                if self.media_check {
                    self.app.annotation = Default::default();
                    self.app.exit_media_requested = false;
                }
                if self.app.backup_confirmation_open() {
                    self.app.cancel_backup_confirmation();
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        self.frames += 1;
        if self.material_context
            && self.gfm_capture_target.is_none()
            && self
                .gfm_marker_since
                .is_some_and(|since| self.frames >= since + 8)
        {
            self.gfm_capture_target = Some(self.output.clone());
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        if self.frames
            == if self.material_context {
                512
            } else if self.media_resize.is_some() {
                72
            } else if self.gfm_table_right {
                512
            } else if self.material_scroll
                || self.notice_scroll
                || !self.notice_buttons.is_empty()
                || self.notice_end_scroll
            {
                24
            } else {
                8
            }
        {
            assert_eq!(
                self.notice_button_index,
                self.notice_buttons.len(),
                "native notice preview did not complete comparison/raw click"
            );
            if self.notice_end_scroll {
                assert!(
                    self.notice_tail_visible,
                    "native notice preview did not visibly reach fixed-source tail marker"
                );
            }
            if self.material_context {
                assert!(
                    self.gfm_capture_target.is_some(),
                    "native fixed conversation did not visibly reach its Markdown marker"
                );
            } else if !self.gfm_table_right {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
            }
        }
        if self.gfm_table_right
            && self.frames >= 512
            && !self.gfm_table_reached
            && self.gfm_capture_target.is_none()
        {
            self.gfm_capture_target = Some(self.output.clone());
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        ctx.request_repaint();
    }
}
