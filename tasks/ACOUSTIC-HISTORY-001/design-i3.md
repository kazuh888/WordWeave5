# I3 backup v2 内部設計

2026-12-13 / ACOUSTIC-HISTORY-001。designer 指定は `gpt-6-astra/high`（[再開計画](save-resume-plan.md)）。実行 metadata と開始・終了 usage counter は未取得である。所有は本書だけであり、本体・テスト・計画・品質 gate を変更しない。完了境界は最初の pure union 単位の契約と、後続の復元・UI 接合を独立レビューへ渡すことである。本書単独で実装開始・製品受入を承認しない。

入力は承認済み [spec.md](spec.md) AH-AC15/16、[design.md](design.md) §5/9、[design-i0.md](design-i0.md) §5、[design-i2.md](design-i2.md) の保存権限、[implementation.md](implementation.md) I3、[tests.md](tests.md) の障害行列である。元文書に残る採否待ちは I0 §1 の承認引継ぎと区別する。親から I2-T02 全 consumer 集約 Post PASS を受領した。着手入力は `b793f00`＋I2b-C 検証済み差分、照合中の HEAD は親の commit により `7d09d1c651c86a1fb2ae65af9275caa0604a2b8a` であった。既存未 commit 差分を保持する。

適用 Skill は `agent-skills:api-and-interface-design` と `wordweave-egui-ui` である。REST・別 DB・共通永続化 framework は追加しない。

## 1. 現物根拠と責任

| 根拠 | I3 の判断 |
| --- | --- |
| `src/backup.rs::legacy_export_bytes_under_guard` | candidate または disk に履歴があれば v1 export を宛先作成前に拒否する。既存入口・拒否回帰を残し、別 v2 入口を追加する |
| `Prepared::restore`、`current_snapshot_under_guard` | 未保存メモリ draft 退避、ai_calls 最大値、実保存 Progress の返却を維持する |
| `src/commit.rs::save_progress` / `recover_with_io_under_guard` | 教材 intent は old_root==new_root のみ許可する。通常 save を union の権限へ拡張しない |
| `HistoryReader::verify_closure`、`closure::ReadSession` | previous revision、全 run/result/reflection、原音を検証する。閲覧用 partial view は restore の証拠にしない |
| `practice_history::HistoryRoot::validate` | sequence は root 内で一意、next は全 sequence より大きい。receipt の revision は root 以下、affected は root 内に存在する |
| `audio_history::recovery::inventory` | 未参照 object、recovery、work/temp を含む retained bytes が quota の根拠である。到達可能 closure の合計へ置換しない |
| `ExternalExportGuard` と外部宛先 helper | write-block 中の安全な外部退避を可能としつつ、root 内部・alias・reparse・既存宛先を拒否する。別の path 安全規則を作らない |

履歴 DTO は引き続き practice-history の所有である。今回の union は WordWeave5 の backup 方針なので host adapter `src/audio_history/backup.rs` に置く。I7 の純比較を変更しない。後日二 host で必要となっただけで自動的に shared crate へ移さない。

## 2. 最初の実装単位 U：純粋 union

所有候補は本体 `src/audio_history/backup.rs`、`src/audio_history.rs` の module/re-export と独立作者 `tests/audio_history_union.rs` の計3本である。I7-host の module 所有と逐次化する。公開契約は以下とし、具体名を実装者が独断で変更しない。

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnionRoot {
    KeepCurrent,
    UseIncoming,
    Merged(HistoryRoot),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryUnionPlan {
    pub root: UnionRoot,
    pub added: Vec<TrialId>,
    pub duplicates: Vec<TrialId>,
}
pub fn plan_history_union(
    current: Option<&HistoryRoot>,
    incoming: Option<&HistoryRoot>,
) -> Result<HistoryUnionPlan, HistoryError>;
```

この関数は filesystem/hash/時計/ID 発行/gate/engine/通信に触れない。型は計画値であり、closure 検証や書込権限の証明ではない。関数自身は存在する両 root を `validate()` し、後段 adapter が実 bytes と closure を検証する。入力を変更しない。

1. incoming=None は KeepCurrent、両方 None も同じである。current=None / incoming=Some は UseIncoming とし、元 root の参照・順序・receipt を再利用する。incoming の全 TrialId を `(admitted_sequence, TrialId)` 順で added に返す。
2. 両方 Some の同 TrialId は `TrialHead.document` の hash と bytes が完全一致するときだけ duplicates へ入れる。異なれば `Conflict` で全体を拒否する。revision の新旧を比較して勝者を選ばない。trash/Active の差、注記・結果追加による別 revision も衝突である。
3. root revision と admitted_sequence の差だけを Trial 内容衝突にしない。既存 TrialHead はそのまま保持する。incoming にしかない Trial を `(incoming admitted_sequence, TrialId)` 順に並べ、current.next_save_sequence から連番を付ける。既存順序を変更せず、取込み内の保存順を保持するための内部写像である。added はこの追加順、duplicates は TrialId 昇順で返す。
4. receipts は OperationId ごとの union とする。同 ID は `OperationReceipt` 全 field（request、committed_revision、順序を含む affected）が一致する場合だけ重複である。不一致は `Conflict`、上書き・改名・削除・成功扱いをしない。取込 receipt の原値を維持する。
5. 新 Trial と新 receipt がともに0なら KeepCurrent。root の版差、incoming の next 値、sequence 差だけでは root を生成しない。新 receipt のみがある場合は Merged である。
6. Merged は `schema_version=1`、`revision=max(current.revision,incoming.revision)+1`、current.next に追加 Trial 数を加えた next を持つ。全加算は checked、overflow は `LimitExceeded`。merged.validate の root 8MiB 制限も適用する。高い incoming revision の receipt を捨てたり書換えたりせず包含するために max を使う。no-op では max+1 を計算せず、上限値の no-op も成功する。
7. 構造検査は current→incoming の順に行い、既存 ContractError→HistoryError 変換を使用する。未知版は UnsupportedVersion、不正構造は対応する既存種別、同 ID 内容衝突は Conflict である。複数の独立不正がある場合の特定の最初のメッセージは新しい利用者契約にしない。

**作者への oracle。** U01 None/空/root 採用、U02 同一・部分集合 no-op と入力不変、U03 異 ID で原音共有・現在順保持・取込順写像、U04 同 TrialId の全内容衝突（片方が trash を含む）、U05 root 版/sequence 差だけの重複、U06 receipt 一致/不一致の各 field・receipt だけ追加、U07 next/revision overflow と no-op 上限値、U08 未知版/不正 sequence/affected/8MiB、U09 出力決定性である。手製 root/期待値を用い、実装関数を期待値生成へ使わない。U では原音 bytes や closure 未検証を合格根拠にしない。

## 3. V/E：形式境界、snapshot、参照閉包

既存 `export` は明示 v1 互換入口として残す。新 `export_v2` を完成後に UI へ接続する。v1 の history 混入拒否、disk history だけを持つ場合の拒否、unknown manifest 拒否、宛先未作成の回帰を削除・反転しない。`prepare` は v1/v2 を明示 dispatch し、unknown を v1 として読まない。

v2 manifest は既存 deck/progress hash と教材 assets に加え、必須 `history: { root: Option<RootRef>, objects: Vec<BlobRef> }` と `omissions` を持つ。None の objects は空、Some の objects はその root を含む **厳密 closure と集合一致**し、SHA 昇順・重複なし、同 hash 異 length は拒否する。progress.audio_history と manifest root の完全一致を要求する。欠落 history field を None と解釈しない。manifest 全体は現 8,000,000 bytes、deck 64,000,000、Progress 100,000,000 の上限を維持し、上限増加は別判断とする。history object は `audio-history/assets/<sha256>.bin` に既存 AssetStore FileBlob 形式で置く。manifest 内の任意 path を実行・解決しない。

`audio_history/backup.rs` に crate-private `VerifiedHistorySnapshot` を置く。private fields は `reference: Option<RootRef>, document: Option<HistoryRoot>, closure: VerifiedClosure`。生成は `HistoryReader` で root exact bytes を読み、同 root 全 closure を検証する一つの関数に限定する。None は空 closure である。`ReadSession::document` を使い、既存 traversal から root 文書も返す小さな共有 helper を抽出する。parse/verify を別ルートへ複製しない。schema 上限と 100,000 nodes を維持し、既存 retained 超 quota の読取は retained 計測/u64 上限の既存方針を使う。quota と読取安全上限は別である。

計画から RootRef への変換では KeepCurrent/UseIncoming は検証した元参照をそのまま使い、元 JSON を再 serialize しない。Merged だけを `serde_json::to_vec` で一度生成し、その exact bytes/hash/length を publish・容量・intent・replay の共通計画値とする。pretty/compact の違いを意味的一致で許可しない。

export は ExternalExportGuard を1回取得し、strict pending 確認→disk Progress/root 捕捉→その root の全 closure 検証→教材参照検証・全 assets inventory→serialize/容量見積→新規外部宛先作成→全 object/教材 bytes の copy・読戻し hash/length 照合→manifest 最後、の順である。UI candidate の非履歴 fields は従来の export 意味を保ち、audio_history だけを捕捉した disk root に置換する。未commit root を candidate から採用しない。manifest 公開前の失敗は未完了 directory として残り、prepare は拒否する。既存原音・残存物を自動削除しない。

omissions は保存済み root に含まれない範囲の説明であり、復元の実行指示ではない。永続済み Running/Sending 記録は元状態をそのまま収録する。未保存の原音/report、実行中の計算/送信そのもの、未確定 recovery 候補を完了結果として数えない。recovery 候補は operation と既存 RecoveryState 相当の診断要約だけを別欄へ記録し、mutation_json・recovery intent・work/cache・資格情報を輸入しない。復元後は既存再起動解釈に従い Running は Interrupted、Sending は送信/結果不明の表示となり、自動書換え・再開をしない。I6 の揮発結果 snapshot との正確な接合は §8 に分離する。

prepare は source ancestry/各 directory/leaf の link・reparse と型を検証し、bounded read・version/hash・DTO・教材参照・history 全 closure・manifest 集合一致を読み取りだけで確認する。外部 backup に Storage::open/at して app.lock を作らない。v1 は history 非null を拒否し、既存 root 保持は適用時の最新正本で行う。

## 4. P：差分確認と容量

`Prepared` の公開 deck/progress を書込権限にしない。v2 restore 用に private な `RestorePreview` を追加し、`Prepared::preview(self, storage: &Storage, current: &Progress) -> Result<Self, String>` で構築する。UI には読み取り専用 summary accessor を渡す。既存 v1 prepare/restore 呼出しは互換を維持するが、新 UI は両形式で preview を通す。preview のない v2 restore は拒否する。

preview は source manifest/deck/progress の exact digest、現 disk deck/progress の exact bytes 同一性、current メモリ Progress の digest、両検証済み root、union 計画、教材差分と Trial added/duplicates/trash 数、未収録範囲、容量見積を束縛する。private であっても apply では再検証する。データ本体を digest だけで復元可能と扱わない。確認画面を開いたまま source・現 root・disk metadata・current draft が変われば、適用せず新 preview/再確認へ戻す。新状態へ暗黙 rebase しない。

履歴追加 bytes は現 inventory にない取込 closure object と生成 union root の exact serialize bytes の distinct hash 合計である。共有原音は一度だけ数える。現 inventory の全 retained と加算し quota ちょうどは許可、超過は object publish 前に拒否する。temp/work が残れば次回計測に含む。履歴以外の教材 assets、旧 metadata/未保存 memory 退避、新 intent と atomic temp に必要な disk 領域は別表示・検査とし、履歴 quota に偽装しない。disk 空きは事前目安であり、I/O 失敗処理を省かない。実際に書く直前にも再計測する。

復元後 Progress の非履歴 fields は従来どおり backup の値、ai_calls は current との最大値である。現在の未保存 draft は独立 recovery file に保全する。union するのは音声履歴だけであり、教材/Progress 全体の merge に変更しない。履歴 no-op でも教材復元は別に実行し得る。v1 は最新 root 完全保持、v2 の None は履歴なしとして同じである。

## 5. R：専用 intent/CAS と共通復旧

同じ `pending-material-commit.json` を使い、全既存 writer の pending guard を維持する。別 pending file だけを追加して既存 writer から見えなくする案は採らない。既存 Intent に無視可能な field を加えるだけの案も、旧 reader が権限差を認識せず replay するため採らない。

新 wire は必須 `version:2, kind:"history_restore", transaction:{old_deck,old_progress,deck,progress}, history:{base,incoming,next}` の envelope とし deny_unknown_fields を使う。base/incoming/next は `Option<RootRef>`、欠落不可である。旧 root と新 root は Progress からも得て一致を要求する。旧 Intent reader が必須トップレベル deck/progress の欠落で拒否する形を維持する。旧無印 Intent は既存 root 同一制約のままで読む。unknown version/kind や envelope と旧形の混成を拒否する。v1 export の拒否とは別の wire である。

`src/commit/history_restore.rs` を commit の private submodule とし、以下の責務を置く。

- `capture_restore_base_under_guard`：既存 strict exact reader で旧 deck/progress を取得し、private `RestoreBase` に保持する。guard は外で1回だけ取得し再入しない。
- `save_history_restore_under_guard`：RestoreBase、復元候補、取込 root/予定 root を受け、旧 snapshot/CAS、両 closure と pure union 再計算、予定 root exact serialize/hash 一致を検査した後だけ専用 envelope を発行する。caller の RootRef/closure だけを信用しない。
- 専用 envelope の検証は save と recover の共有関数とする。recovery は staged 済みの現ローカル object だけから base/incoming/next を検証・再計算する。外部 backup path に依存せず、途中の current root を基底に再 union しない。

通常 material save は envelope を発行できず、通常 recover 分岐も base→None、base→別root、旧 Progress 不在→Some を拒否し続ける。専用分岐だけが validated union を許可する。I1 の public PublishedHistory、I1 operation receipt、mutation intent を restore 権限として偽装しない。restore の再実行識別は pending exact bytes と旧新 metadata に束縛し、union のための偽の I1 receipt を作らない。

復旧実装は既存 `recover_with_io_under_guard` の書込ループ・RecoverySnapshot・結果不明判定を共用する。decode/履歴権限の事前検証だけを分岐し、共通本体には同じ Intent の旧新 exact strings を渡す。archive が保持するのは envelope を含む元 pending exact bytes である。旧 intent の serialize 形式や既存 fault 順序を変えない。early-trial は専用 envelope を明示拒否し、history を無視して復旧しない。

## 6. 適用順と障害状態

restore coordinator は `src/backup.rs` が所有する。apply 開始で共通 ProgressWriteGuard を1回取得し、strict pending、write-block、snapshot 同一性、全 source/target closure、union、容量を再検査する。その後にのみ次へ進む。

1. 必要な全 history object（incoming 元 root も含む）・教材 assets を不変 publish し再読する。union root は最後に publish し、その全 closure を target 側で確認する。metadata はまだ変えない。
2. 旧 disk snapshot とメモリ draft を保全する。既存 memory 退避 helper を under_guard へ接合し、外側 wrapper も維持する。wire1 退避は既存 preserve_v1_before_v2 helper を使い exact bytes を保持する。
3. 全検査済み old/new と専用 proof を serialize し、旧新 64/100MB と escaped intent 350MB を検査する。これらサイズ検査は publish 前の計画時にも済ませる。元 snapshot/pending/guard を再確認した後で pending を atomic publish する。source の変化は再確認・拒否であり自動取込しない。
4. pending exact bytes を確認後、共通 recover により deck→Progress の順で書込み、両 exact bytes と next closure を確認する。Progress root 公開が履歴全体の commit point である。途中に一部 Trial だけを root へ足す保存はしない。
5. pending を既存 backups へ archive し、消失/退避 exact bytes と両 metadata の new 一致を確認して初めて成功 Progress を返す。UI は返却値だけを採用する。

| 状態/失敗 | 正本・再試行 |
| --- | --- |
| Preview/確認取消し/事前検査拒否 | ledger 不変。writer/engine/transport 呼出し0 |
| object publish 中、intent 前 | 旧 metadata/root を保持。追加 object/temp は未参照として保持し使用量へ算入。成功表示しない |
| pending 公開後、deck/Progress 途中 | pending を保持し通常 writer 拒否。旧/新の既知組合せから同じ intent を完了し、rollback・union 再計画をしない |
| atomic が Err でも実 disk は new | 実 exact bytes と closure/pending を検査する。Err だけで旧状態と判定しない |
| 第三 bytes/再読不能/pending 改変 | 共通 write-block・要回復。既存 bytes を補修・削除せず成功にしない |
| 両 new・archive 完了後の遅い取消し/通知前終了 | 保存済み事実を保つ。再起動から解析/送信0、同じ backup の再取込みで Trial/receipt 重複0 |

UI の確認取消しは書込開始前に完結する。現行同期 restore に新しい中断操作を無断追加しない。後続で worker 化する場合は cooperative token を intent 発行前だけの中止境界に使い、intent 後は結果照合と復旧を優先する。処理世代・controller の停止確認は I6 接合が必要であり、復元結果から job を生成しない。cleanup 失敗を原音削除で解決しない。process 中断の保証と OS 電源断・媒体故障の未検証を分ける。

## 7. 最大5fileの段階と受入対応

以下は planner 精緻化候補であり既存割当を自動変更しない。各段階で独立作者→最小 API→独立行動 RED→本体→runner→Post とし、同じ本体/cfg(test) は逐次所有する。新 test 名は予定であり実在・実行済みとしない。

| 段階 | 本体と独立テスト（最大数） | 受入と seam |
| --- | --- | --- |
| U | audio_history/backup.rs、audio_history.rs、tests/audio_history_union.rs（3） | AC16 重複/衝突/順序/receipt/no-op、§2 U01–09 |
| V | audio_history/backup.rs、audio_history/closure.rs、backup.rs、tests/audio_history_backup_v2.rs（4） | AC15/16 v1互換、v2 strict decode・全版/trash closure、未知版/破損/欠落/余剰、読取 ledger 不変 |
| E | backup.rs、audio_history/backup.rs、store.rs の必要最小外部 helper 接合、tests/audio_history_backup_v2.rs（最大4） | AC16 保存済み snapshot、history付き v1 export 拒否維持、宛先安全、manifest 最後、copy 前後 fault・hash再読、外部 write-block export |
| R | commit.rs、commit/history_restore.rs、audio_history/backup.rs、tests/audio_history_restore_intent.rs（4） | AC16 専用権限・純計画再検証・4旧新状態・第三状態・移行/各既存 checkpoint・archive 不明・旧無印拒否維持 |
| P | backup.rs、audio_history/backup.rs、commit/history_restore.rs、tests/audio_history_restore.rs（4） | AC16 preview/CAS、容量境界/残存物、未保存draft/ai_calls、実保存返却、途中中断の全体原子性 |
| C | app/backup_ui.rs、backup.rs、app/harness_tests.rs（必要時）、tests/audio_history_backup_v2.rs（最大4） | AC15/16 確認前適用0、取消し ledger不変、日本語/狭幅/拡大、engine/POST spy 0、成功値のみ採用 |

R は U/V 後、P は R/E 後、C は P と I6 の実行状態 snapshot/停止境界確定後である。I6 接合で controller 変更が必要なら C へ6本目を足さず、既存担当の別単位へ戻す。U/V/E の完了を全 I3 受入としない。

独立テストは実データを使わず、手製 source/target roots と全 file/dir ledger を用いる。Running/Sending、失敗/不明、複数 result 版、previous、reflections、trash、同 hash 原音を含む fixture で source/target bytes を照合する。receipt衝突時に無関係な追加 Trial も適用0であること、復旧 proof の base/incoming/next 差替え・自己整合した別 root を拒否することを必須とする。gate 再入/poison/write-block は既存の別 process seam を再利用し、reset API を増やさない。

focused は各 test target の実在後に `cargo test --locked --test <target>`、private fault/復旧は既存 lib target の限定 case で行う。通過済みの全テストを U ごとに再実行しない。影響に応じた既存 backup/material/history 回帰を実施し、Windows delivery の全 target test/release build と既定 I10 gate は維持する。

## 8. UI 接合、未決、handoff

既存 backup confirmation に教材置換件数と別に、履歴追加/同一重複/trash/衝突、追加容量、未収録範囲を表示する。衝突・破損・容量不足は適用ボタンを無効にし、クリック/キーボードで理由を読める。確認は束縛済み preview に対してだけ有効である。キャンセルで source/target を変更しない。v1 は「音声履歴は含まれない。現在の音声履歴は保持する」と表示する。trash は backup 内でも保持し、この画面に完全削除/容量解放操作を追加しない。

既存 `Button`/`UiControls` を使い日本語 glyph の両軸中央揃えを維持する。本文は折返し・縦 scroll、狭幅では件数/容量を縦に積み、下部の復元/キャンセルを画面内に残す。空・長い日本語・大きな件数、標準/拡大 scale、狭幅、enabled/disabled/focus/keyboard を既存 harness で確認する。raw button 導入を検索で検査する。幾何試験と Windows DPI/実画面確認は別 evidence とする。新しい装飾/画面刷新は含めない。

未決は次の3点であり、pure U の実装を妨げないが該当段階の開始前に解消する。

1. **I6 controller 接合**：現 I3 範囲には揮発 report/進行中処理の一覧 API がない。omissions の正確な件数と restore 前停止確認を架空の0件で埋めない。I6 designer へ `BackupRuntimeSnapshot` 相当の immutable 表示 DTO と世代の採用失効契約を返す。新しい自動取消し・自動破棄・復元による再始動は仕様へ戻す判断である。
2. **外部 wire 詳細**：omissions 内の未確定候補をどこまで持ち運ぶかは「診断要約のみ、実行権限なし」という本案を V の独立レビューで固定する。未保存原音/結果そのものを復元可能と約束する拡張は承認済み snapshot 契約に含めず spec へ戻す。
3. **実装分割の所有確定**：新 commit submodule、外部 helper の必要性と C の停止 seam は planner が確定する。小さな helper 抽出で既存の exact reader/recovery/外部 path 安全処理を共有し、重複実装で5fileを見かけ上守らない。

親への先行 handoff は §2 の正確な型・U01–09、次に本書全体の独立設計レビューである。実装者は試行内容の優先順位・receipt 衝突解決・自動再解析を追加しない。作者は旧 v1 export 拒否と通常教材 root 同一性の既存期待値を維持し、新 v2 入口/専用 intent の期待値を別に作る。文書段階の検査は参照・差分のみであり、runtime 動作・native UI・実 API・電源断は本担当で未検証である。
