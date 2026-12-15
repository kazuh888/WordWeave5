# 第4段階4A　保存済み試行とローカル解析

2026-12-15。担当は計画者指定X。本文は[段階計画](stages-1-5.md)の4Aに限る内部設計である。[仕様](spec.md) AH-AC01–06、08–10、11–16の関連部分、[設計](design.md) §§4–9、[既存実装計画](implementation.md) I6、[復元境界](runtime-ready.md)、[固定Praat](design-i5.md)、[第3段階](praat-stage3-design.md)を前提とする。**第2段階と第3段階の完了、独立横断C1合格、親の担当別引継ぎが実装の前提**である。本書は先行静的照合であり、実装・配布・実機合格の承認ではない。実行model/effort、開始・終了usageは未取得である。

## 1. 所有と順序

下表の新規名・署名は提案である。既存名の前提は後述する。各行は前行を取り込んだ状態で直列に引き継ぐ。計画の独立作者A・実装X・実行R・独立レビューX、Pre/Postと通常版・early-trialの検証条件を維持する。manifest統合だけはAである。ファイル内の試験登録は本体担当、試験本体と期待値は独立作者が所有する。

| 単位 | 本体の所有ファイル | 独立試験の入口と境界 |
| --- | --- | --- |
| M | root `Cargo.toml` と必要な `Cargo.lock` のみ | 既存 `acoustic-analysis` の `default-features=false` を保ち `features=["praat"]`、`uuid` v4を有効化する。root locked解決、両構成・既存crate単独のfeature境界を確認する。`practice-history` の通常依存で `serde_json/float_roundtrip` は既に有効である。Praatの入手・配置・設定保存はしない |
| D | `tools/qwen-audio/src/audio.rs`、`tools/qwen-audio/src/audio_backend.rs`、`tools/acoustic-analysis/src/praat.rs` | 各crateの専用試験各1本。PCM範囲・jobsの3GP作業先・復号の共通期限・停止証拠、Praatのwait未確認の読取のみ。C1後のAPIを確認し既設なら再利用する |
| W | `src/store.rs`、`src/audio_history.rs`、新 `src/audio_history/jobs.rs` | 同階層 `jobs_tests.rs`。固定入力、保存・回復・重複・容量・同じ操作の再実行。実I2 writerと隔離Storageで確認する |
| L | `src/audio_history/jobs.rs`、新 `src/audio_history/jobs/local.rs`、必要時 `src/assets.rs` のWindows CNG逐次hash補助 | 新 `jobs/local_tests.rs`。Savedからの復号、Runningの永続化、解析と結果の分離、局所的な故障注入。既設 `results.rs` の検証は変更しない |
| H | `src/app.rs`、`src/app/backup_ui.rs`、新 `src/app/history_jobs.rs` | 新 `src/app/history_jobs_tests.rs`。実WordAppによる登録、回収、復元・終了と未採用結果。既存の終了発行箇所にも変更を要する場合はHの終了部分だけ別単位にし、`ViewportCommand::Close` 全呼出しの経路証拠を残す |
| H-P | `src/app.rs`、`src/app/history_jobs.rs`、`src/app/backup_ui.rs` | Hの試験へ追記。writer占有から回収までの自動保存延期と排他、手動保存・export拒否を確認する |
| H-P1 / H-P2 | P1は `src/app/settings_edit.rs`、`src/app/color_theme.rs`。P2は `src/app/chat_ui.rs`、`src/app/chat_media.rs`、`src/app/conversation_trash.rs` | 各単位でHの試験へ追記。共通判定を通らない直接保存と未保存入力を個別に確認する。P→P1→P2はUの有効化前に直列で揃える |
| U | `src/app/qwen_reading_ui.rs`、`src/qwen_reading.rs`、`src/app/history_jobs.rs`、必要時 `src/app.rs` | 新 `src/app/history_job_ui_tests.rs`。選択時原音、確認と取消し、保存だけ再試行、表示を閉じた後の完了、ローカル送信0。4Bへ渡す前の状態を固定する |

Mのfeature統合は実行許可とは別である。`qwen-audio` とtokio-utilはWindows限定の既存依存である。`jobs` の入口は `cfg(all(windows, not(feature = "early-trial")))` で構成する。試用版では新規記録、解析、履歴経由の送信、復元後の起動を追加しない。既存の試用版復元・外部送信制約を維持する。第5段階の一覧・比較・再生は別所有である。

## 2. 境界と状態

`wordweave5::audio_history::jobs` はlib側に新設する。`WordApp` はbin側なので両者を渡る型・操作だけを `pub` とする。次の署名は契約の要点であり、保存成功や実行権を表す値を外から任意構築できないようにする。

- Wの `HistoryWorker::for_store(&Storage) -> Result<HistoryWorker, HistoryError>` はlib内限定の `Storage::try_clone_for_history(&self)` で元の `dir` と `_lock.try_clone()` を取得する。元と同じlockを維持し、別のrootを開かず、公開Cloneや外部への可変Storage貸出を設けない。試用版には生成入口を作らない。`HistoryWorker` は1処理で使い切る。UI threadではhash・復号・全件走査・子待ち・保存を行わない。
- Wの `SaveDraft` は選択時入力の所有値、`SaveAttempt` は `OperationId`・基点root・`FrozenHistoryRequest` を固定した値、`SavedTrial` はreadback済みの `TrialId`・head・原音/参照hashである。`freeze(draft)`、`persist(&mut self, &SaveAttempt, &AtomicBool)`、`load_saved(&self, &TrialId)`、`recover_page(&mut self, Option<&OperationId>)` を分離する。永続化の戻りは `Committed`、`NeedsDuplicateConfirmation`、`CancelledBeforeCommit`、`Unconfirmed`、`Failed` を区別し、後片付け警告を別に返す。試行とrunで同じ保存処理を使う。`SavedTrial` の保持だけで後続処理を許可しない。
- Lの `prepare_local(&mut self, &SavedTrial, &JobControl) -> Result<StartedLocal, LocalStop>` は原音検証・復号・Running保存までである。`measure_local(StartedLocal, Option<PathBuf>, &JobControl) -> LocalCompletion` は解析と回収だけを行い、結果commit権を持たない。`terminal_attempt` が同じrunの終端保存要求を構築する。`StartedLocal` は非Cloneで、直前照合済みrun・PCM・deadlineを持つ。`LocalStop` もRunning確定済みならその識別子を返す。`JobControl` は処理別 `CancellationToken` とcommit用 `AtomicBool` を共有し、明示取消しで両方に通知する。失効後に取消終端を書く操作には新しい保存用flagを使う。
- Hの `WordApp.history_jobs: HistoryJobs` だけが処理を所有する。`start_save(draft, then_analyze)`、`start_analysis(saved)`、`retry_save()`、`cancel_current()`、`poll_history_jobs()`、`observe_history_jobs(&self)` と終了確認を用意する。`JoinHandle` を所有し、`is_finished` 後のみUIでjoinし採用する。処理単位の開始・採用はUI threadの一箇所に集める。1件、待ち行列なし。準備・保存・復号・実行・終端保存・回復を通じて二重起動を拒否する。試験のラッチ以外でUIからjoin待機しない。
- 保存状態は「入力あり → 保存中 → 保存済み / 未保存 / 確定確認中」、解析状態は「未実行 → 原音の確認中 → 実行記録を保存中 → 解析中 → 結果保存中 → 保存済み / 計算済み・未保存」とする。取消要求中、失敗、時間切れ、中断を別表示する。保存済み原音を解析失敗で未保存へ戻さない。初回「保存して解析」だけが、同じ入力世代で保存成功したときに一度解析へ続く。取消し・失敗・回復・保存だけ再試行・再起動・復元では継続要求を消費し、解析も送信も起動しない。

## 3. 入力と保存　AH-AC01–04、11–14

1. `QwenDialog::accept_recording` は非空 `Recorder::finish` のWAVを使い、既存partial警告を `CaptureWarning::PartialRecording` に残す。`poll_audio` のファイル入力は検査した `AudioInput` を使う。`raw_audio` は変換後の再生用WAVや受理失敗時の値を持ち得る。`ReadingController::selected_audio(&self) -> Option<AudioInput>` を追加し、受理済みのArc共有cloneだけを渡す。成功したsetと同じ世代にorigin・warningを結び、差替え・clear・target失効で古い資格を無効にする。拡張子だけで形式を決めず、3GP/3GPPの共通検査結果は既存wire形式に対応させる。元pathは再読しない。
2. 保存開始時に現Entryの `completed()` と `target_id/target_version` を照合する。`SourceTag` はhost、教材ID、固定された直列化版のSHA-256とし、本文はそのまま `hash_reference` を使う。`FrozenInput` の原音は `AudioInput::bytes()` の長さとhash、`info()` のrate・ch・frames、形式、由来、警告で固定する。別教材を開いても開始済み入力の向け先は変わらない。既存strict PCM16とcodec検査、6MiB・60秒・8–48kHz・1/2ch、録音UI30秒、非空参照10,000 scalar以下を維持する。
3. 本人・日時を未確認なら `PracticeClaim::Reference` とする。明示確認時だけ `Practice` に実施日時と時差、両確認時刻を記録する。`RecordedAt` はUTCミリ秒と実offsetを保存し、保存日時・保存順と分ける。`CaptureProfile` は任意入力4項目と確認日時を保存し、`hash_capture` で版を求める。空欄や未確認条件を既知と偽らない。目標操作は範囲外で新規は `goal: None`。既存の固定情報を再生成しない。試行・実行・操作の各IDは独立したUUID v4を各型の `parse` に通し、時刻・ID供給を試験で固定可能にする。
4. 作成は `HistoryMutation::CreateTrial` と原音payload一つを `FrozenHistoryRequest::new` で固定する。`DuplicateConfirmationRequired(ids)` はintent保存前に返る。参考音声を含め同音源の既存試行と件数を表示し、明示承認後だけ `DuplicateConfirmation{original,matches,confirmed_at}` と該当する `duplicate_confirmed` をそろえる。確認前の要求を新たに凍結し直し、実際に書いた要求とは操作IDを共用しない。対象集合・版・入力変更なら旧確認を流用しない。既存intentの内容変更は拒否する。
5. 処理開始前に `HistoryWriter::quota()` の保持量、追加見込、保存先・保持範囲を提示する。2GiB、80%警告、ごみ箱・未参照object・intent・work残留を含める。追加見込は重複を考慮し、見積を予約として扱わない。`prepare` は既にintentを書くので見積のために呼ばない。正確な上限はwriterの `quota_plan`、publishとcommitの検査に委ね、ちょうどの成功経路を残す。外部work作成も事前に現在量と必要上界を検査し、上限を越える書込みを行わない。新たな容量確保のために既存記録を消さない。

### Wの書込み・回復手順

- `store::ProgressHistoryHead` の `CommittedHistoryHead::read_current` で最新を得る。`HistoryReader` と `ReadSession::document/trial` でroot→該当 `TrialHead.document` → `TrialRevision` を検証し、`HistoryReader::read_original` で実bytesを照合する。欠損、未知版、診断のある読取り、trash、版・入力不一致では新規実行を拒否する。他の検証可能な結果の閲覧は残す。
- `HistoryWriter::new(&mut storage,&ProgressHistoryHead,HistoryQuota::v1())` の `prepare(op,base,&request)`、同じwriterで `publish(&prepared)` を行う。writerのborrowを終えて `Storage::commit_history(&published,Some(cancel))` を呼ぶ。別writerの `confirm_committed` または `AlreadyCommitted` のreceiptと最新head・対象の再読で確定する。`finish(&committed)` の失敗は保存成功と分離する。`BeforeIntent` 以前の失敗は同じ操作でprepare、既存intentが一致する時は `resume(&op,&request)` を使う。BusyやConflictを無条件に新IDで再送しない。公開済みobjectだけで成功表示しない。
- commit競合時はreceiptを優先する。`HistoryCommitOutcome::CancelledBeforeCommit` と確定済みを区別し、読戻し不能は確定確認中として再照合以外を止める。元の要求を保持し、再照合で同じ操作の確定が確認できれば完了扱いにする。`Storage::save_progress` は最新rootを維持する既存経路を使い、UIで反映するのは最新確認済み `progress.audio_history` だけである。古いProgress全体を戻さず、未保存設定・学習進捗を変えない。
- 再起動時は `recover(after)` の32件単位と `next_after` を利用する。`AssociationReady` と `PublishedUncommitted` は元の操作・不足内容を表示し、人が選んだときだけ `read_recovery_request(&op,payloads)` と `resume` で同じ保存を行う。`AlreadyCommitted` は再適用せず確認、`OriginalMissing/PayloadMissing` は同一hashと長さの実payloadなしに進めない。`Conflict/Damaged` と診断は書換えを拒否する。復旧候補を自動削除しない。Runningだけを回復しても実行権を生成しない。

## 4. 原音から解析・結果保存まで　AH-AC01、05、06、08–10、14

### DとLの処理順

1. 最新のSaved・ActiveをWで再照合し、同じ原音bytesからのみ復号する。`AnalysisRun` はRunning作成時点でPCM hashを必須とする。復号とhashは入力確認であり、解析本体とPraatの版検査を含む外部解析はRunningのcommit・読戻し後に限る。`AudioInput::decode_observed(bytes: Vec<u8>, cancel: &CancellationToken, deadline: Instant, work_root: &Path, buffer_budget: usize, allow_copy: &mut dyn FnMut(u64) -> bool) -> (Result<(AudioInfo, &'static str, Vec<u8>), SafeError>, bool, bool)` は検証済みinfo・wire形式・ヘッダを含まないPCM16 LEを返す。後二値は順に当該 `DecoderTrace::stopped()` とこの処理だけの `cleanup_warning`（残留または削除未確認でtrue）である。失敗時も両値を返し、既存の全体警告を消費して代用しない。Lで復号開始前に確定した絶対期限（全体60秒）をRunning保存・Praat・cleanupまで引き継ぎ、各境界で残時間を検査する。停止確認は時間切れでも省略しない。
   - Dは `decode_tracked` の入力・形式検査と `audio_backend::decode` を共通化し、jobs専用の内部引数 `Option` で期限・作業先・buffer予算・許可関数を渡す。既存の読込・復号入口は `None` で現行の作業先と15秒を保持し、4Aと4Bのjobsだけ `Some` とする。`decode_input` にはその期限 `outer: Option<Instant>` を渡す。RIFF直読と3GPの一時コピーでも前後で期限・取消しを確認し、期限超過のPCMを採用しない。
   - Lはhost 64MiBからUI共有分などD外の同時保有分をcheckedで引き `buffer_budget` を渡す。Dは移譲された `bytes.capacity()` を含めた直接所有の同時割当てをその残額かつ64MiB以内に制限する。許可関数実行中のinventory読戻しはL側で別途同時保有量を検査し、走査用bufferを子起動前に解放する。
   - 実判定が3GP/3GPPの場合、Dは検証済み絶対 `audio-history/work` に `tempdir_in` と `create_new` で専用dirと空の `input.3gp` を作る。親・作業先のlink/reparse・差替えを拒否し、旧入口のOS tempへ逃がさない。開いた空fileを走査可能に保ち、最大6MiBの `bytes.len()` をu64で `allow_copy` に渡す。`write_all` 直前に1回だけ同期呼出し、他形式は0回とする。falseなら `AudioIo` で書込み・子起動0、Lは捕捉した `HistoryError` を優先表示する。trueでも戻った時点で期限・取消しと同一作業先を再確認する。
   - L/Wは同じStorageのlockと1件排他下で、事前とこの呼出し時に保存済み形式・実bytes数、`recovery::guard`、`inventory(storage,HistoryQuota::v1())`、work配下の通常file合計を照合する。`ledger.retained_bytes + 追加分 <= 2GiB`、`work実量 + 追加分 <= 64MiB` の両方をcheckedで満たす場合だけ許す。workは既にretainedに含まれる。`residual_bytes` にはwork外もあるためworkは `recovery::metadata` と同じ安全判定で別集計する。空fileは残留0 bytes、子dirとfileは `ENTRY_CAP` に各1件である。事前は未作成親も含めて件数を見込み、作成後は再加算しない。走査失敗・超過は拒否する。
   - Dは全子停止確認後のみ自分のコピーを削除し、停止不明ならTempDirの自動削除も止める。警告は停止証拠と分ける。L/Wは失敗・部分書込みを含め終了後に実残留を再計上し、次の復号・Praat開始前にも再検査する。未停止・未確認のまま次へ進めない。
   - `decode_input` で既存の `local = Instant::now() + Duration::from_secs(15)` を一度だけ作り、`outer.map_or(local, |d| d.min(local))` をffprobeとffmpeg両方の `run` と監督ループへ渡す。probe後の再設定を禁止する。両子とも `run` 入口に加えコマンド構築後の `supervise_tracked` 呼出し直前（その先頭が `command.spawn()`）にも取消しと `now >= deadline` を検査する。未生成なら `Cancelled` または `AudioDecodeTimeout` でspawn数を増やさず、生成後の超過は既存kill・waitと全子のtraceを保つ。既存の監督単体試験が直接 `supervise_tracked` に渡す起動後timeoutの検査は維持する。
2. RIFFは既存parse時に確定したdata範囲からPCMを取り出す。圧縮音声は既存backendの検証済みPCMをmoveし、jobsでは `pcm_wav` や再生用Arcを作らない。選択WAVの固定44byte飛ばしや、6MiBを越え得る再生WAVの原音入口への再投入をしない。rate・ch・frames・形式・`frames*ch*2` を検査し、ch順を保ったlittle endian PCM16のhashを取る。`DecoderIdentity` は実際の経路名、qwen-audioのcrate版（同crateで `env!("CARGO_PKG_VERSION")` を公開）、実物に結び付いたbinary hashだけを保存する。内蔵PCM経路では実行中hostの検証可能なEXEをストリームでhashする。既存外部decoderは実行バイナリのhashを返さないので不明時 `None`、実ツール版を推定しない。既存比較の `Condition::DecoderBinary` を保ち、未知経路を既知系列に混ぜない。PCM 11,520,000 bytes、mono 23,040,000 bytes、解析作業buffer合計64MiB。原音や再生WAVの不要な複製を解放し、所有しているPCM等の分を差し引いた予算を渡す。
3. `HistoryMutation::AddAnalysisRun{target: TrialTarget{id,expected:head.document},run}` で `schema_version=1`、新 `RunId`、trial、audio/pcm hash、decoder、`AnalysisProfile::v1()`、開始時刻を揃え、`Running` の `ended_at/result/failure` は全て `None` とする。Wで確定するまで `analyze` も `PraatBackend::new` も0回である。commit前の取消しは原音保持で停止、commitと競合しRunningが確定済みなら測定せず取消終端を保存する。Running保存の再試行だけでは測定を開始しない。
4. Praat指定なしは `MissingPitchBackend` を使う。指定は利用者がファイル選択した絶対pathをセッション内で保持し、開始時に固定する。`PATH`、環境変数、作業ツリーのprobe、同梱候補を探索せず、自動取得・別版への切替えをしない。試験専用 `WW_TEST_PRAAT_EXE` も製品入力には使わない。`PraatConfig{executable,work_root}` のwork_rootはlock下の絶対 `audio-history/work` とし、`recovery::guard` と同じ親・reparse確認を作成前後に行う。専用子dir、EXE・script・親pin、版とhash、512MiB child・64MiB work・出力上限・自分の子の停止はC1確定版の `PraatBackend::new(config,deadline,cancel)` と `extract` に委ねる。[第3段階の固定値](praat-stage3-design.md)を第二の定数表に複写しない。
5. `PcmView::new`、`AnalysisRequest`、残時間を設定した `AnalysisLimits::v1()` で `acoustic_analysis::analyze` を1回呼ぶ。`PitchBackend` の薄い委譲でextractのdeadlineを元の期限以下に制限する。初期化失敗のうち `BackendUnavailable/BackendFailed/InvalidOutput` は同じkindを返すbackendで既設 `measure::extract_pitch` に渡す。無指定・短音・無声も既存の欠測理由と結果状態を保存する。`Cancelled/TimedOut/ResourceLimit/InvalidInput/UnsupportedProfile` は全体停止である。終了時にも期限・取消し・回収を確認し、途中値を採用しない。`praat::reap_unconfirmed() -> bool` は既存private `process::reap_unconfirmed` の読取専用転送とする。`take_praat_cleanup_warning()` は処理所有者が終了時に一度回収し、失敗は別警告として残す。未回収と後片付け失敗は区別する。残留物を容量に含め、所有と停止が証明できる領域だけを回収する。名前のprefixだけで起動時に掃除しない。
6. 戻りは `TrialId, RunId, input hash, generation, Active` の五条件と元のRunningを照合してから採用する。入力は原音hash、固定参照hash、PCMとrunの不変項目を照らす。`AnalysisReport::validate`、6,001 frame・2MiB上限、`results::check_analysis_result` を経てJSONを一度だけ確定し、`BlobRef` とpayloadを一致させる。`Complete/Partial` のみ結果あり、`Failed/TimedOut/Cancelled/Interrupted` は結果なし、`FailureDomain::Analysis` と固定短縮codeあり。全終端は開始以後の確定終了日時を持つ。時刻逆転で架空の時刻を捏造しない。原音の収録警告と条件不明は `TrialRevision.input`、engine・品質・欠測はreportに保存し、表示で併記する。
7. Running作成とは別の操作IDで同じ `RunId` の終端を保存する。最新headから再取得したtargetでWを使い、競合時に別試行や旧revisionへ書かない。`ComputedUnsaved` はreport・同じrun・保存要求をhostが保持し、保存前の組立てに失敗した場合も計算結果を保持する。「保存だけ再試行」は同じ要求の照合・不足する保存処理だけである。解析・復号・POSTの呼出しを増やさない。取消し・エラー終端の書込失敗も未保存として別途示す。利用者による「再解析」は保存済み原音から新RunIdを発行し、旧版と試行数を維持する。

### 同時に保持する音声bufferの予算　D/L/U

64MiBは67,108,864 bytesである。下表の値は上限入力における主要payloadの設計値であり、実測値ではない。共有済みの同じArcの実体を一度だけ数え、別の割当ては同じbytesでも両方数える。`Vec` は `capacity() * size_of::<T>()`、再確保中は旧・新、`Vec → Arc<[u8]>` やLE変換中は変換元と先、他にpipe・ハッシュ・JSON・報告用一時bufferを同時区間ごとに加算する。checked演算で確保前に判定し、必要なら事前に容量を固定して実capacityを照合する。`read_bounded` の幾何増加や `read_to_end` の余剰をlenで代用しない。

| 区間 | 主要な同時保有量と解放点 |
| --- | --- |
| Uの圧縮音声選択・保存 | 原音Oは最大6,291,456、PCM Pは11,520,000、再生WAV Vは11,520,044 bytes。入力検証の変換中は最大 `2O + P + 2V` のpayloadが重なる場合も数える。採用後は `O+V` を基準とする。`poll_audio` の `playback_wav().to_vec()` 複製を圧縮経路で廃し、controllerとプレビューは `AudioInput` のArc共有cloneを参照する。保存時の原音payload複製は最大Oを別計上し、確定後に解放する |
| Dの再復号・LのPCM変換 | UIの `O+V` を保持したまま、保存済み原音の読戻しVec、probe出力、PCM Vec（上限検出分を含め最大 `P+4` を必要量とする）を数える。先に読戻し原音とprobeを解放し、LE→i16変換中は `O+V+2P` と余剰を計上する。Running保存前にLE元を解放する。Wの検証読戻しも同時に残す場合は別計上する |
| Lの解析・結果化 | `O+V+P+23,040,000 = 52,371,500` bytesがUI・PCM・monoの最大payloadである。残る14,737,364 bytesから余剰、Praat入出力・フレーム等を賄う。`AnalysisLimits.max_buffer_bytes` は外側で保有する分とbackend一時分を差し引く。monoを二重に引かず、不要なPCMを解放後にreport・JSON・保存用Arcの一時重複を数える |

選択差替え、同時再生、別試行の表示で別の実体を保持する場合も合算し、超過見込みの追加操作を開始しない。既存原音・未保存結果は保持する。上限ちょうどの合法な一件は、不要なコピーの廃止と処理順で成立させる。workのファイル量、子のメモリ、hostの割当量は別々に検証する。

## 5. 実owner・復元・終了　AH-AC08–10、15、16

### UIを待たせないwriter排他　H-P

`src/store.rs::acquire_progress_exclusion` はプロセス共通のblocking mutexである。UIでmutexを試しに取ったり、画面のボタン無効化だけに頼ったりしない。`HistoryJobs` が保存・回復・Running確定・終端保存などgateへ入り得るworkerをspawnする**前**に `writer_pending` を立てる。復号とRunning保存を一つのworkerで行う場合はその全区間を含める。処理成否、取消し、完了通知だけでは下ろさず、joinしてcommit状況を採用後に下ろす。spawn未生成確定時は同じ終了処理を通す。UI thread内の開始・手動操作判定を直列化し、workerが知らない間にgateへ進む経路を作らない。

- `tick` の20秒処理では `credit_time` の差分規則を維持する。`persist` 入口で `writer_pending` なら `dirty` を保ち、保存要求を `deferred_persist` 一つにまとめて戻る。`last_save`・保存成功・fatalを更新しない。pending結果の採用からの `persist` も同じ経路を通す。再描画、取消し、終了確認、媒体停止、worker回収を毎frame続ける。
- 手動操作用の `WordApp::ensure_progress_writer_available(&self) -> Result<(),String>` を共通化する。`import_deck`、`restore`、`export_backup_to`、`prepare_restore_from`、設定・色の保存、教材の削除状態変更、会話作成・削除、チャット録音・添付・注釈保存を含め `save_progress` や同じgateに至る全UI経路で、候補適用・ダイアログ破棄・ファイル作成前に判定する。競合は「履歴を保存中です。完了後にもう一度操作してください」とし、draft、録音、ink、登録提案と差分確認を保持する。延期した手動操作を自動実行しない。呼出し側で `persist()` の戻りを保存成功とみなす経路も先に拒否する。
- join後の最新root反映と同じframeに、次のwriterを発行する前に `deferred_persist` を一回だけ消費し、dirtyなら最新の通常Progressを既存 `persist` で保存する。`tick` と二重実行しない。未保存設定を含めず、通常の失敗時はdirty・既存の保存エラー処理を維持する。commitの確定読戻し不能やwrite停止時は解除・保存成功を偽らず、確認まで保留する。終了要求中も保留した通常保存の成否を確認する。

- Hで `WordApp` 作成時に専用ownerを一度だけ `Rc<RestoreRuntimeEvidence>` と同じscopeへ結ぶ。`RestoreRuntimeSnapshot.i6_not_installed` と固定trueを廃し、`HistoryObservation{owner,epoch,state}` を `observe_restore_owners` と `same_ready_state` の両方に組み込む。登録時のowner IDはhostでも独立に保持し、scopeの同一性とIDを観測ごとに検査する。通常版は未登録・別scope・別個体・世代overflow・停止証拠欠落でsticky Unknownとする。試用版のみ機能未搭載を型で表現する。読取観測はpoll、join、登録、警告消費を行わない。
- `host_transition()` と専用checked epochを開始予約、spawn成否、回収・採用、保存要求、失効、終了確認とその取消しで進める。処理generationと観測epochを分ける。登録・占有を先に実施し、spawn失敗は未生成が確定すれば入力・結果を残して失敗終端にする。終了通知やchannel切断をjoinの代用にしない。panicで子の有無や停止が不明ならlossを記録し、後発成功で修復しない。
- `Idle` と検証済みの保存済み表示だけならReady候補である。確認待ち・未保存入力・回復操作中・未採用完了・停止待ち・未保存結果・確定照合中・終了確認中はBlockedとする。単なる過去の中断表示・回復候補の一覧は実行中に数えない。decoder停止false、Praat wait未確定、証拠欠落は他のBlockedよりUnknownを優先し再実行も拒否する。`backup_confirmation_open()` 中は既存の排他を保ち、開始関数側でも予約を拒否する。予約前後と適用直前に同じ実ownerを再観測し、開始終了ABAも拒否する。復元成功後は旧表示用参照を失効し、新rootを読直す。失敗時は元データを保つ。exportは保存済み範囲だけで、未収録範囲の告知を維持する。
- 実jobを先に登録してからworkerを渡す。ダイアログを隠しても `WordApp::update_ui` で通常時の回収と必要な再描画を続ける。別試行表示中も元のrunへ保存し、現在の選択を乗っ取らない。明示取消しはその処理generationだけを失効し、tokenを通知して停止を待つ。取消前generationの遅延完了は表示にも次の保存にも採用しない。確定済みcommitは消さない。取消終端は失効済み計算値を利用せず、現行のActive・同じRunningに対する別の権限で書く。ごみ箱操作は将来の担当がこの停止境界を使う。
- `update_ui` のviewport closeで既存 `dialog.close()` より前に影響を確認し、`CancelClose` で終了を保留する。設定・チャット等の既存確認を飛ばさず、別の確認からの `Close` 再発行にも同じ検査を適用する。終了確認を取り消した時点でgenerationやtokenを変えない。未保存時は失われる試行・原音・結果と保存済み範囲を示し、「終了を取り消す」「保存だけ再試行」「破棄して終了」を分ける。保存失敗時は終了しない。終了確定時だけ新規受付を止め、取消要求、join、確定照合、必要な取消・中断終端の保存まで進める。明示破棄は指定済みの未保存範囲だけである。待機中に別の未保存分が発生したら再確認する。`on_exit` は最終防御であり、そこで初めて確認する作りにしない。
- **再起動・復元後**は生存ownerのない永続Runningを「中断（未確定）」、Sendingを「送信・結果不明」と表示する。実行権、旧世代、token、未保存メモリ、外部送信確認を再構築しない。自動でRunningを書換えると回復可能な結果intentの `expected` を壊す。強制終了でメモリ結果しかなかった場合は回復を約束しない。

### 中断記録を確定する操作　4Aから4B・5Aへの引継ぎ

`mutation.rs::SetTrash` は同じ試行にRunningまたはSendingが一つでも残ればBusyを返す。表示だけでこれを解除しない。W/Lに `resolve_interrupted(&TrialId, &RunId, resolution)` を設け、Hの回復操作としてUから明示的に呼ぶ。5Aの詳細でもこの操作を再利用する。移動UIを追加するのは第6段階以降である。

1. 対象に実owner・停止不明・未採用完了・未保存結果・確定照合中があれば先にその処理を解決する。復元予約中も操作できない。`recover(after)` の全ページを調べ、`recovery::read_intent` の操作ID、request、`mutation_json` と現headを照合する。`RecoveryCandidate` のみでは対象runを識別できない。同じ試行の別runを含め、head更新により失効する未適用要求も確認する。診断・破損・所属不明・確認後の変化は拒否する。
   - `HistoryWriter::recover` のページ走査を共用し、`inspect_interrupted` 用の内部経路だけで次の分離を行う。`RecoveryView.diagnostics` は操作IDを持たないため、返却後にConflictを種類や件数で除外しない。`classify_with_reader` で `checked_old_plan_with_reader` が元base・planned root・順序付きobjects・既存bytesを検証し、現rootの `receipt` が `Ok(None)` であると確認した後、現版での再計画前に当該操作を判定する。
   - `CreateTrial` 以外で対象の現headが存在し、`ReadSession::previous` を上限内で辿って同一TrialIdの厳密な祖先に `target.expected` と同一のBlobRefを確認した場合だけ、`mutation::recovery_plan` の `head.document == target.expected` を既に満たせない。今回の更新では失効しない旧要求として個別に分け、旧intent・objectと通常の回復一覧のConflict表示を保つ。全試行分の分離した操作ID・intent digest・対象headを別に保持し、`recheck` でも同一性を照合する。現在版に適用可能な要求は従来の確認対象である。別系譜・所属不明・receipt衝突・再計画失敗・走査中のroot変化・他の診断は従来どおり拒否する。
2. 結果の保存候補があれば、先に同じ操作の明示回復を提示する。成功または既確定なら再読して既存終端を優先し、Interruptedを重ねない。候補の保留・回復失敗・未解決の競合ではheadを変えない。回復を採用しない場合は該当する操作と、版更新後に旧要求をそのまま適用できなくなる範囲を示した明示選択を要する。元のobject・intentを削除しない。未確認の別候補は暗黙に失効させない。候補がなくても中断確定の明示操作を要する。
   - 一般の `recovery_attempt → persist` は原音の関連付け等に用いる。未確定の `AddAnalysisRun` 終端（4Bの助言終端も同様）はここから返さない。`confirm_interrupted` の `Recover(operation)` が非公開の構築処理で対象runと要求を確認し、必要な同一payloadもこの入口で補う。回復用attemptを `InterruptedResolution` 内に保持し、`resolve_interrupted` の全候補再照合を経てのみ保存する。通常処理中の同じ結果の保存だけ再試行は維持する。
3. `resolution` は確認時の試行head、run、対象候補の操作ID・request・状態と選択を結び、Wで保存直前に再照合する。生存ownerなし、停止証拠に異常なし、最新Activeかつ同一Runningの場合だけ、同じRunIdと元の不変項目を保ち、`AnalysisRunState::Interrupted`、終了記録日時、`failure=Some(Analysis, "interrupted")`、`result=None` で `AddAnalysisRun` を確定する。4BのSendingは同様に `AddAdviceRun`、`AdviceRunState::Interrupted`、`SendCertainty::MayHaveBeenSent`、`FailureDomain::Advice` とし、未送信と断定しない。復号・解析・POSTは0回である。中断終端自体の保存失敗は同じ操作の保存だけ再試行する。
   - `readback` はreceiptと検証済み最新headに加え、`read_analysis`（4Bは `read_advice`）で当該RunIdの実体を確認する。終端要求はrun全項目、結果参照と実体の検証が必要で、不在・異版・破損を確定扱いせず `finish` しない。旧Runningのreceiptに対して同じtrial・run・audio・pcm・decoder・profile・started_atの整合する終端を確認できれば、既存終端を閲覧用に返す。未確定に留めず、原音・結果の再保存や削除は行わない。検証可能な既存表示と今回の操作権は分け、receipt・再試行・回復から解析や送信の権限を発行しない。
4. 確定後は最新headで全runを再読する。残る未終端は別々に解決し、全て終端確定してから初めて将来の `SetTrash` が新しい `TrialTarget.expected` で実行可能となる。中断確定と移動は別操作であり、移動失敗ではActiveを維持する。既存のBusy判定や対象版照合は緩めない。

## 6. 表示と次段階の接点

Uでは既存音読準備画面に「保存」「保存して解析」と任意の「Praatを選択」を置く。参照全文・形式・長さ・原音の由来・保存先・容量・保持方針・警告が読めるようにし、準備、保存、解析、Qwenを別行にする。`ReadingController::new` の資格情報なしをローカル不可の理由にしない。`open_qwen_reading` の `ReqwestTransport::new` 失敗時もローカル準備を利用可能にし、失敗理由を表示し外部送信だけを無効化する。試用版経路は変更しない。ローカル処理から資格情報変更、接続テスト、送信確認、Codex、POSTへの呼出しを作らない。 圧縮入力の再生用共有値も `has_raw_audio`、再生、明示破棄、閉じる前後の観測対象に含める。既存の録音・拒否時のraw保持と初発lossを変えない。

状態はWordAppの常設導線から再表示できるようにする。保存済み試行の詳細を隠す操作と既存Qwen入力の明示破棄を混同せず、後者の告知・確認を維持する。処理中は対象と取消しを表示する。欠測なら理由、Rust指標は単位、デジタル無音は専用表記、低エネルギーは候補とする。日本語で「何を保存済みか、何が失敗したか、次に何ができるか」を示す。通知は一行要約とクリック可能な詳細を設け、秘密値・音声・参照原文・実pathをログに出さない。

`src/app/controls.rs` の `Button`・`UiControls` で通常ボタン・選択タブの文字を縦横中央にする。狭幅・拡大時は上下積み、全文折返しとスクロールを使う。キーボードで選択・取消し・再試行へ到達でき、Enterの持ち越しで重複確定や破棄をしない。縮尺別に無効表示、長い日本語、再表示・フォーカスを確認する。

4Bは `load_saved` から同一原音と固定参照を取得し、同じWの保存・Hの実ownerに `AddAdviceRun` と送信状態を追加する。`PreparedId`、接続・入力世代、毎送信の可視確認、`SendGate`、Sending確定前POST禁止、`ReceivedUnsaved` の保存だけ再試行、送信後不明の判定は4Bの独立受入である。4Aの保存・解析終了や画面再表示を送信同意に使わない。4A単独で新しい送信入口を公開しない。5Aは同じ読取り・中断表示・明示確定を使い一覧・版選択・本人確認・再生を追加する。複数runの追加を練習回数にしない。5BはI7の既存結果を使う。既存raw入力での送信が残る中間版はAH-AC04/07全体の合格対象外である。

## 7. 独立作者に渡す判定表

期待値は合成入力の既知bytes・独立hash、隔離したStorageの再open、実reader、固定時計とID、操作別カウンタで取る。`HistoryWriter::with_faults`、既存commit試験の注入境界、`PitchBackend` fake、worker開始・完了・適用直前のラッチを使う。試験専用の `cfg(test)` seamで工場・時計・停止証拠を差し替え、製品版から任意EXE・停止成功・commit成功を注入できる入口を作らない。時間待ちだけで順序を判定しない。

| ID・対象 | 最小の正例・負例と観測値 |
| --- | --- |
| J01 D/U・AC01–03 | 余分なRIFF chunk、非空partial録音、圧縮の原音と再生用WAV、選択後path差替え、教材変更。原音bytes・PCM・警告・固定文を別々に比較する。6MiB/60秒境界、超過・偽拡張子・不正・無効世代では保存0。資格情報なし、通信初期化失敗でlocal成功、外部送信0 |
| J01a D・AC01/09 | 既存入口はprobeとdecodeの共通15秒。新入口は外側が短い・長い両方でminを確認する。開始前・コマンド構築中の期限切れは生成0、probe後で期限切れは生成・wait各1、decode起動後に超過なら各2。ラッチで取消しも競合させ、wait不明は停止false、全体timeoutで部分成功0とする |
| J01b D/L/U・AC03/14 | 最大6MiBの合成圧縮原音→60秒48kHz stereoの復号fixtureで、選択から再読・変換・解析・保存まで実capacityと重複区間を記録し、各時点64MiB以内かつ成功を検査する。3GPは専用作業先だけにコピーし、容量ちょうど・超過、reparse、取消し、wait不明、削除失敗で作成数・残留量・再計上と次の開始拒否を検査する。D単体は許可関数の回数・引数・拒否で書込み0、実残留・警告・停止証拠と単独予算を検査する。L/Wは開いた空fileを含む実inventory、履歴とwork両上限の一致・+1、残留の二重加算なしを検査する。fake出力での上限試験と実codec検証を区別する |
| J02 W・AC04/12/14 | `BeforeIntent/AfterIntent/BeforeObject/AfterObject/BeforeClosure/AfterClosure`、commit前後、`BeforeFinish/AfterFinish` へ故障を入れる。再openしてhead・receipt・実原音・候補を確認する。原音のみから明示関連付けで1件、同一操作再試行も1件、未確定時に解析0。重複未承認・集合変更、時差、容量80%・上限・+1、writer競合、通常Progress保存交差でも既存記録を保つ |
| J03 L・AC01/05/06 | Runningの実読戻し前はPraat初期化・解析0、確定後は各最大1。無指定・異版・不正出力・無声・短音と正常trackでRust値、理由、版、状態、単位を再読する。全体invalid・timeout・cancel・資源超過はreport 0。共通期限、cleanup警告、wait未確認を別観測する |
| J04 W/L・AC08/10 | 終端の保存前、publish後、commit後確認で失敗させる。同RunId・同一JSON・同じ操作の保存だけ再試行、解析1・POST0、既保存原音不変。明示再解析でRunId二つ、旧結果不変、試行一つ。未保存のまま後続処理を自動開始しない |
| J05 H・AC08/09/15 | 復号中、Running commit前後、extract中、完了未採用、結果commit前後で取消しを競合させる。五条件の各一つだけを変えた遅延完了を拒否し、正しい別画面中の完了だけ元へ保存する。隠す・再表示、終了取消し・再試行失敗・明示破棄、強制終了後のRunningと回復可能な結果を確認する。再起動で自動解析・POST・候補上書き0 |
| J05a W/L/H・AC09/15 | 隔離Storageで強制終了・復元後のRunning、4BでSendingも用意する。回復候補を2ページ目にも置き、回復成功時は結果を優先、保留・差替え・未解決・中断保存失敗・他run未終端時は移動不可を確認する。明示解決後に同一RunIdのInterruptedを読戻し、解析・POST各0を確認する。既存writerで最新headの `SetTrash` 成功、旧head拒否・移動保存故障時のActive維持、原音と他結果の不変を検査する。旧結果を採らず中断確定後に再openし、旧intentのbytesと通常Conflict表示を保ったまま同試行の別runと別試行の解決を検査する。既失効と別の破損・未解決競合の混在、分離後の差替え、一般回復経由の未確定終端は拒否する。receiptのみ・終端異版の誤確定0、旧Runningに整合する終端の再表示と再保存・再実行0も確認する。移動UIは対象外 |
| J06 H・AC16 | 実constructorのIdleはReady、非表示・未回収・未保存はBlocked、未登録・別owner/別scope・overflow・停止不明はUnknown。初発lossを保持し、反復観測は不変。予約中開始、同数別owner、開始終了ABA、適用直前の変化で復元0。正常に保存・回収後の新予約は成功する。試用版の旧経路、履歴拒否と新入口不在も確認する |
| J06a H-P・AC08/09/16 | 実writerのgate保持中にラッチで止め、20秒経過したdirtyの複数tick、手動保存・export・設定・添付の直接呼出し、取消し・再描画がラッチ解除前に戻ることを検査する。通常保存0、dirty・入力維持、成功表示0。解除・join後に通常保存1、最新rootと学習差分保持、次tick追加0。spawn失敗、commit前後の取消し、通常保存失敗も分ける。試験には時間上限と必ず解放する後始末を置く |
| J07 U・AC01/04/08/09 | 狭幅と標準幅、複数zoom、長文・無効・警告・選択中・終了確認を合成eguiで確認する。保存失敗後に元画面を閉じてもhost側から同じ結果を救済できる。4Bへ実送信・資格情報を使わないmock観測を引き継ぐ |

未検証範囲はC1確定後の差分、Windows実行・停止、実機UI、実データでの精度、配布条件である。設計検査は参照文書・型・所有とMarkdownの静的照合に限る。各担当は確定したC1の公開APIと回収証拠を照合してから着手する。
