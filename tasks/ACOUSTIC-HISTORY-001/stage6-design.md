# ACOUSTIC-HISTORY-001 第6段階の差分設計

2026-12-16 / 通常Windows版 / 基点 `4a051ba`。[承認済み仕様](spec.md) AH-AC11/13–17、[基本設計](design.md) §3/9/10、[実装計画](implementation.md) I8のうち[補足仕様](stage6-spec.md)の範囲である。[計画](stage6-plan.md)の設計指定は全単位 `gpt-6.3-astra/high`。型・操作名は実装と独立試験の接続点である。schema、比較規則、教材、Qwen送信内容、履歴rootの形式は変更しない。

## 6A 次回目標　AH-S6-01/02/03/09

- `src/audio_history/jobs.rs` の `SaveDraft::new` と `DraftMetadata` の既存呼出しを維持する。非公開の目標初期値を None とし、`SaveDraft::with_goal(self, goal: Option<String>) -> Result<Self, HistoryError>` を追加する。空文字は None、原文の `chars()` 1,000超は LimitExceeded、残る空白のみは InvalidDocument の順で判定する。非空なら `HistoryWorker::freeze` が既存 `hash_goal(&text)` から `GoalSnapshot { text, version }` を作り `FrozenInput.goal` に入れる。改行・前後空白を含む原文を保持し、収録条件用の `field()` を通さない。既存 `closure::check_trial` の版検証、比較の版一致、重複確認、保存・回復での凍結済み要求をそのまま使う。
- `src/app/history_jobs/ui.rs` で `LocalView` が次回目標文字列を単独所有する。入力選択が変わると `update_local_input` が初期化する `Fields` から分ける。音読準備に複数行 `history-input-goal` と解除 `history-goal-clear` を置き、音声未選択でも現在値を確認・解除できるようにする。編集・再利用・解除時に `advance()`、見積無効化、現在入力の保存済み表示解除を行う。見積中の編集は古い返答を捨て、再確認へ案内する。超過・空白のみは理由を日本語で表示し、保存も保存して解析も開始不可。無効入力を切り詰めない。
- `InputDraft` と `Quote` に同じ目標原文を含め、見積・保存双方で `with_goal` を通す。Action::Save 時はキー、教材版、metadataとともに現在の原文を再照合する。保存中・pending・重複確認中の変更を禁止し、失敗・取消し・閉じる・入力切替では保持する。新規作成の確定読戻しで提出した原文と一致する準備値だけを消費する。別試行の保存や回復では消さない。
- `src/app/audio_history_ui.rs` の通常詳細に `history-goal-reuse` を置く。表示済み `HistoryDetail` に目標があるときのみ、`Browser::accepts(ViewStamp, DetailKey)`、現在の Progress root、対象headと非trashを再照合して原文をコピーする。既存の異なる未保存入力を置換するときは旧・新を見せ `history-goal-replace` / `history-goal-cancel` で確認し、確定時にも対象・旧入力を再照合する。次回の音読準備で使用される旨を表示する。保存済み版は原文hashで再現でき、録音条件や本人確認はコピーしない。閉じる・表示変更で確認だけ失効する。
- `src/app/history_jobs.rs` の `observe_history_jobs().unsaved`、`exit_risk`、終了再確認・破棄・説明に空でない目標を含める。入力変更ではepochを進め、実行中workerのgenerationを変更しない。復元確認中・終了中は変更不可。Ready後の変更や解除による元値復帰も旧Readyを失効させる。確定破棄か正常保存を経ずに消さない。準備状態は揮発性であり、再起動後は保存済み詳細から明示再利用できる。
- 独立試験は `src/audio_history/jobs_tests.rs` と `src/app/history_job_ui_tests.rs` の専用節を候補とする。999/1,000/1,001、空・空白のみ・改行・補助平面、古い見積、失敗再試行・重複確認、A保存→版変更B→再起動→A再利用→解除の各原文・版・系列、未保存終了取消しとReady失効を合成fixtureで照合する。

## 6B・6C 共通の保存境界　AH-S6-04–08

1. `src/app/audio_history_ui.rs` で表示時の `ViewStamp`（root、表示世代、serial）と `DetailKey`（root、TrialTarget、選択版）を操作に含める。確定時に詳細なら `Browser::accepts` と読込済み詳細、一覧なら同一stamp・表示中の行のtargetと区分、両方でProgress rootと読取完了を照合する。古い操作は再表示を促して拒否する。
2. `src/app/history_jobs.rs` で `begin_history(Work::Save(…), false)` を使う。`Write` の凍結前は対象・種別・入力・操作時刻を保持し、workerで凍結後に `SaveAttempt` へ一度だけ置換する。既存のtarget・write観測、writer登録、quota再集計、保存中表示、spawn失敗時の保持に接続する。解析・送信の継続権は与えない。UIスレッドはディスクを読まない。
3. `src/audio_history/jobs.rs` のworkerは `read_saved(id, allow_trash)` で現root・head・原音と整合性を確認する。復帰のみtrash読取を許し、要求方向と現在区分の一致、root・target完全一致、対象の全runにRunning/Sendingがないことを確認する。`freeze_mutation(mutation, vec![])` のbaseも表示rootに一致させる。保存は既存 `persist` のreceipt照合→容量・競合検査→intent→不変object、試行revision、履歴root→Progress参照commit→確定照合・再読→後片付けの順である。従来の上限・故障分類・不明時の書込停止を維持する。
4. `readback` の既定分岐任せを避ける。`history::confirmation_revisions` でexpectedの直後を辿り、追記は旧列+1件と `read_reflection` の値、移動・復帰は指定した `trashed_at` への反転と内容保持を照合する。過去のreceiptを再確認するときも現在headを採用し、後続の移動・復帰を巻き戻さない。凍結済み要求の成否と現在区分を混同しない。通常の `load_saved` のtrash拒否は維持する。
5. `poll_history_jobs` は従来のjoin・generation（取消し時の1増を含む）を確認する。画面を閉じても処理を継続し、確定した最新rootをProgressへ反映する。表示の失効を理由にcommit済みrootを捨てない。取消しがcommitより遅ければ確定内容を示す。未確定は同一OperationId・要求hashの照合だけを許し、破棄、別ID再発行、成功表示を禁止する。確定前の一時失敗は同じ凍結要求で「保存だけ再試行」へ接続する。Busyによる中断記録・他候補の解決待ちや古いheadは、未確定でないと判明した段階で再確認に戻し、pendingで回復導線を塞がない。取消し・失敗でも既存版を変更しない。

### 競合検査の小単位案（6Bの前に計画者へ）

`src/audio_history/store.rs` の `check_confirmation_intents` は現在、本人確認・一致確認だけに適用される。画面の回復一覧はページ外や確認後に現れた候補を証明できない。同じ走査をtarget＋任意の確認種別へ切り出し、AddReflection/SetTrashでもprepare、resume_checked、publish_checked、verify_publication_under_guardで実行する。自操作、照合済みreceipt、検証済み旧祖先を除き、同一試行の他の未解決intentはBusy、読取診断は失敗とする。既存の期限切れ本人確認の特例は当該確認だけに維持し、新操作を `learner_confirmation` に分類しない。通常再試行は提示baseの変化で止め、再起動等での回復は既存 `RecoveryApproval` の現root・候補digestと同一targetを検査した明示操作に限る。既確定receiptの読取優先を維持する。保存形式・`mutation.rs`・復旧用分類は変更しない。

### 6P 追補　回復時の確認と取消しの確定（AH-S6-04–08）

**回復経路。** `src/audio_history/jobs/interrupted.rs` の `recovery_overview` で検証した未確定のAddReflection/SetTrashを一般の `approval()` から分離する。`RecoveryOverview::edit(&OperationId) -> Option<&RecoveryEdit>` は非公開の承認情報（保存先・root・候補・digest）、対象TrialTarget・日時・固定参照、操作種別（振り返り追加と全文／移動／復帰）を保持する。表示値は検証済みintentと当該rootの同一headから読み、原音bytesは一覧に保持しない。破損・競合・対象不一致は操作不可、AlreadyCommittedは既存の読取確認だけである。

- `src/app/history_jobs/ui.rs` は該当行で「試行に関連付ける」を出さず、対象・操作・振り返り全文または原音/全結果/目標/注記の保持範囲と容量非解放を表示する。「内容を確認」から操作名付きの確定、候補を残して戻る、または「この未確定の保存を撤回」の明示確認に進む。閉じる、ページ更新、root変更で確認を失効させる。復帰を含め、確定時に `src/app/history_jobs.rs` で同じ候補・epoch、通常操作の未保存保護・再生解放・停止・排他を再検査する。撤回は他の下書きを消さない。
- `HistoryWorker::reviewed_edit(&mut self, edit: &RecoveryEdit, choice: EditChoice) -> Result<SaveAttempt, HistoryError>` は Apply／Withdraw を区別し、`check_review` と `recovered_request` で前後照合する。Applyは通常と同じ対象版・区分・全run停止を再検査し、同一操作だけを再開する。Withdrawは下記の撤回専用とする。未確定の両mutationを汎用 `recovery_attempt` / `reviewed_recovery` から実行できないようにする。回復・撤回とも既存writer登録、join、quota集計を通し、解析・送信は開始しない。

**撤回経路。** 通常保存で明示取消しを受けた `src/audio_history/jobs.rs` は `Publication::Cancelled` と `HistoryCommitOutcome::CancelledBeforeCommit` の両方で、当該2種のSaveAttemptを撤回専用に固定する。取消しと失敗が競合した場合も、未commitを証明する前に取消成功を返さない。回復の確認画面から戻る操作にはこの処理を使わない。

1. `src/audio_history/store.rs` のwriter内で `acquire_progress_write` を保持し、`recovery::guard`、現root、receiptを再読する。照合済みreceiptがあればcommitを優先して通常の読戻しへ進む。確定不明・`confirm_only` は照合限定を維持する。
2. 未commitかつ提示root・対象head一致時だけ、同一操作ID・要求hash・mutation全文・base・計画を `checked_old_plan` 等で検証する。回復時は提示digest（再開済みなら `review.resumed`）も照合する。別rootへの回復では新たに確認したrootと旧計画のbaseを区別する。自intentだけを `recovery::remove_intent` の完全一致検査付きで撤去し、再読で不在・root不変・receiptなしを確認する。prepare前から自intentがない通常取消しも同じ不在確認を行う。原音、公開済みobject、他操作、既存Progressは変更しない。
3. 不在確認後だけ `CancelledBeforeCommit` として要求を解放し、振り返り草稿は保持する。撤回済みattemptは再提出してもprepareしない。撤回失敗は `adopt_write` の通常の取消成功分岐に入れず、撤回再試行だけを許す。対象・候補の変化は再確認へ戻す。中断・再起動後の残存候補も上記の明示撤回が可能であり、自動適用しない。保存前に失敗したpendingについても利用者が保存を取りやめる場合は同じ撤回を通す。

保存側3本、UI側2本を逐次所有する。独立試験は3操作の回復表示、汎用操作拒否、確認後の差替え・処理中拒否、prepare直後／publish後の取消し→再起動→同一試行の別操作、撤去失敗・再試行、commit先行を検証する。旧候補再適用なし、他intent・草稿保持、root・版数と解析／送信0回を観測する。草稿保持は実行中のメモリに限る。

## 6B 振り返り　AH-S6-03/04/07/09

- `HistoryWorker::reflection_attempt(&self, key: &DetailKey, text: String, at: RecordedAt) -> Result<SaveAttempt, HistoryError>` は2,000 scalar超を先に拒否し、空・空白のみを拒否する。`Reflection { schema_version: 1, trial: key.target.id, at, text }` を `HistoryMutation::AddReflection` へ渡す。上書きや本文一致による重複排除は行わず、再試行の二重追加だけをreceiptで防ぐ。
- `Browser` が既存の本人確認draftとは別に未保存の試行ID・対象版・原文を保持する。通常詳細で `history-reflection-input`、`history-reflection-save`、`history-reflection-discard` を設ける。空欄は入力任意、追加不可とする。保存済みは既存の版別 `history-reflection` から日時・本文を読み、目標・本人の振り返り・Qwen助言を分ける。保存確定後は提出版・原文が一致したdraftだけを消し、同じ詳細なら新しい版を選び直す。
- 入力に応じてepochを進め、`Browser::unsaved/discard_draft`、終了時の明示・取消し・破棄、復元Ready検査へ結ぶ。詳細を閉じる、表示切替、root変更だけでは捨てない。他試行に転記せず未保存対象への戻りと明示破棄を用意し、別の入力による上書きを防ぐ。版が変われば原文を保ち同じ試行の現内容を再確認してから新たに保存する。提出中・未確定中は編集と破棄を禁止する。

## 6C ごみ箱　AH-S6-05–09

- `HistoryWorker::trash_attempt(&self, key: &DetailKey, trashed_at: Option<RecordedAt>) -> Result<SaveAttempt, HistoryError>` は移動にSome、復帰にNoneを使い、`HistoryMutation::SetTrash` に渡す。既存 `mutation.rs` の反転・全run検査、revision追加と容量検査を再利用する。復帰も旧rootへの差し戻しを行わない。
- 通常詳細 `history-trash-move` の文言は「ごみ箱へ移動（容量は減りません）」である。対象ID・日時・固定参照と原音、解析/Qwen全結果、目標・振り返りを保持する範囲を表示し、`history-trash-confirm` / `history-trash-cancel` を分ける。確認はBrowserが所有し、表示失効・閉じる・取消しで解消する。確認中の対象変更は確定不可。取消しだけでは保存要求を作らない。
- 移動前は `allow_history(false)` に加え、`observe_history_jobs` のbusy・loss、未保存結果、進行中の復旧、対象の本人確認・振り返り草稿を照合する。対象を離れる前に保存・明示破棄または処理取消しと実停止を案内する。activeがjoin済み、再生 `busy()` 解消、Qwen previewの解放、writer・pending・unconfirmed・失敗したProgress保存が残らず、中断runが解決済みであることが必要である。取消要求だけでは移動せず、遅延返答から再開しない。復帰も同じ保存排他を使う。
- 音読履歴の保存管理に `history-trash-open` を置く。通常の期間絞込みとは分け、検証済み `HistoryViewModel.rows` の `summary.trashed` を対象に日時・IDと `history-trash-restore` をページ表示する。空、読取不完全、使用量・80%警告と容量非解放を区別する。復帰要求は行のroot・targetを持つDetailKeyを使い、対象を通常詳細に開く必要はない。完全削除操作は設けない。`quota_limit()` は本番で `HistoryQuota::v1()` 固定であり、容量上限変更UIはI8残件である。
- `adopt_write` は回復経由も含め、現headがtrashならProgress rootだけを反映して通常の `saved`・解析要約・対象への操作・選択・再生証拠を無効化し、通常詳細へ渡さない。root変更で再読し `Browser::key_for`、詳細再選択、比較基準・今回選択からtrashを除く。既存 `visible_*` と比較点の除外を使う。全件の重複判定と「除外／ごみ箱」集計は既存試験どおり維持する。基準が移動済みなら `jobs/history.rs::resolve_basis` で無効とし、個別の除外理由欄では `audio_history_compare_ui.rs` で当該行を表示しない。復帰後は通常の比較条件を再評価する。

## 実装・独立試験への引継ぎ

6B/6Cの共通本体は `src/audio_history/jobs.rs`、`src/app/history_jobs.rs`、`src/app/audio_history_ui.rs`。保存待ちの種類・理由表示を `src/app/history_jobs/ui.rs` に接続する。6Cの比較表示2本は上記の別小単位として計画者へ戻す。共通の競合検査も単独所有とし、担当割当を親が確定する。独立試験は `src/audio_history/jobs_tests.rs`、`src/app/audio_history_ui_tests.rs` 等の専用節で既存のテスト用quota・BeforeReadback故障・worker停止・描画control記録を利用する。

| 対象 | 独立に観測する証拠 |
| --- | --- |
| 6B | 1,999/2,000/2,001、空白、改行・補助平面。2版追記と再起動、同文の別操作、応答喪失後の同一操作再試行で版数・本文・旧参照を照合する。閉じる、別試行、終了取消し、Ready後の編集でも草稿を確認する。 |
| 共通 | 別ページの同一試行intent、自操作の再開、別試行、確定済み・旧祖先、確認後の競合、stale root、書込拒否、上限ちょうど/超過、取消し前後のProgress rootと成功表示を照合する。 |
| 6C | 練習・参考の移動取消し→移動→再起動→復帰。TrialId、原音hash、参照、全結果・目標・振り返り、増分容量、通常一覧・比較・重複、解析と送信0回を確認する。停止待ち、遅延完了、未保存結果、回復経由、古い基準、v2往復・旧形式保持・破損拒否を含める。 |

計画の `cargo test --locked --lib audio_history::jobs`、`cargo test --locked --bin wordweave5 history` に保存検査 `--lib audio_history::store` と復元 `--bin wordweave5 backup_ui`、`--lib audio_history::backup` の関連試験を接続する。全体検証・配布条件は計画どおりである。本書は設計であり実行結果を含まない。

## 共通UI　AH-S6-09

既存 `controls::Button` と各画面の `button`、`UiControls` を使う。日本語の可視字形を両軸中央に保ち、複数行入力にはラベルと安定IDを付ける。Tab移動でfocusをスクロールし、Enter/Spaceでボタンを操作できるようにする。幅860pt未満では既存の縦並びを維持し、本文・確認・警告は折返しと縦スクロールで読めるようにする。両画面の既存control記録で有効・無効、標準・拡大、狭幅、長文を調べる。Windowsの実DPI・IME・読み上げ・実再生は別の受入証拠である。
