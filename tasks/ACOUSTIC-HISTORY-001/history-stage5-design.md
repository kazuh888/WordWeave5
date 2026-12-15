# 第5段階　音読履歴・再生・数値比較の内部設計

2026-12-16。計画者指定X。根拠は[段階計画](stages-1-5.md)、[仕様](spec.md) AH-AC01–02、04–13、14–17の該当部分、[設計](design.md) §§6・10、[I7](compare-design.md)、[4A](jobs-stage4a-design.md)、[4B](jobs-stage4b-design.md) である。**5Aは4BとI7成立後、5Bは5A成立後**である。通常版のみとし、試用版への入口追加、ごみ箱操作、目標管理、完全削除、単独ツール、自動採点は行わない。既存目標・振り返り・ごみ箱の情報は読取り対象である。実行model/effortと開始・終了usageは未取得である。

## 1. 担当と接点

`src/audio_history/jobs.rs` の `HistoryWorker`、`SavedTrial`、`PersistOutcome`、`src/audio_history/compare.rs` の `load_comparison`、`tools/practice-history/src/compare.rs` の `compare`、`src/media/speech.rs` の `SpeakerAttempt` 等を照合した。4A-H以降の `HistoryJobs`、`prepare_advice`、`decode_for_saved_evaluation` は先行設計名である。以下の追加型・関数・ファイルも提案であり、引継ぎ時に確定済みの同責務を再利用する。

| 単位 | 本体担当ファイル | 独立作者の担当 |
| --- | --- | --- |
| 5A-R 読取りと選択 | `src/audio_history/jobs.rs`、新 `src/audio_history/jobs/history.rs` | 同階層の新 `history_tests.rs` |
| 5A-C 本人・日時・例文 | 同 `jobs.rs`、`jobs/history.rs` | `history_tests.rs` の確認・故障群 |
| 5A-P1 出力の排他 | `src/app/backup_ui.rs`、`src/media/speech.rs`、`src/app.rs`、`src/app/audio_controls.rs` | 新 `src/app/history_playback_tests.rs`。共用Speakerと遅延合成の相互排他 |
| 5A-P2 既存操作の接続 | `src/app/chat_media.rs`、`src/app/qwen_reading_ui.rs`、`src/app/history_jobs.rs` | 同試験の添付・Qwen・再開経路。履歴再生入口の有効化前にP1と揃える |
| 5A-P3 原音再生と通知 | `src/media/speech.rs`、新 `src/app/history_playback.rs`、`src/app/history_jobs.rs`、`src/app.rs` | 同試験の再生世代・両handler・回収群。既存Speakerの試験用backendを再利用する |
| 5A-U 一覧・詳細・操作 | 新 `src/app/audio_history_ui.rs`、`src/app.rs`、`src/app/history_jobs.rs`、必要時 `src/app/qwen_reading_ui.rs` | 新 `src/app/audio_history_ui_tests.rs` |
| 5B-T 値と表 | `src/app/audio_history_ui.rs`、新 `src/app/audio_history_compare_ui.rs` | 新 `src/app/audio_history_compare_tests.rs` |
| 5B-G 描画と操作 | `src/app/audio_history_compare_ui.rs`、必要時 `src/app/audio_history_ui.rs` | `audio_history_compare_tests.rs` の描画・操作群 |

上から直列、同一file内の試験登録と試験本体を順次引き渡す。実装S、独立作者は5AがA・5BがS、実行R、独立レビューXを維持する。既存I7の条件判定・永続形式・依存設定を変更しない。

- **4A-Hへ**。`WordApp` が画面とは独立して、対象TrialId・RunIdごとの状態、非表示中の回収、保存だけ再試行、`SavedTrial` からの再解析・中断解決、最新root採用と復元失効を扱う。5Aの読取り・再生は非writer、確認保存はwriterとして同じ実owner管理に加える。登録前spawnを禁止し、未採用完了、停止待ち、未保存の確認入力、失効したworkerの回収中も復元を止める。未登録、世代overflow、停止証拠欠落はUnknownを優先する。閲覧だけの静止状態はReady候補である。
- **4Bへ**。履歴からは現在の教材Entryを要求せず、試行IDから固定原音・参照を検証して確認画面へ進める。毎回のPreparedId、接続世代、明示送信、Sending・ReceivedUnsaved・中断回復は4Bだけが所有する。入力検証と再生用 `AudioInput` 作成を、接続取得・確認生成・送信から独立して呼べるようにする。解析・再生・履歴の再表示から外部送信、接続テスト、資格情報の取得を開始しない。

## 2. 5A-R　固定rootと選択

5A-Rでlibに `HistoryWorker::history_view(&HistoryQuery) -> Result<HistoryViewModel, HistoryError>` と `history_detail(&DetailKey) -> Result<HistoryDetail, HistoryError>` を置く。`DetailKey` はroot、TrialId、head、対象の解析・助言RunIdを識別する。`HistoryDetail` は固定試行と要求した版の読取り結果・個別診断を分けて返す。同じlib内に `playback_input(&DetailKey, …)` を置き、4Bの資格情報を必要としない復号入口と両方の停止・警告情報を5A-Pに渡す。`Storage` 本体、任意path、任意の `BlobRef` をUIから指定させない。

1. `HistoryWorker::for_store` と同じlock下で、読取りworkerが `ProgressHistoryHead.read_current` から `Option<RootRef>` を固定する。`HistoryQuery` は表示世代、選択版 `BTreeMap<TrialId,RunId>`、比較条件の基準試行、今回、閲覧中の試行・版を持つ。処理の世代は表示世代と分ける。読取り完了時の現rootと要求世代を照合し、別rootや旧選択への結果を採用しない。保存成功・復元後は選択の所属を再検証し、旧再生許可・本人確認・送信確認を流用しない。取消し後も同期readerの停止をjoinまで追跡する。
2. 初回の選択候補は `ReadSession::document/trial` で同一rootを一度辿り、試行ごとに軽い表示項目と解析版の有無を得る。全原音・全Report・全助言本文を保持しない。**初期選択案**は解析Runが一件ならその一件、複数なら明示選択待ちとする。既に選んだ版は同じ試行の同じRunIdが残れば維持する。追加・失敗・取消し・中断・読取不能で別の成功版へ自動変更しない。Run選択なし、異なる条件、値の変わらない再解析も版一覧に残す。再解析を練習や点の追加として扱わない。
3. `load_comparison(&HistoryReader, root.as_ref(), &selected)` に全headの固定rootを渡す。読めないheadがある場合も成功した行を残す。`ComparisonLoad.duplicate_scope` をそのまま `CompareRequest` に渡し、`Incomplete` なら既知の個別値は残して点化しない。`unavailable_trial_count` と診断を別に示す。個別の解析・AI根拠の欠損、原音だけの欠損、累積予算到達を混同しない。`original_available=false` は原音を要する操作を止める。I7の判定に独自の除外条件を足さない。
4. 履歴だけの表示は `cohort=None, current=None` で始める。利用者が「この試行と同じ条件で比較」を選んだときだけ、基準行の `PreparedTrial::cohort()` を使う。`None` の理由を表示し、不明を一致扱いしない。一度 `current=None` で `compare(&load.trials, request)` を呼び、選択した今回が `points` に存在する場合だけそのIDを指定して呼ぶ。基準・今回が消えたら再選択を促す。異条件の詳細を開いても、選択系列や今回をすり替えない。 基準は `TrialId` だけでなく選択RunIdと当時の `CohortKey` のcloneを保持する。版変更・再読時に再取得した `cohort()` と比較し、不明・異なるキー・所属喪失なら基準と今回を外して再選択を促す。同じ試行の別engineを旧系列へ接続しない。同じ既知条件の別版は選択した一件に更新し、今回が引き続き `points` 内か再確認する。
5. `Comparison` は入力を借用する。workerで必要な `TrialSummary`、`rows` の理由・重複、`practice_order/reference_order`、`points`、`selection`、`excluded_count/reason_counts` を一つの所有値 `HistoryViewModel` に写す。キーの内部を復元せず、集計値や選択をUI側で再計算しない。比較条件・今回だけの変更では固定 `ComparisonLoad` を再利用できる。描画ごとの全件再読・ページごとの再集計を行わない。
6. 詳細は要求した試行headに対し `ReadSession::trial/previous` で所属・版・固定入力を確かめ、選択分だけ `HistoryReader::read_analysis/read_advice/read_reflection` で読む。現 `load_saved` は全closureと原音検証が必要なので、閲覧の前提にしない。不明版・破損は対象の診断を表示し、検証済みの他の結果を保つ。実行や保存には4A/4Bの厳格な再照合を通す。

### 期間選択

初期は「全期間」。開始日・終了日と共通のUTC時差（初期 `+00:00`、変更可）を明示し、両日を含める。選択時差で開始日00時以上、終了日翌日00時未満をUTCミリ秒へchecked変換し、存在しない日付・逆順・範囲外は理由を示して適用しない。行の保存済み時差・時刻値は変えない。期間は全headでI7を実行した後に表示へだけ適用する。練習一覧・点・表は `performed_at`、参考音声は `created_at` を使い「保存日時で絞込み」と明示する。

- 比較基準・今回・`selection` は全期間のままとし、範囲外の初回・前回・今回には「期間外」と日時を付ける。各再生と詳細表示を維持し、期間内先頭への置換や今回の自動選択をしない。範囲内0件なら「この期間に該当なし」と「全期間に戻す」を示す。
- 一覧とグラフの表示件数をそれぞれ全期間の同じ母集団の件数と併記する。`excluded_count`・理由別件数・読取不能数は全期間と明記し、期間外を除外理由に加えない。期間外の同一原音も重複判定に残す。

## 3. 5A-C　練習の確認と例文一致

`HistoryWorker` に `practice_attempt(saved, performed_at, self_confirmed_at, time_confirmed_at)` と `match_attempt(saved, heard, confirmed_at)` を追加し、`HeardOriginal` の対象をUI側で照合し、libには試行・版と固定入力hashを渡す。内部の `freeze_mutation` で `SaveAttempt` を作る。binへ任意mutationの作成権を公開しない。表示したheadと最新Active、原音、固定本文を再照合し、未解決の同試行の保存候補や実行中runを暗黙に失効させない。4Aの容量・保存・取消し・再試行を共用する。

- 話者本人と練習日時は別に確認する。年月日時分秒とUTC時差を表示して実在日時を検査し、`RecordedAt{utc_millis,offset_minutes}` に変換・検証する。取込時刻や現在の時差で穴埋めしない。双方の明示確認時だけ `PracticeClaim::Reference → Practice` の `ConfirmPractice` に両確認日時も入れる。既存Practiceの日時、入力・収録条件、本文、目標版は変更しない。未確認や取消しは参考音声のままである。
- 現 `confirm_duplicate` は `CreateTrial` 専用なので、同じroot・候補集合・元操作・hashの再検査を `ConfirmPractice` にも適用する。`NeedsDuplicateConfirmation` は自分以外の同一原音の全該当試行を提示し、承認後だけ `DuplicateConfirmation` と `duplicate_confirmed=true` をそろえ、新要求にする。集合変更・古い確認は拒否し、再集計はI7に任せる。
- 「この例文を読んだ」は原音を聴き返した本人が固定全文を見て明示する。下記の `HeardOriginal` と表示中の試行・原音・本文を照合し、`AddMatchEvidence{evidence: HumanConfirmed{at,audio,reference},…}` を保存する。話者・日時の確認や再生だけでは一致を記録しない。AIの肯定、不一致、評価不能、未読の根拠と本人の確認を併存表示し、競合を消さない。後発の肯定で不一致を解除しない。
- `readback` は通常のreceiptに加えて実claim、または確認済みの根拠が当該試行に追記されたことを検証する。失敗時は未保存表示と入力を保持し、旧表示を成功扱いで更新しない。確定した最新rootからのみ再投影する。

## 4. 5A-P　原音の再生と停止

1. 「初回」「前回」「今回」のボタンは `Comparison.selection` のIDを使う。前回なし、初回＝前回、初回＝今回を明記し、存在しない役割は再生不可とする。ほかの条件や参考音声は個別詳細から再生できる。押下時に役割をIDへ解決し、`PlaybackKey` に表示世代・再生世代・root・試行ID・head・原音BlobRef・参照hashを固定する。再生先を行番号、ファイル名や現在の教材から引き直さない。
2. 聴き比べの3本を先読みしない。異なる音声へ移るときは前の読込みを失効し、既存の音声・合成との排他を確認して先行再生の停止と解放を待つ。待機中は追加の再生を開始しない。4Aのworkerで対象Activeと固定参照、`read_original` による原音の長さ・hashを毎回確認する。4Bの保存済み入力専用復号を共用し、形式・rate・ch・frames・停止・後片付け結果を照合する。3GP作業先と `check_work_budget`、残留、共通期限は4Aと同じである。復号後・開始直前には要求世代と最新rootを再検査する。
   - P1/P2では `WordApp` ごとに `RestoreRuntimeEvidence` が再生予約を一つ持つ。UI threadで操作する `Rc<Cell<Option<u64>>>` を共有Speakerの `SharedSpeech` と同scopeに結び、Qwenは同じ登録済みevidenceから参照する。値は所有する履歴再生世代、未予約だけ `None` とする。正規の開始要求を受けたら先行音を止める前に予約し、`stop_speech` とQwenの `stop_playback`、`collect_retired`、登録済みwitnessで共用・Qwen双方のpending・引退を含めた解放を確認する。停止不能なら履歴の開始を拒否する。履歴workerはUIのRcを渡さず個別の取消しと開始権だけを受け取る。
   - 予約中は `check_speech_start` を通る発話・設定試聴・`play_asset`、`audio_controls` の再開、`QwenAction::Play` を実呼出し前にも拒否する。共用Speakerでは `say_at_rate`、`play_wav`、`resume`（pendingの `play_when_ready` 変更を含む）に加え、`snapshot → poll → install_playback` の遅延合成も対象とする。予約中のpendingは引退へ移し、player化も予約解除後の繰延再生もしない。停止・解放・観測は妨げない。既存操作と予約はUI threadで直列化し、未接続・別scope・世代不一致は許可しない。予約解除はUI所有者だけが同じ世代の最終回収後に行い、古い完了では解除できない。
3. `AudioInput` 一件のArc共有で済ませ、`playback_wav()` を借用する。`JobControl::new` の外部保有量に表示中の音声を含める。現Hの `RETAINED_AUDIO_LIMIT` は原音・再生用の一組分である。別の実体や引退待ちの再生が残る場合は追加計上するか開始を待つ。4Aの64MiB予算で原音6MiB、再生WAV最大11,520,044 bytes、変換時のPCMとVec容量・Arc移行時の重複、`wav_stream` のDataWriterとメモリstreamの同時コピーも区間別に数える。復号用一時領域を先に解放し、次の割当てで超過するなら開始前に拒否する。音量正規化、再サンプル、原音の置換・波形永続化はしない。native内部の実使用量を推計だけで合格にしない。
4. `SpeakerAttempt::new` のidentity・witnessを再生世代と対応させ、開始前に `HistoryJobs` に記録する。`SpeakerAttempt::play_wav` と同じ独立player経路、等速・反復なしとする。`wav_stream` は `StoreAsync().get()` で待つため、履歴用には再生worker内で生成から解放まで同じthreadに閉じ、UIへPlayer本体を渡さない。実際の `play` 直前に失効を検査する小さな分岐を既存導入処理に設ける。停止と開始の競合は同じ開始判定で直列化し、停止後に古い要求を再生しない。`tracked_identity` が一致しない場合は即時停止し、証拠欠落を記録する。 事前登録後のspawn失敗・開始前取消しは、未移譲の開始権を一度だけ回収して未生成を確定する。移譲済みならworker側の未生成報告とjoin、生成済みなら実playerの回収を要する。`Pending` のまま放置せず、未生成を証明できない場合は失敗を記録し排他を解除しない。
5. 現 `SpeakerFailureHandler` のエラーは `snapshot` が読むため、最終読取り後の `MediaFailed` が `SpeechPlayback` 破棄後にも分かるようにする。履歴だけに再生世代・`SpeakerIdentity` ごとの共有記録を置き、`HistoryJobs` が最後の判定まで保持する。`MediaFailed` は失敗を不可逆に記録し、短音の `MediaEnded` は正常終了通知だけを記録する。両callbackに同じ寿命の印を共有させ、最後のcallback参照が解放されるまでhandler解放済みとしない。片方の登録失敗や通知記録の読取異常を成功へ変換しない。画面側はhandler自体を保持し続けない。
   - `HeardOriginal` はjoin、停止、Close、全参照と両handlerの解放を確認した後に記録を再読し、対象が現行かつ実再生の進行または対応する正常終了があり、失敗・不明が一度もない場合だけ付与する。最終snapshotや正常終了の前後に失敗が届けば常に失敗を優先する。起動成功、`!playing`、経過時間、停止成功だけでは付与しない。取消し、未生成、対象変更、復元、失敗ではその聴取資格を残さない。本人の明示確認を代行しない。
6. 手動停止・自然終了・画面を隠す・別対象への移動・終了では当該 `Speaker::stop_and_release` を一度だけ実行する。開始失敗のplayerも回収し、非表示時も `poll_history_jobs` からjoinとwitness追跡を継続する。`backup_ui.rs` の `SpeakerRecord::released` と同じ判定で、開始済みは停止成功・Closed・参照解放・handler解放を要し、未生成確定とは分ける。停止待ち・引退中はBlocked、停止・解放の証拠欠落や失敗・所属不明はsticky Unknownとする。音声内容の再生失敗だけなら、解放を検証した後に排他を解除できるが聴取資格は与えない。復号・再生失敗は対象別に表示し、他の結果・版選択・保存済み履歴を消さない。詳細を隠しても4A解析・4B送信・保存は継続する。

## 5. 5A-U　画面と操作

常設の「音読履歴」から一覧と詳細へ戻れるようにする。実装途中の `src/app/history_jobs.rs` には `Work/Returned/Write`、`start_analysis`、`inspect_interrupted`、`resolve_interrupted`、`retry_save`、`cancel_current`、`restored` がある。新しい読取りと再生を `phase != Measure` で一律にwriterにしない。`observe_history_jobs` に確認draftと引退待ちを含める。`confirm_history_duplicate` の現 `Write::Original` 限定を確認保存にも対応させ、保存して解析の継続要求を引き継がない。

- 一覧は `practice_order` と `reference_order` に従う。練習日時・元のUTC時差、取込/保存日時、保存順を区別する。ごみ箱行は通常一覧に出さず、I7への入力からは除かない。読取り不能、同じ原音、本人・日時・例文の確認状態、処理中の対象、未保存範囲と対処を明示する。行数が多い場合は表示だけをページ化し、絞込みを比較母集団へ反映しない。
- 詳細は固定参照全文と版、由来、日時、収録条件、保存、各解析版、各Qwen版、警告・欠測理由を表示する。RunId、実行日時、入出力の版・engine・decoder・設定を確認できるようにし、同じ原音の再解析を新しい練習と表示しない。中断の表示と明示確定は4A §5を使う。未保存の値は保存済み比較へ混ぜない。
- 「再解析」「Qwenの確認へ」「保存だけ再試行」を分ける。再評価は4Bの固定確認を毎回通し、保存済み助言の表示だけでは送らない。音声・英文の表示、Alibaba Cloudの明示、正確なhostは接続設定に限定する規則を維持する。評価済み／不一致／評価不能、送信不明と失敗、指定値・返却値・未取得、引用と助言の版を区別する。本人の振り返り、任意の保存済み目標、Qwenの助言は出所を分ける。教材・復習記録を変更しない。

## 6. 5B-T/G　数値表とグラフ

表示の見出しは「数値の変化」とする。比較基準・固定例文・目標・条件と再生導線、単位別グラフ、数値表、除外理由を同一選択から描画する。`HistoryViewModel` の `points` を順に一度走査し、`TrialId`・選択RunId・日時・原値・単位・表示文字列・理由を持つ `MetricCell` を作る。表、グラフの選択詳細、読み上げ用ラベルで同じセルを使う。

| 表示 | 既存 `ComparisonValues` と描画規則 |
| --- | --- |
| 基本周波数（Hz） | `f0_median_hz` を点と線、`f0_p10_hz / f0_p90_hz` を同じ試行の範囲で示す。両端が有限のときだけ範囲を描く。`f0_valid_fraction` は表で有効割合を示す |
| 信号レベル（dBFS） | `rms_dbfs` を使う。`DigitalSilence` は「デジタル無音」とし、0 dBFSや仮の下限値に置かない |
| 録音全長と低エネルギー候補（秒） | `duration_seconds` と `low_seconds` を区別した小グラフにする。発話時間や言語的な休止とは断定しない |
| 低エネルギー候補の割合（%） | `low_fraction` を使う。有効割合と同じく表示時だけ100倍し、0–100%軸で示す |

- 保存済みの中央値・分位点・RMS・割合は再集計しない。幾何計算には原値を使い、表示丸めと単位表記を共有する。`Missing(reason)` は無声・短音・依存欠落・処理失敗・出力不正を表示する。`Partial` の有限な値は保つ。結果なしと測定上の欠測を区別する。
- 横軸は共通の練習UTC時刻、目盛は期間選択と同じ時差を明示する。期間内の行だけを描き、隣接は絞込み前の `points` 上で判定する。表示日付による再整列をしない。同時刻は同じx、重なる点は表と同時刻の候補一覧から個別に選べるようにする。`points` 内で隣接する二行の当該指標がともに有限のときだけ接続する。欠測やデジタル無音を消して前後を結ばない。別系列を同じ線にしない。0件は理由、1件は点だけとし、同時刻だけ／一定値／全欠測でもゼロ除算や架空点を作らない。
- 軸範囲・目盛・単位を常時示す。Hz・秒は0を含め、dBFSは上端0、割合は固定範囲とし、選択点を変えるだけで拡大しない。詳細の時間軸は原音先頭からの秒で、選択した `AnalysisReport.measures` の `pitch.frames`、`rms_frames` と `low_intervals` をそれぞれの時刻・区間のまま使う。履歴日時軸と混ぜない。自動上達判定、良否色、総合点を付けない。
- 除外総数は `excluded_count`、理由別は `reason_counts` と `rows[].reasons` を使う。ごみ箱、参考音声、条件相違・不明、根拠競合・読取不能等を分ける。同じ行に複数理由があるため理由数を合計しない。条件相違のまとめは該当TrialIdの重複を除く。未読head数は別枠に置く。比較条件未選択時はその旨を先に示す。
- 一覧と詳細は十分な幅で二列、狭幅では一列に切り替え、行内は縦配置と全文折返し、表は項目別の縦表示も用意する。日本語ボタン・タブは `src/app/controls.rs` の `Button/UiControls` で字面を縦横中央に置く。左揃えの見出しとは分ける。状態は一行要約とクリック可能な詳細にし、取消しと重大な警告は畳まない。Tab・Shift+Tabで行や操作へ、Enter/Spaceで選択できるようにする。点のクリックと表の選択で同じ試行・版に移り、focusを可視範囲へ戻す。色・hover・描画座標にしかない情報を作らない。

## 7. 独立受入と引継ぎ

合成入力、隔離Storage、固定時刻・ID、既存fault、実ownerとラッチ、内部Transport mock、合成Speaker backendを使う。期待値は既知fixtureのID集合・時刻・音声hash・原値・保存前後の差分で定める。I7の出力を再実装して自己照合しない。

| ID | 受入 |
| --- | --- |
| A01 R・AC10–12 | 0/1/2/複数、同時刻と異なるoffset、途中の今回、先頭、基準なしを使い、順序・初回/前回/今回と行IDを確認する。複数版・同じ値の再解析でも一試行一点、未選択・失敗版で旧成功版への移動0。ページ外の重複・ごみ箱、個別破損と累積予算到達を区別する。共通時差の境界直前・一致・翌日00時、異なる記録時差、期間外の重複・初回・前回・今回でも全期間の選択と総数が不変であること、基準Runの同条件差替えと別engine・不明への変更を検査する |
| A02 C・AC04/11/12 | 本人だけ・日時だけ・不正時差は昇格0。両確認で同じ試行のみ更新する。同一bytesの全候補・確認後の変更・古いhead・commit前後故障を検査する。聴き返し前、失敗、別音声・別本文への一致付与0。最終snapshot後の失敗、両handlerの片方だけ解放、通知不明、開始前取消しでも付与0。Qwenなしの本人確認、AI不一致・競合・評価不能と再open後の出所を確認する |
| A03 P・AC02/09/12/16 | 3役の要求IDと実原音hash、圧縮入力の元bytesと派生WAV、最大入力の同時割当て・残留を確認する。連打、前音の停止遅延、復号取消し、遅延終了、短音、開始・再生・停止・Close失敗、handler保持中、非表示、復元予約をラッチで検査する。同時再生0、失効対象の採用0、保存済み結果・他試行の消失0 |
| A03a P1/P2・AC09/12/16 | 添付WAV・発話・試聴・再開・Qwen再生・合成遅延完了と履歴再生の両順序を試す。先行音解放前の履歴開始0、予約中から最後のhandler解放まで既存経路の開始0、旧世代による予約解除0。正常解放後の新しい明示操作だけ成功する |
| A03b P3・AC09/12/16 | 開始登録後のspawn失敗、移譲前後の取消し、最終snapshot後の失敗、MediaFailedとMediaEnded両順序、片側登録失敗、停止成功後の遅延通知、旧identityを注入する。未生成確定と停止不明を区別し、失敗・不明の一致付与0、正常な短音だけの成功経路も残す |
| A04 U・AC01/05–09/16 | 後日教材変更・消失時にも固定全文と既存助言を表示する。未送信・不明・未取得を区別する。履歴閲覧・再生・保存だけ再試行・復元のPOST0、明示再評価だけ新確認ごとに1回。隠して再表示、処理中の別試行表示、保存失敗時の救済、通常版と試用版の境界を確認する |
| B01 T・AC05/06/10–13 | 独立値で全指標、部分結果、真の0、欠測理由、デジタル無音、同時刻と複数の除外理由を確認する。数値表・選択詳細の値、単位、版、表示精度と総数が一致する。収録条件不明や別engineは個別に読めても同じ点列に入らない |
| B02 G・AC12/13/17 | 0/1点の線0、有限→欠測→有限の橋渡し0、定数軸・全欠測・同時刻で有限座標、別指標の線は独立。期間内0/1件と端点、期間外の役割表示・再生、全期間復帰、条件変更後の旧系列への接続0を検査する。選択とfocusで同じTrialIdに到達する。640/960/1280 logical px、低高さ、通常・拡大、長短日本語、無効時、折返し、キーボードのみで表・再生・警告・取消し・全文へ到達し、ボタンの文字描画領域の両軸中央と右端の欠けを検査する |

本書は現行ソースと設計文書の静的照合である。4A-H以後の最終差分との整合、独立Pre/Post、ビルド、実機の音声・DPI・IME・支援技術とネイティブ画面の確認は別証拠とする。
