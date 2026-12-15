# 第4段階4B　保存済み試行からのQwen評価

2026-12-15。計画者指定Xによる4A実装前の先行設計である。[計画](stages-1-5.md) 4B、[仕様](spec.md) AH-AC01、02、04、07–09、11、14–17、[設計](design.md) §§6、10–11、[4A](jobs-stage4a-design.md) を適用する。**実装開始は第2段階・I5・C1の合格と4A成立後**である。実行model/effortと開始・終了usageは未取得である。配布や実送信の許可を含まない。

## 1. 所有と既存境界

既存の `ReadingController::prepare` は `PreparedId{owner,generation,serial}` と非公開の `EvaluationSnapshot` を作る。`human_send` はそのまま非同期実行を開始する。現状の `QwenDialog::dispatch_frame` は保存を待たず、`close` はworkerを取り消す。通常版の保存済み評価は以下の順で接続する。`HistoryJobs`、`SavedTrial`、`HistoryWorker`、`SaveAttempt` は4A案、下表の新規名・後述の追加APIは今回の案である。実装前に4A確定名へ合わせる。

| 順序 | 本体担当ファイル | 独立作者の対象 |
| --- | --- | --- |
| B-D 入力・資格情報 | `tools/qwen-audio/src/audio.rs`、`credentials.rs`（同階層） | 同crate専用試験各1本。既存decoderと接続の不透明な比較 |
| B-W 結果と根拠 | `src/audio_history/store.rs`、`src/audio_history/mutation.rs` | 同階層の新 `advice_mutation_tests.rs`。旧要求回復と新要求の原子性 |
| B-C 確認・送信権 | `src/qwen_reading.rs`、新 `src/qwen_reading/saved.rs` | 同階層の新 `saved_tests.rs`。同意、取消し、送信回数 |
| B-J 保存・回復 | `src/audio_history/jobs.rs`、新 `src/audio_history/jobs/advice.rs` | 同階層の新 `advice_tests.rs`。実I2故障と再起動 |
| B-H 実owner | `src/app/history_jobs.rs`、`src/app.rs`、`src/app/qwen_settings.rs`、必要時 `src/app/backup_ui.rs` | `src/app/history_jobs_tests.rs`。接続世代・非表示・終了・復元 |
| B-U 画面 | `src/app/qwen_reading_ui.rs`、`src/app/history_jobs.rs`、必要時 `src/app.rs` | `src/app/qwen_reading_tests.rs` と必要な同file内既存fixture。実操作と旧経路遮断 |

各行は直列で独立作者A、実装X、実行R、独立レビューXとする。試験登録と同一file変更は順次引き渡す。manifest変更なし。試用版の専用資格情報・送信制約・旧処理、単独ツールの動作を維持する。

## 2. 保存済み入力と毎回の同意

1. `HistoryJobs::prepare_advice(saved)` は4Aの排他・復元予約を確認し、workerで `load_saved` により最新Active、head、`TrialId`、原音bytes・長さ・hash、参照全文・hashと版を照合する。未保存・破損・未知版・ごみ箱・未解決の同試行書込みでは拒否する。ローカル解析の成功は条件にしない。4Aの `decode_observed` はPCMを返すため、B-Dに `AudioInput::decode_for_saved_evaluation(bytes: Vec<u8>, cancel: &CancellationToken, deadline: Instant, work_root: &Path, buffer_budget: usize, allow_copy: &mut dyn FnMut(u64) -> bool) -> (Result<AudioInput, SafeError>, bool, bool)` を追加する。4Aの管理された復号・上限・停止証拠を共用し、元bytesを保持した型を一度だけ構築する。4Aと同じD外保有分控除、3GPコピー直前のL/Wによる許可、停止・cleanup警告の順序と実残留再計上を適用する。実送信は `AudioInput::bytes()`、再生は `playback_wav()` とする。元pathや再生用WAVから入力を作り直さない。
2. `ReadingTarget::new` には保存済み試行ID、固定版、固定本文を渡す。既存の `set_validated_audio` と `prepare` を使う。新規入力画面での選択・録音・教材差替え・失効は旧確認を無効にする。履歴からの再評価は別targetとし、現教材の編集・削除が過去本文を変えない。再評価、再表示後の新規確認、確認内容の変更では新しいPreparedIdを発行する。
3. 接続は通常版の `WORDWEAVE_QWEN_CREDENTIAL_TARGET` だけから取得し、`ApiHost::parse` の既存6地域・公式Workspace限定、`Connection::with_host` の異なる宛先での鍵再利用拒否を保つ。`QwenConnectionEditor::save` の永続化成功時に同一hostの鍵更新も含め、host共通のchecked接続世代を進める。`finish_qwen_settings` の画面終了だけから変更を推定しない。別経路の `ReadingController::save_settings` を使う場合も同じ成功通知を通す。保存失敗で接続・既存確認を変更せず、編集中は送信不可、成功時は旧確認を失効する。世代overflowは送信拒否である。
4. `Connection::same_credentials(&self, other: &Self) -> bool` はcrate内でcanonical hostと不透明なkeyを照合し真偽だけを返す。`EvaluationSnapshot.connection` はprivateである。保存済み経路では確認準備時に同一storeから取得した一つの `Connection` を `EvaluationSnapshot::new` に渡し、その不透明なcloneを `PreparedAdvice` から送信権へ一緒に移す。実送信直前に同一storeから読直してこのcloneと比較し、読取失敗・削除・同一hostの鍵変更も拒否する。送信権の消費・失効時に照合用cloneを破棄する。鍵のexport、hash保存、資格情報の自動移行を行わない。設定変更と送信確定の競合はhost内で直列化し、送信要求の受理後から開始判定まで設定保存を受け付けない。外部の資格情報更新をOS横断で排他できるとは主張しない。
5. `PreparedAdvice` は非Cloneの一回限りの値で、試行head・原音/参照hash、入力・接続世代、`PreparedId`、実際のpreviewとsnapshotを保持する。確認画面には試行、固定音声の由来・形式・長さ・再生、固定参照全文、Alibaba Cloud、用途、指定model/effort、結果をこの試行に保存する旨を示す。正確なhostは接続設定に限定する。既存previewの「この評価画面のみ」という文は保存済み経路に流用しない。`Button`・`UiControls` で文字を両軸中央に置き、狭幅・拡大時は一列で全文scroll、キーボードで確認・取消し・再試行へ到達できるようにする。
6. 確認を描画した後の別操作「今回の音声と英文を送信」だけを受理する。`claim_advice(id)` でowner・世代・serial・表示対象と接続を再確認し、privateな `Prepared` を一度だけtakeする。同frameでは取消し・対象変更・閉鎖を優先し、連打・キー持越し・別owner・古いIDを拒否する。未送信の確認を隠した時は送信権を破棄する。通常版の `QwenAction::Send` から `human_send` への直接到達をなくす。旧controller単体試験の成功経路を保ち、通常版の画面・ショートカット・再試行には未保存の送信入口を残さない。

## 3. Sending、実送信、終端

- B-Jの `begin_advice` は確認時刻と新RunIdを固定する。`AdviceRun` はschema 1、同じtrial・audio・reference、`Sending + SendCertainty::NotSent`、開始時刻、終了・結果・失敗なしとする。`confirmation` は順序固定した版付きの確認記録（試行と版、原音/本文hash、表示した説明・形式・長さ、宛先識別、指定model/effort、今回のID・確認日時）のSHA-256である。`destination` はcanonical hostのSHA-256による固定識別子とする。`AdviceVersions.provider` はprovider契約版と `REQUESTED_MODEL/REQUESTED_EFFORT` を識別できる固定表記、`prompt/parser` は現行契約の明示版とし、変更時は更新する。失敗runにも指定値を残す。秘密値、鍵由来の指紋、元path、設定draft、HTTP本文は履歴・ログ・backupへ出さない。
- 4AのWで `AddAdviceRun` を独立した操作IDで永続化する。`publish` だけでは送信不可である。今回の明示操作に由来する未消費の権限と、commit後の読戻しで同一Active・同一run・同一入力・確認の一致が揃った時だけ `dispatch_once` を許す。過去のreceipt・`AlreadyCommitted` の再処理・保存だけ再試行・回復・復元から権限を作らない。書込失敗や確定不明時は権限を失効し、送信0回とする。保存済みSendingは実送信の証拠にならない。
- B-Cは既存 `SendGate` と `GatedTransport` を共用し、`cancelled || started` なら内側を呼ばない。実送信直前の資格情報再照合をworkerで終え、取消しと `started=true` を同じlock下で直列化する。lockをawaitに持ち込まない。`qwen_audio::evaluate` の既存HTTPS・SSE・180秒・応答検証・反射鍵拒否を通し、`Transport::send` は一権限につき高々一回とする。開始前の拒否を `evaluate` の一般的な通信失敗だけで送信済み扱いにしない。ネットワークや課金のexactly-onceは保証しない。
- B-Hでは4Aの `HistoryJobs` に非Cloneの送信権、gate、token、workerと結果を持たせる。B-Cの保存済み経路は専用worker上でTokio runtimeを作り `block_on(evaluate(...))` 後に同じworkerでruntimeを終了してからjoinする。旧ダイアログの `shutdown_background` や画面の有無を停止証明に使わない。UIには再描画と対象処理の取消しを残す。writerを占有する区間だけ4Aの自動保存延期・手動操作拒否を適用し、通信待ち中はwriterを保持しない。
- 戻りを採用する直前に `TrialId, RunId, input hash, generation, Active` と元のSendingを再照合する。inputは原音と固定参照の両方である。表示先変更だけでは世代を変えず、元の試行へ保存する。失効した戻りを新画面・別試行に載せず、同じrunの取消し終端は別に確定する。`gate.started` 前の取消し・準備失敗なら `Failed/NotSent`、開始後の取消し・timeout・通信・認証・応答不正なら `Failed/MayHaveBeenSent` とする。`FailureDomain::Advice` と既存 `ErrorCode` に対応する短い固定codeを使い、原因と送信確実性を別表示する。停止や開始の証拠欠落で未送信と断定しない。

## 4. 結果・保存失敗・回復

`evaluate` が検証した `EvaluationResult` だけを `AdviceResult` に写す。`feedback` の本文、聞取り、長所、改善の引用・観察・練習、評価不能理由、指定値、返却model/effort、usageの各Optionを保持する。欠落は「未取得」である。`AdviceResult::validate` と `results::check_advice_result` で形式・固定本文との対応を検査する。

| 応答 | `AdviceRunState` と `AdviceAssessment` | 同じRunIdの `MatchEvidence` |
| --- | --- | --- |
| 評価済み | `Assessed` | `AiAssessed` |
| 参照不一致 | `ReferenceMismatch` | `AiMismatch` |
| 評価不能 | `Unassessable` | `AiUnassessable` |

- 上記だけ `ResponseReceived` と結果Blobを持つ。`src/audio_history/compare.rs` は `trial.match_evidence` から助言を選ぶ。新規 `HistoryMutation::CompleteAdviceRun{target,run}` を成功3分類専用に設け、`mutation.rs` のaffected・target・payload・validate・planで扱う。既存 `advice_change` のSending→同一run終端検査を共用し、予定する根拠は上表の `run.state` と `run.id` だけから決定的に生成し、結果と同一TrialRevisionに一度だけ追記する。旧 `AddAdviceRun` の計画、旧intentのrequest hash・planned rootと旧履歴を変更しない。失敗・中断は `AddAdviceRun` で根拠なしとする。
- `store.rs::classify_with_reader` と `checked_old_plan_with_reader` はpayloadなしでも元のbaseから `planned_root` と順序付き `planned_objects` を再計算する。`mutation.rs::recovery_plan` では結果の `BlobRef` を必須とし、`allow_missing` で `recovery_payload` が `MissingObject` のときだけ `append_payload` に `None` を渡して参照位置を保つ。未確定の結果実体が欠ける場合は `PayloadMissing` とし、予定した根拠・結果を公開せず、比較にも採用しない。実体があれば長さ・hash、`decode::<AdviceResult>`、`check_advice_result` で固定本文の引用と状態・分類の一致を検証する。不一致・破損は欠落に読み替えず拒否する。
- 受理直後に `ReceivedUnsaved` としてhostに保持し、結果JSON・終了日時・RunId・終端用操作IDを固定する。4AのWで容量を再検査し、同じ試行・runを読戻してから保存成功を示す。組立て失敗も受理済み結果を残す。保存だけ再試行は同じ要求の `prepare/resume`・receipt確認だけで、接続準備・復号・解析・POSTを呼ばない。commit後cleanup失敗を未保存に戻さない。新しい評価は別RunId・新しい確認で旧版を残す。
- 隠す操作では開始済みjobと保存を継続する。取消し、終了確定では4Aと同じ世代失効・停止確認・commit照合を行い、課金や遠隔停止を保証しない。終了取消しでは処理を継続する。結果未保存なら該当試行・助言と保存済み範囲を示し、終了取消し／保存だけ再試行／破棄して終了を分ける。保存競合時は既確定を優先し、破棄対象を拡張しない。
- 起動・復元後に残るSendingは `NotSent` が格納されていても送信・結果不明と表示する。4Aの `resolve_interrupted` で全ページの同試行の回復候補を調べ、結果の明示回復を優先する。保留・競合・破損では根拠やheadを変更しない。明示解決後だけ `Interrupted/MayHaveBeenSent` を同RunIdで保存する。自動再送、復元による同意再生、別runへの結果流用は行わない。
- 実ownerを4Aの `observe_history_jobs` へ接続し、準備中・確認中・送信・未回収・未保存・回復中はBlocked、接続漏れ・別scope・停止証拠欠落・世代異常はsticky Unknown優先とする。予約中の開始を拒否し、予約前後と適用直前の再観測でABAを検出する。保存済み表示だけならReady候補である。5Aには `HistoryReader::read_advice` から試行・Run版、固定入力、日時、送信確実性、返却値、検証済み助言、版・根拠を渡す。本人確認との競合・過去の不一致を後発肯定で消さず、本人の振り返り・ローカル指標・Qwenを別表示する。教材・成績・Codexへ反映しない。

## 5. 独立受入

隔離Storage、合成音声と教材、偽CredentialStore、`Transport` mock、固定時計・ID、ラッチ、4Aのwriter故障注入を使う。送信回数は内側Transportで測り、実資格情報・実通信は使わない。

| ID | 期待値 |
| --- | --- |
| B01 | 保存前、破損・未知版・trash、別owner・旧ID、入力差替え、宛先変更、同一host鍵更新、読取失敗、同frame取消しはPOST0。設定保存失敗で旧接続不変。明示操作1回の要求を復号して保存済み原音・固定全文・宛先・指定値を照合する。連打でも1回、再評価は別確認後だけ合計2回 |
| B02 | Sendingのintent・publish・commit前後で停止し、確定前POST0、失敗後保存だけ再試行でも0。gate前後の取消しで0/1とNotSent/MayHaveBeenSentを照合する。timeout、切断、認証拒否、応答不正を別分類し、自動再送0 |
| B03 | 3分類、欠落metadata、失敗を再openし、結果と一致根拠の同時可視性・重複0・既存不一致維持を確認する。旧要求を同じplanned rootで回復する。秘密sentinel反射を拒否し、履歴・intent・backup・エラー・ログに鍵や生HTTP本文を残さない |
| B04 | 受理後に容量・書込・commit確認・finishで故障させ、未保存表示と同一操作の保存だけ再試行、確定後の警告を区別する。3分類ごとに未格納の結果を用い、`AfterIntent` 直後の再openで元のplanned root・順序付きobjectsが一致し、`PayloadMissing` で結果・根拠とも未公開と確認する。異なるpayloadは拒否し、同一payloadを `read_recovery_request` に補充して同じ操作IDで `resume` し、結果・根拠各1件、追加POST0、既存原音と解析不変。再起動・復元のSending単独と回復可能な終端の両方で自動書換え・再送0 |
| B05 | 五条件を一つずつ変えた遅延結果の拒否、隠す・別試行表示中の正常保存、終了3択、未回収・未登録・予約中・回収後の復元判定を実ownerで観測する。試用版の専用target・送信制約、通常版の旧直接送信遮断、長文・狭幅・拡大・keyboardを確認する |

以上は静的設計である。実装、runnerによる検証、実機UI・通信品質・配布判断は未実施である。

## 6. 4A接続後に確定した保存と送信の境界

- B-Wでは `src/audio_history/jobs.rs` と `jobs/interrupted.rs` にも新しい終端要求の対象・回復・読戻しを接続する。中断解決を経ずに成功終端だけを通常回復から公開しない。
- B-Cでは、保存した試行の確認表示と確認記録に同じ保存先の説明を使う。認証情報の再読失敗や変更の拒否理由は送信を試みた処理に閉じて保持する。通信層が返す汎用の失敗だけから送信の有無を決めない。開始済みか取消済みの送信許可は再使用できない。
- B-Jでは `src/store.rs` の既存の排他区間で、今回の新規書込み、公開の成功、公開直後の検査の成功、保存内容の読戻しを区別する。書込みに失敗したと報告された場合、後で確定を確認できれば保存済みデータを保持する。送信権は付与しない。既存の履歴保存が再試行で以前の確定を返す挙動は保つ。
- 4Aの中断解決は対象の種別を区別する。解析の処理中と助言の送信中をそれぞれ照合し、復旧できる結果があれば利用者の確認を経て同じ操作だけを完了する。結果の本体が欠けている場合は一致する実体の補充を要する。送信中の記録だけから未送信と断定しない。明示的な中断確定では送信された可能性を残す。B-Uでも助言と解析の復旧対象を区別する。
