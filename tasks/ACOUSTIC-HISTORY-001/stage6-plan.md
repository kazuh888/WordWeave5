# 第6段階：目標管理・振り返り・ごみ箱の実行計画

2026-12-16 / ACOUSTIC-HISTORY-001 / 基点 `4a051ba`（親引継ぎ）。初期計画を[補足仕様](stage6-spec.md)と完成済み[差分設計](stage6-design.md)で精緻化した。本書のチェックリストが作業リストである。plannerの所有は本書だけであり、既存未完plan/todo・他者の変更を保つ。

## 要求・完了境界

親から第1〜5段階完了、補足仕様/6A設計承認、利用者の実装・commit/push承認を受領した。[既存仕様](spec.md) AH-AC11–17、[基本設計](design.md)、[実装計画](implementation.md) I8、[第1〜5段階](stages-1-5.md)を再利用する。補足仕様AH-S6-01–09が今回の受入分解である。各文書の旧レビュー待ち表記を実行証拠と混同せず、親が承認/独立Preの対象版を記録してdispatchする。

通常Windows本体で次回目標の入力・再利用・解除、振り返りの版追加、ごみ箱移動・復帰を提供する。コード、独立回帰、独立レビュー、固定差分の全体test/release、結果記録までを完了境界とする。commit/pushは親が承認済み差分を選別して実施する。plannerは実装・試験編集/実行・build・再委任・git書込・公開を行わない。

完全削除、容量解放、自動GC、単独ツールI9の機能追加、採点、認証・送信先変更、実学習データ試験は除外する。設計で本番quotaはv1固定と確認されており、容量上限変更UIはI8残件として残す。使用量・80%警告・追加metadataの容量計上・ごみ箱では空きが増えない説明は対象内である。今回完了をI8全項目、I9/C2/I10全体、AH-AC18の完了へ拡張しない。

## 設計の再利用と依存

既存 `AddReflection` / `SetTrash`、receipt・不変object保存、比較のtrash除外を利用する。新しい保存schemaや復旧分類は作らない。目標は `SaveDraft::with_goal` から原文とhash版を固定する。振り返り/移動/復帰は既存writerへ接続し、未確定の他intent拒否と操作別readbackを補う。通常のload_savedのtrash拒否は維持する。

基本順は **6A-S → 6A-U → 6P-I → 6P-SR → 6P-J → 6P-UR → 6B → 中間確認 → 6C → 6C-L → 6V → 最終確認** である。6A-S返却後、6P backendは6A-Uと非共有fileに限り並行可能である。6VはAPI安定した画面から逐次追加できる。設計/Pre・独立期待の先渡しが各実装の開始条件であり、モデル選定だけを着手許可にしない。**Preで未commit自intentの撤回と型付き回復確認の阻害が出たため、6P-SR/URの設計追補を追加し独立Preで両指摘の解消を確認した**である。

## 作業リスト・所有・合格条件

パスはrepository root基準。作者は専用test/fixtureのみ、実装者は本体のみを所有する。以下は各単位本体＋試験で5file以内である。新fileは明記し、増加が必要なら親からplannerへ限定再分割を返す。

| 単位・規模 | 本体／独立test所有・依存 | 合格条件（独立回帰で観測） |
| --- | --- | --- |
| [x] **6A-S 目標保存** S | 本体 `src/audio_history/jobs.rs` のSaveDraft/freeze。作者 `src/audio_history/jobs_tests.rs` の6A節。6A承認後 | ①with_goalは既存new/DraftMetadataを維持し、空文字None→原文chars 1,000超LimitExceeded→残る空白のみInvalidDocumentの順。②原文/hash_goal版を固定し、過去入力/原音/系列不変。③999/1,000/1,001、補助平面・改行、保存再試行・再起動、None/異版を検証する。 |
| [x] **6A-U 目標入力・再利用と寿命** M | 本体 `src/app/history_jobs/ui.rs`、`src/app/audio_history_ui.rs`、`src/app/history_jobs.rs`。作者 `src/app/audio_history_ui_tests.rs` の6A節。6A-S API確定後、統合試験は6A-S完了後 | ①LocalView原文をInputDraft/Quote/Saveへ束縛し、編集で見積失効、保存/pending/重複確認中は編集不可。失敗/取消し/閉じる/入力切替で保持。②再利用時と置換確定時にstamp/key/root/head/非trash/旧入力を照合、確定読戻しで提出値と一致した準備値だけ消費。③unsaved/exit_risk/Ready epoch・終了取消し/明示破棄、再起動後の保存済み目標再利用、AH-S6-01/02/03/09を検証する。 |
| [ ] **6P-I 未確定intentの拒否** S | 本体 `src/audio_history/store.rs` と新test moduleの宣言。作者 新 `src/audio_history/store/stage6_intent_tests.rs`。共通保存境界の設計/Pre後 | ①既存走査をtarget＋任意の確認種別へ共通化し、AddReflection/SetTrashのprepare/resume_checked/publish_checked/verify_publication_under_guardで同一試行の他未解決intentをBusy、読取診断を失敗とする。②自操作・照合済みreceipt・検証済み旧祖先は除外し、期限切れ本人確認特例を新操作へ流用しない。③別ページ/確認後の競合、自操作/別試行/旧祖先、通常再試行とRecoveryApprovalの区別、receipt優先を故障fixtureで検証する。 |
| [ ] **6P-SR 自intent撤回と型付き回復** M | 本体 `src/audio_history/store.rs`、`src/audio_history/jobs.rs`、`src/audio_history/jobs/interrupted.rs`。作者 `src/audio_history/jobs_tests.rs`、`src/audio_history/jobs/history_tests.rs` の専用節。6P-I返却＋追補の独立Pre後 | ①prepare後取消しで残る自intentに対し、未commit・root/head・操作ID/hash/mutation/base/計画を排他下で照合し、自intentだけを撤去・再読確認する。確定済み/不明な保存を未commitと推測せず、回復証拠を失わない。②workerは撤回後の同要求再試行を拒否し、RecoveryApprovalが操作種別/対象/影響を保持して明示回復と撤回を区別する。③prepare後取消し→撤回→次操作、撤回とpublish競合、確定済み/不明拒否、古い承認を独立回帰する。API/排他順は設計6P追補を正本とする。 |
| [ ] **6P-J 追記・移動・復帰の保存API** S | 本体 `src/audio_history/jobs.rs`。作者 `src/audio_history/jobs_tests.rs` の6P/6B/6C backend節。6A-S/6P-SR所有返却後 | ①設計のreflection_attempt(key,text,at)とtrash_attempt(key,Option<RecordedAt>)を追加し、現root/head/区分/全run停止を照合して凍結する。振り返りは2,000超を先に拒否、空/空白拒否。②readbackは既存confirmation_revisionsを使い、追記旧列＋1と本文、trash反転/内容保持を照合。古いreceipt再確認でも現headを採用し巻き戻さない。③2版/同文別操作、応答喪失の同一操作再試行、失敗/容量/競合/取消し、全版/原音保全・解析/送信0を検証する。 |
| [ ] **6P-UR 回復・撤回の共通確認UI** M | 本体 `src/app/history_jobs.rs`、`src/app/history_jobs/ui.rs`。作者 `src/app/audio_history_ui_tests.rs` の専用節。6A-U返却＋6P-SR/J＋追補の独立Pre後 | ①操作ID/hashだけでなく移動/復帰/振り返りの種別・対象・影響を共通確認へ表示する。②明示回復/撤回/取消しを区別し、承認後のroot/candidate/対象変化を再照合、撤回完了前の再操作を拒否する。③移動/復帰の確認迂回、振り返り誤対象、未確定破棄、古い承認、取消しの書込0、撤回後の導線復帰を独立UI回帰する。 |
| [ ] **6B 振り返りUI・保存の接続** M | 本体 `src/app/history_jobs.rs`、`src/app/audio_history_ui.rs`、`src/app/history_jobs/ui.rs`。作者 `src/app/audio_history_ui_tests.rs` の6B節。6P-UR返却後 | ①Browserが試行ID/対象版/原文draftを別所有し、入力・保存・破棄・全版表示と出所区別を接続する。②既存Write/Work::Saveへ一度だけ凍結、spawn失敗保持、同一OperationId/hashの保存だけ再試行、未確定中の編集/破棄禁止を守る。Busy/staleが未確定でないと判明したら再確認へ戻し回復を塞がない。③閉じる/別試行/root変化/終了取消し/Ready後編集で原文を失わず、提出値一致時だけ消費。commit後は表示失効でも最新Progressを採用し、保存後2版再表示・再起動を検証する。 |
| [ ] **中間確認** | 6A/6P/6Bの固定差分、runner/reviewerは証拠のみ | 目標A保存→変更B→再利用/解除→振り返り2版→再起動を縦断し、root/bytes/版/系列と失敗時draftを照合する。阻害指摘を解消する。 |
| [ ] **6C ごみ箱UI・保存の接続** M | 本体 `src/app/history_jobs.rs`、`src/app/audio_history_ui.rs`、`src/app/history_jobs/ui.rs`。作者 `src/app/audio_history_ui_tests.rs` の6C節。6B返却後 | ①対象・原音/結果/注記保持範囲と容量非解放を確認し、取消しは書込0。保存管理に期間絞込みと別のtrash一覧/空状態/復帰を設ける。②busy/loss/未保存結果/復旧/対象草稿、実join/再生busy解消/Qwen preview解放/writer・pending・unconfirmed・Progress保存失敗・中断run解決を確認するまで拒否。取消要求だけでは移動しない。③回復経由を含む現head trash採用でProgressだけ更新し、通常saved/詳細/選択/再生証拠を無効化。同TrialId/全内容で復帰、遅延完了による復活0、保存失敗は元状態・解析/送信0を検証する。 |
| [ ] **6C-L 比較基準と除外欄** M | 本体 `src/audio_history/jobs/history.rs`、`src/app/audio_history_compare_ui.rs`。作者 `src/audio_history/jobs/history_tests.rs`、`src/app/history_job_ui_tests/history_compare_ui.rs` の専用節。6Cの操作契約確定後、縦断は6C完了後 | ①resolve_basisでtrash基準を無効化し、個別除外理由欄から当該行を除く。②全件の重複判定と既存「除外／ごみ箱」集計を保持し、参考/練習を混同しない。③移動→復帰で比較条件を再評価し、古い基準/今回選択/点と通常一覧の整合を検証する。 |
| [ ] **6V UI確認用debug fixture** S | 本体 `src/app/visual_check.rs` のみ。作者は検証シナリオ/期待値を先渡し（親のtask-specific tests/results文書の割当節、製品test編集なし）。対象API安定後 | ①隔離合成fixtureで目標/振り返り/trashの新操作と長文/狭幅/拡大を再現。②実データ/実送信を使わず製品挙動・期待値を変更しない。③独立runnerが描画/操作証拠、reviewerが実経路への接続を確認し、実機受入の代替にしない。 |

6A UI試験は親指定audio_history_ui_tests.rsを正本とし、設計の旧候補history_job_ui_tests.rsへ書かない。6P-Iの新test module接続は実装者、ケース本体は作者の所有である。6P-Jから利用するconfirmation_revisionsは既存helperであり6C-L所有へ変更を混入させない。追加変更が必要なら親へ理由を返す。schema・mutation.rs・復旧分類は対象外である。6P-SRの確定接続は `RecoveryOverview::edit(&OperationId) -> Option<&RecoveryEdit>`、`HistoryWorker::reviewed_edit(&mut self, &RecoveryEdit, EditChoice) -> Result<SaveAttempt, HistoryError>`、`EditChoice::{Apply, Withdraw}` である。該当mutationを汎用回復から外し、撤回後のattemptはprepare不可、撤回失敗は撤回再試行だけを許す。commit先行はreceipt読戻しを優先する。

## モデル・役割と並行条件

親提供の呼出可能一覧（全てmedium/high対応）に基づく。**A=`gpt-6-astra/high`、X=`gpt-6.3-astra/high`、S=`gpt-6.2-sol/high`、R=`gpt-6.1-sol/medium`** はexact model ID/effortである。planner/外部仕様担当は全単位A固定。既存7役を再利用し、既存仕様/設計は今回のdeltaを含め再利用する。新たな観測可能契約の変更だけを仕様役へ戻す。

| 単位 | designer | implementer | test author | test runner | reviewer | 難易度/危険・選定理由 |
| --- | --- | --- | --- | --- | --- | --- |
| 6A-S | X | S | A | R | X | 中/高。限定DTO接続はS、固定値/版の独立oracleはA、保存契約確認はX。 |
| 6A-U | X | S | A | R | X | 中/高。確定UI/epoch接続はS、古い確認/未保存寿命の独立oracleはA。 |
| 6P-I | X | X | A | R | X | 高/高。intent/receipt/回復の識別が保存整合性へ直結し、設計/実装/独立確認はX。 |
| 6P-SR | X | X | A | R | X | 高/最高。撤回とpublishの排他を誤ると確定保存/回復証拠を失うためX、独立故障oracleはA。 |
| 6P-J | X | X | A | R | X | 高/高。現headと過去receipt、保存再試行と新操作を分離するためX、独立版数/bytes期待はA。 |
| 6P-UR | X | X | A | R | X | 高/高。回復時の確認迂回と未確定破棄を防ぐ型付き承認の接続をX、独立操作期待はA。 |
| 6B | X | S | A | R | X | 中/高。確定共通APIを使う限定接続はS、未保存/失敗寿命のoracleはA。 |
| 6C | X | X | A | R | X | 高/高。実停止/未保存/回復/遅延採用を横断するためX、独立状態期待はA。 |
| 6C-L | X | X | A | R | X | 中/高。6Cの割当を継承し、trash除外と全件重複集計の混同を独立確認する。 |
| 6V | X | S | S | R | X | 低/中。確定シナリオのfixture接続/独立期待はS、実経路一致と実データ非使用をXが確認する。 |

モデル名は性能実測の根拠ではない。親モデル/effortは変更しない。親実行値を取得できないため6Vを親実装へ暗黙割当せずS実装役へ依頼する。役別skillは[開発体制](../../docs/process/development-team.md)を読み、UI役はwordweave-egui-uiを追加する。指定と実行metadataを別記し、欠測を推測しない。モデル/skill不在はblockerであり無断fallbackしない。

全単位で、作者によるAPI/期待値の先渡し後は**別fileの本体編集と独立test作成を並行可能**とする。同一file本体/cfg(test)は逐次、共有jobs.rs・jobs_tests.rs・UI/controller/testは単位間で所有返却する。6P-I新test、6C-L専用test等も同じ規則である。作者と実装者は互いの変更を戻さず、期待値を実装都合で変えない。新API未実装のcompile失敗は行動REDではない。

通常補助1役とし、複数補助には親が非共有fileと有用な並行作業を示す。runner対象固定中のsourceと同じbuild artifactへ同時書込しない。reviewerは作者/実装者と別agentのread-only担当で、自分の修正を承認しない。専用R runnerはfocused検証、親は最終全体test/releaseを実行する。

## 必須検証と完了チェック

- [ ] 各単位で作者が実在case/filterを固定し、runnerが対象hash・件数・失敗/ignored/filteredを記録する。基礎コマンドは `cargo test --locked --lib audio_history::jobs`、`cargo test --locked --lib audio_history::store`、`cargo test --locked --bin wordweave5 history` である。0件成功を受入証拠にしない。
- [ ] 新metadata/trashのv2往復、旧形式の履歴保持、未知版/破損拒否を `cargo test --locked --lib audio_history::backup` と `cargo test --locked --bin wordweave5 backup_ui` の必要caseで確認する。上限ちょうど/超過/80%警告、追加metadata容量、全原音hash/結果/目標/振り返りを照合する。
- [ ] 保存→解析/Qwen mock→取消し/実停止→trash→再起動→復帰→比較を隔離fixtureで縦断する。未保存/late completion/Ready失効/保存だけ再試行の負例と第1〜5段階の影響回帰を維持する。既存故障注入・権限依存試験の条件を緩めない。
- [ ] AH-S6-09の日本語、keyboard、狭幅/拡大、長文scroll、確認/取消し/失敗表示を合成UIで確認する。実機IME/screen reader/実DPI/マイク・再生/実APIは別欄へ残す。描画だけで実機合格としない。
- [ ] 親は最終固定差分で `cargo test --all-targets --locked`、`cargo build --release --locked --bin wordweave5`、root/変更crateのformat、`git diff --check` を新規実行する。既定I10の関連crate/core-only/Praat有効構成等の必要検証を保持する。無変更の合格suiteを中間で反復しない。
- [ ] 最終独立Postの阻害指摘を解消し、source/test/EXE hash・結果・実機残件・I8容量上限UI/I9未完を親の結果/currentへ記録する。無関係なdirty文書/PSSA資料/build.logをcommit対象へ含めない。

## リスク・残る判断・引継ぎ

主リスクは過去目標分類の改変、未確定保存の再発行、取消要求だけのtrash許可、過去receiptによる現headの巻戻し、未保存draft喪失である。固定snapshot、同一操作/要求照合、実停止証拠、現head採用、版数/bytesの独立oracleで防ぐ。quota設定UIの残件は既知の除外であり、今回の容量表示を完全な容量管理と呼ばない。

6P-SR/URの追加設計は独立Preで承認済みである。既存仕様の取消し/失敗不変/確認を満たす補完として計画し、外部契約の変更が判明すれば仕様役へ戻す。正確なUI補助関数名やtest filterは担当が確定設計のAPI/期待値内で決め、handoffに固定する。追加file、既存helper契約変更、権限/harness/上限/品質gate変更が必要な場合だけ具体差分を親へ戻す。親が本計画と追補を確認した。実施証拠は[検証記録](stage6-results.md)を参照。各単位は基点＋対象差分/hash、要求ID、所有、model/effort、skill、検証、未解決を短く渡す。

KPI参照済み。週枠使用94%は親提供の開始参考値である。planner開始/終了usage counters、終了週枠、実行model/effort metadata、親子包含は未取得であり推定しない。本計画編集はリンク/所有/文書形式の検査のみで、アプリtest/buildは行っていない。
