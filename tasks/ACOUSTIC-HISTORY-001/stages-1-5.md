# 第1〜5段階の実行計画

2026-12-15 / ACOUSTIC-HISTORY-001 / 基点 `d46153c`。実行時の進捗は[検証記録](stages-1-5-results.md)に集約する。既存仕様と設計を再利用し、未確定の詳細所有・停止証拠・controller契約だけを各設計後に本書へ精緻化する。本書のチェックリストを今回の作業リストとし、未完了の既存plan/todoを保存する。plannerの編集所有は本書だけである。

## 要件・完了境界

利用者の一括開発・commit/push承認を親から受領した。第1段階は復元前の全処理主体の停止確認、第2段階は履歴付きbackup/export/preview/apply画面、第3段階はI5残課題とC1、第4段階はI6保存・解析・Qwen評価、第5段階はI8履歴・比較・表・グラフ・再生までである。コード・独立試験・独立レビュー・Windows全体test/release・結果記録を完了境界とする。commit/pushは親が対象差分を確認して実施する。

第6段階以降のごみ箱操作、目標管理、単独ツールの機能開発、完全削除、自動採点、常駐処理は対象外である。ただしbackupの既存全版/trash/目標metadata保全や既存互換回帰を削らない。ET3試用版配布、実学習データでの試験、実Qwen送信、自然音声精度・実機アクセシビリティの合格は本開発の自動検証と区別する。アプリ内の毎送信確認、host別資格情報、Codex認証、教材登録の承認を維持する。

根拠は [仕様](spec.md) AH-AC01–17の対象部分、[設計](design.md)、[既存実装計画](implementation.md)、[保存再開計画](save-resume-plan.md) である。新規仕様の全面執筆は非該当。観測可能な動作を変える必要がある場合だけ外部仕様担当に限定差分を返し、既存の仕様レビュー・利用者確認要件を守る。今回の段階限定をAH-AC01–18全体完了とは表記しない。

## 再利用する証拠と依存順

- I2保存、I3のbackend/P、C0-O、D/D-T、P-A-Fは完了証拠を再利用する。[backup結果](backup-v2-results.md) の `5338d52` 全体1,604成功・失敗0・除外2、release成功は旧対象の証拠であり、今回最終差分の代替ではない。
- I3-C0-Rは設計§9のPre済み・進行中という親引継ぎを優先し、既存作者・所有・割当を変更しない。D完了をdecoder全停止、R完了をhost全Readyへ拡張しない。
- [I5c-2L結果](praat-lease-results.md) は38件と独立Post完了。[Praat再開計画](praat-resume-plan.md) の旧OS5停止は解消済みだが、I5全体/C1は未完了である。M1/M2/CANCEL-A1を再実装しない。
- [比較結果](compare-results.md) の共有crate68件・host90件と独立Postを再利用し、I7を再作成しない。比較契約は [compare-design.md](compare-design.md) に従う。

実行順は **1R→1S→1H→2→3/C1→4A→4B→5A→5B→最終検証** とする。第3段階の残証拠整理・解析crate内の独立作業は第1〜2段階と並行可能である。ただし親に有用な統合作業があり、source/build artifact所有が交差しない時だけ補助2役までとし、通常は補助1役で順次進める。第2段階はI6の完成を待たず、現hostの実観測境界に接続する。I6は第2段階とI5/C1完了後、同じ境界へ実jobを追加する。

## 作業単位・所有・受入

以下のpathはrepository root基準である。既定所有が確定した1R以外は設計用の候補であり、designerは実在シンボルと必要最小限のfileを確定して親へ返す。各単位は本体・試験を含め概ね5file以内とし、超える時は独立した受入境界でのみ分割する。新規file名は提案であり既存と誤認しない。作者は対応する専用test/fixtureだけ、実装者は本体だけを所有し、同一fileのcfg(test)は順次編集する。

| 作業リスト | 所有候補・依存・規模 | 受入条件（各3点以内）とfocused検証 |
| --- | --- | --- |
| [x] **1R 録音終了証拠** | 既存3file `src/media.rs`, `src/app/qwen_reading_ui.rs`, `src/app/backup_ui.rs`。進行中の設計§9・既存handoffを維持。M | 同identityのstream正常Drop＋入力/障害callback寿命＋採用状態を照合する。pause/resume失敗時ゲート・部分音声・警告を保つ。通常/early-trialの既存R一覧・関連consumer回帰と独立Postで3形式の実captureを確認する。 |
| [x] **1S 再生終了証拠** | `src/media.rs`, `src/app/qwen_reading_ui.rs`, `src/app/backup_ui.rs` と専用test最大2file。1R所有返却後。M | Speaker停止要求と実解放/完了を分け、close・stop失敗後も同identityの証拠を保持する。世代の異なる再生完了を採用しない。実経路を通す開始/停止/失敗/閉鎖/再開回帰、未知は拒否する負例を通常/early-trialで確認する。 |
| [x] **1H host全coverageとReady** | `src/app.rs`, `src/app/backup_ui.rs`, `src/app/qwen_reading_ui.rs`, `src/qwen_reading.rs` と設計で特定する媒体境界1file以内。1S後。M | runtime/task、decoder残差、pending/batch/session/ink等の実ownerと未保存内容を網羅し、終了・採用先失効・保全の証拠でReadyを成立させる。未追跡/世代変化/ABA/overflow/未接続を拒否し、観測は非破壊である。C0-01〜05の実host正常Readyと各拒否を独立検証する。 |
| [x] **2 I3-C backup画面** | `src/app/backup_ui.rs`, `src/app.rs`、必要時新補助 `src/app/history_backup_ui.rs`、専用test最大2file。1H＋既存I3-P後。M | 保存済みsnapshotのexportと未収録範囲を表示する。preview差分確認・適用直前再観測で変化を拒否し、返却された保存値だけをUIへ採用する。v1履歴保持/v2全版union・取消し不変・確認前writer0/engine0/POST0、同期apply前の割込なしをUIからbackendまで確認する。 |
| [x] **3 I5残gateとC1** | 解析本体 `tools/acoustic-analysis/src/{praat,process,process_windows}.rs` と既存support/独立試験の必要箇所（最大2file）。C1は1〜2完了後。M、試験だけで足りれば本体dispatchなし | 残gateを既検証/今回実測/非対象に対応付け、起動後取消し・cleanup失敗・wait未確定lease・EXE/script/親dir競合等を既存契約で判定する。資源の実peakと書込bytesを分け、上限/同時1件を維持する。独立runner/Postと保存/backup/process横断C1で阻害指摘を解消する。 |
| [x] **4A 保存済み試行と解析job** | 新 `src/audio_history/jobs.rs`、`src/audio_history.rs`, `src/audio_history/results.rs`, `src/app/qwen_reading_ui.rs`、専用test1file。C1後。M | 原音・固定参照を保存してからrun intent→解析を開始する。結果保存失敗から同RunIdの保存だけ再試行し解析回数を増やさない。取消し/終了/遅延結果/再起動Interruptedと、I3境界への実owner登録・未接続拒否を独立fault/mock回帰で検証する。 |
| [ ] **4B 同試行のQwen評価** | `src/qwen_reading.rs`, `src/audio_history/jobs.rs`, `src/app/qwen_reading_ui.rs`, `src/app/qwen_reading_tests.rs`、必要補助1file。4A後。M | Saved試行の固定音声/参照・接続generation・PreparedIdで毎送信確認とintentを束縛する。ReceivedUnsavedの保存再試行はPOST0、送信後不明は自動再送せず既保存原音/解析を保つ。同意失効・mock POST数・secret sentinel・閉じる/再表示/終了確認・遅延採用五要素を独立回帰する。 |
| [ ] **5A 履歴詳細と原音再生** | 新 `src/app/audio_history_ui.rs`, `src/app.rs`, `src/app/qwen_reading_ui.rs`、必要表示補助/専用test最大2file。4B＋I7後。M | 保存状態・Run版・欠測/警告・Qwen出所を一覧/詳細へ示す。本人/日時/例文一致の確認を既存比較契約へ接続し、未確認/競合を参考表示に分ける。初回/前回/今回の原音hash・Speaker世代・停止を照合し、1/2件、欠損、失敗後の結果保全を検証する。 |
| [ ] **5B 比較表とグラフ** | `src/app/audio_history_ui.rs`、新 `src/app/audio_history_compare_ui.rs`、専用test最大2file。5A後。M | I7結果を再計算せず表/単位別グラフへ同じ値として表示し、0/1件・欠測線切断・異条件・再解析回数を正しく扱う。良否色/自動上達評価なし、日時軸と単位・出所を明示する。日本語、狭幅、拡大、keyboard/表導線を合成UIで確認し、実機確認は別記する。 |

全coverageが5fileに収まらない場合、1Hを設計で特定した独立owner群に分ける。decoder Unknownを消すだけの修正、未搭載I6のfake Ready、手動reset、close/Drop呼出しだけによる停止推定は採らない。I5の残gateもoracle・fixtureが異なる場合だけ分割し、未測定を理由なく恒久的な対象外へ移さない。

## 単位別モデル割当

親提供の利用可能一覧（全てmedium/high対応）に基づく。略号は **A=`gpt-6-astra/high`、X=`gpt-6.3-astra/high`、S=`gpt-6.2-sol/high`、R=`gpt-6.1-sol/medium`** という正確な起動値である。plannerと外部仕様担当は全単位A固定。親のmodel/effort、役定義、品質gateを変更しない。実行metadataは指定と別記録し、未取得値を推定しない。

| 単位 | designer | implementer | test author | test runner | reviewer | 難易度/危険・選定理由 |
| --- | --- | --- | --- | --- | --- | --- |
| 1R（既存維持） | X | X | A | R | X | 高/高。callback寿命・共通Recorder・独立oracleを既存割当で維持する。 |
| 1S | X | X | A | R | X | 高/高。実停止と要求を混同すると復元中の媒体操作を許すため、寿命設計/実装/独立確認を厚くする。 |
| 1H | X | X | A | R | X | 高/最高。全owner網羅、非破壊観測、偽Readyがデータ破壊へつながる。 |
| 2 | X | X | A | R | X | 高/高。UIと永続化の直前再検査、旧形式、返却値採用を横断する。 |
| 3/C1 | X | X | A | R | X | 高/高。OS/process資源・失敗回収・測定証拠の境界を扱う。既存完成分の再実装はしない。 |
| 4A | X | X | A | R | X | 高/最高。保存確定とjob世代・終了の交差、原音保全を扱う。 |
| 4B | X | X | A | R | X | 高/高。送信同意・重複POST・資格情報・結果不明の独立判定を要する。 |
| 5A | X | S | A | R | X | 中/高。表示は既存契約の接続でSol high、確認と再生世代のoracleはA、保存境界はXが確認する。 |
| 5B | X | S | S | R | X | 中/中。確定済みI7と表示値の独立集合oracleがあり、限定描画/試験をSol highへ割り当てる。 |

Rは全行で固定対象・実在一覧・件数・欠測を変更せず記録する担当である。Xのreviewerは作者/実装者と別agentのread-only担当とし、自分の修正を承認しない。モデル名は性能実測の根拠ではない。manifest/lock変更が必要な場合は既存指定 `gpt-6-astra/high` の統合実装役だけが逐次所有する。利用不能なmodel/skillは明示blockerであり無断fallbackしない。役別skillは [開発体制](../../docs/process/development-team.md) を読み、UI担当は `wordweave-egui-ui` を追加する。

## 検証とチェックポイント

- [ ] 各単位：既存設計の適用範囲と限定deltaを確認→必要な独立設計Pre→独立作者の期待/fixture→本体→固定差分の独立runner/Post。新挙動は可能な範囲で実経路のRED/GREENを残す。既存完成機能の補完試験に偽REDを要求しない。0件・compile失敗・fixture不成立を行動REDに数えない。
- [x] 第2〜3段階後C1：I3の原音/metadata保全・復元・旧形式とI5の上限/取消し/回収を独立横断reviewする。保存backendの全再レビューではなく、新境界と既存証拠の接合を確認する。
- [ ] 第4段階後：保存→解析→Qwen mock→保存再試行→再表示とI3 Readyの縦断回帰を実施する。第5段階後はその保存結果→同条件系列→表/グラフ/再生を同じ隔離fixtureで確認する。
- [ ] 最終対象を固定し `cargo test --all-targets --locked` と `cargo build --release --locked --bin wordweave5` を新規実行する。root/変更crateのfmt、`git diff --check`、release EXE hash、source/test/EXE対応、失敗/ignored/filteredを記録する。中間ではfocused検証を基本とし、変更がない合格suiteを単位ごとに反復しない。
- [ ] 独立crateはroot試験に含まれない。既存I10の `tools/acoustic-analysis`、`tools/practice-history`、`tools/qwen-audio` の対象検証・core-only・release要件を接合し、Praat有効構成、通常/early-trialの影響回帰を保持する。具体コマンド/filterは現manifestと一覧で固定する。共有媒体consumerを変えるため単独hostの回帰は第6以降の機能開発とは別に必要である。
- [ ] 既存の権限依存symlink試験の別実行条件、通常並列、復元fixture720秒/子90秒等を維持する。旧ログの成功転用、timeout延長、retry成功だけの採用はしない。実機マイク/再生/IME/pen/TTS/Codex/Qwenと支援技術は自動試験と別の受入欄に残す。
- [ ] 親が最終独立review・検証証拠を統合し、今回範囲の未完と実機未確認を区別して現況/結果/KPIを更新する。commit/push対象へ無関係なdirty文書・未追跡PSSA資料・既存build.logを混入させない。

## リスク・未決・次handoff

最大のリスクは全Readyの偽陽性、保存再試行での再解析/再送信、UI閉鎖でのowner/未保存結果喪失である。identity/epochと実終了証拠、保存と処理の独立状態、負例の回数/bytes oracleで防ぐ。比較では条件不明を同じ系列に混ぜる誤解釈を、既存I7契約と表の明示で防ぐ。共有fileと使用中build artifactは親が所有を逐次返却させる。

未決は1S/1Hの実媒体・runtime・decoder残差の正確な終了証拠、I5残gateの測定方法と既測定範囲、I6詳細API/保存窓口とI8表示fileの分担である。これらは設計工程で解く事項であり、一括開発承認を再要求する理由ではない。外部契約・権限・harness・資源上限・品質基準の変更が必要になった場合だけ具体差分と根拠を親へ返す。

**第1〜2段階の確定した分担は[処理の終了と復元予約](runtime-ready.md)、第3段階は[音響解析の検証設計](praat-stage3-design.md)、第4段階前半は[原音の保存とローカル解析](jobs-stage4a-design.md)に従う。** 所有交差があるので後続の本体/試験編集は1R返却後とする。親の承認・dispatch後、外部仕様deltaと限定設計がそろった単位だけ本書を精緻化する。

本計画は文書・参照・差分の静的検査のみで、実装・テスト編集/実行・build・再委任・git書込は行わない。KPIを読了したがplannerの開始/終了usage counter、週枠、実行model/effort metadataは未取得である。親子包含も未確認として親へ欠測を返す。
