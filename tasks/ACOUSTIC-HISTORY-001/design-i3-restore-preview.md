# I3-P-V/A：preview・適用の接合詳細

2026-12-14。HEAD `f6532c6ed7fa00fa0a8bee61829a212facbde08f`、designer指定 `gpt-6-astra/high`。所有は本書のみ、API/interface Skillを適用した。[P設計](design-i3-restore-prepare.md)、[P-I](design-i3-restore-target.md)、[P-H](design-i3-restore-history-plan.md)、[P-M](design-i3-restore-size-notes.md)、[限定計画](save-resume-plan.md) のAH-AC14–16を詳細化する。P-HのP2二件は親から再Pre PASSを受領したが、P-I2/I3/Hは完成APIと扱わない。P-VはP-M/I/H全Post後、P-AはP-V Post後である。

## 1. 現物・所有・安全な中間差分

現 `Prepared::restore` は公開progress/deck/pathから直接v1を復元し、source読取→memory退避→媒体→通常commitを行う。v2の `VerifiedBackupV2` は書込権限を持たず、marker必須の全内容検証が完成している。P-Vでprepareがv2を返せるようになる時点に、以下のdispatchを**同じ単位で**入れる。

| private source形式 / preview | P-Vのみ完成時 | P-A完成時 |
| --- | --- | --- |
| v1 / None | 従来v1本体 | 同左 |
| v1 / Some | 副作用前Err | 新apply |
| v2 / None | 副作用前Err | 同左 |
| v2 / Some | 副作用前Err | 新apply |

判定は公開progressやpathから推測せずprivate `SourceFormat::{V1,V2}` とpreview有無で行い、legacy本体へ入る前に完了する。v2でincoming=Noneでも拒否を迂回しない。P-Vの新apply入口は副作用なし未実装Errであり、P-Aで置換する。既存v1無preview経路、early-trialでの従来挙動、legacy保存順/期待値を変更しない。UIの新経路接続はC/I6まで行わない。

P-V所有は既定 `backup/restore_prepare.rs`、`backup.rs`、`backup/v2.rs`、`backup/export_v2.rs`、`tests/audio_history_restore_prepare.rs` の5本、P-Aは前2本と `tests/audio_history_restore.rs` の3本である。各専用cfg(test)は同file内を逐次所有する。以下§3のcheck_mediaだけはP-I3のstore.rsに追加設計が必要であり、planner・限定Preへ返す。P-Vへ第6fileを追加しない。

## 2. sourceとpreviewのseal

`Prepared` は既定公開fields/assetsにprivate `SourceSeal` と `Option<RestorePreview>` を加える。source sealはprivate format、絶対source path、marker/deck/progressのexact SHA-256＋byte長、incoming RootRef、manifest媒体列/omissionsを束縛する。Clone/Deserializeなしである。公開pathはprepare時のpath表現も保存して比較し、後の書換えを同じ解決先でも拒否する。実I/Oはsealの絶対pathだけを使う。

prepareは安全なbounded readerでmarkerを読み、objectのversionを重複検出するvisitorで識別する。v1 objectと位置配列は既存Manifest decoderへ渡し、未知field等の従来受理範囲を維持する。v2 arrayは拒否、objectは既存verify_v2へ渡す。sourceでStorageを開かない。v1もmetadata/媒体の安全な祖先・leaf検査を行う。v1のsource参照検証がmanifest媒体列と別に成功する従来条件を、prepare時にv2の完全宣言条件へ変更しない。

v2の既定 `RestoreSourceParts` / `into_restore_parts` はprivate contentからmoveする。共通SourceSeal形成時のbounded metadata再読を既存verify結果のhashと照合し、byte長を捕捉する。一時rawは解放し、巨大なmetadata二組をpreviewに保存しない。`read_v2_file` を `pub(super)` にするだけで既存readerを共有する。公開verify_v2とV3 observerの契約は変更しない。

previewはsourceを改めて完全検証し、prepare sealと一致させる。公開deckはfresh sourceのEntry全fieldをexhaustiveな借用destructureで比較し、answers/replacements/examplesの順序・全fieldも比較する。`deck_text` はtab/CR/LFをspaceへ変えるため、TSV digestだけで公開field不変を判定しない。公開Progressは同じbounded serializerから得る全field bytesで比較し、root/ai_callsを差し替える前に行う。これらはpreview/new applyの拘束であり、従来v1無preview経路へ新しいtyped seal制約を付加しない。

新previewはguardを一度取得し、RのRestoreBase、P-IのRestoreTarget、P-H計画を捕捉する。候補はfresh source progressの非履歴値、ai_callsの日別max、P-H nextである。current全体のbounded bytes digest（stale audio_historyも含む）を別に保存する。memory退避はcurrent非履歴値＋base.history_rootであり、stale rootを保存しない。P-Mで出力deck/候補Progress、旧metadata stamp、intent/migrationを確認し、§3の媒体計画と容量を得る。全seal確認後だけpreviewを発行し、base/target/guardをdropする。

`RestorePreview` はsource seal、絶対target root、current stamp、P-H plan、P-M sizes、媒体のPresent/Missing列、memory stamp/byte長、差分summaryを所有する。guard/RestoreBase/RestoreTargetや媒体payloadは保持しない。memory bytesもUI待機中は保持せずapplyで同一bytesを再生成する。summaryは既定の件数/ID差分・quota/disk上限・omissionsの読取専用値であり、未知/NotObservedを0へ変えない。旧custom.tsv不在と空deckは区別する。

P-Aは同じ生成bodyで新計画を作り、source/public fields/current/旧metadata/対象root、P-H roots/ref列/merged bytes/diff、候補metadata/memory、媒体Present/Missingをpreviewと照合する。相違は全副作用前Errであり再previewへ戻す。retained/空き容量は新実値で判定し、データ計画をrebaseしない。incoming=Noneとv1はbase rootを保持する。

serializer共有はexport_v2.rsに既存 `bounded_deck`、`bounded_json` の `pub(super)` 化と次のwrapperだけを置く。ProgressSnapshotの全field列挙/順序、既存pretty formatter/countingを再利用する。deck用別formatterを作らない。

```rust
pub(super) fn bounded_progress_snapshot(
    candidate: &Progress, root: Option<&RootRef>, limit: u64,
) -> Result<Vec<u8>, String>; // bounded_json(&ProgressSnapshot{...}, limit)
```

memory生成は既存current_snapshot_under_guardの責務（最新root採用/検証）を共有し、既存公開preserve_current_progress wrapperは維持する。新applyはそのwrapperを呼ばず、取得済みguard/baseを使って同じsnapshot内容をbounded生成しP-Iへ渡す。cloneしたcurrentをsnapshotと候補に重複保持しない。current/source候補の既存material_draft/chats制限も既存counting/validate順で確認する。

## 3. 既存媒体leaf・容量

preview前に既知の壊れた復元先媒体を拒否するには、現AssetStore::readのhash/format確認だけではP-Iの保持親/links=1/exact比較を共有できない。P-I3へ次のcrate限定read-only入口を提案する。P-I2へ割り込ませず、追加Pre/所有判断前には実装しない。

```rust
impl RestoreTarget<'_, '_> {
    pub(crate) fn check_media(
        &self, reference: &AssetRef, expected: &[u8],
    ) -> Result<bool, String>; // true=既存exact一致、false=安全に確認した欠損
}
```

P-I3のpublish_mediaの入力検証と既存leaf readonly bodyを共有する。recheck→validate_asset_bytes→保持parentから通常leaf/links=1/identity/長さ/exact EOF確認→Errでもrecheckの順である。欠損assets directoryもtokenの既知欠損観測を確認してfalseとする。NotFound以外、祖先/leafの型違い、破損、読取不能はErr、directory作成/write/temp/cleanupは0である。falseは将来の作成権限ではなく、publish_mediaは改めて既定の欠損/既存検査を行う。

preview/apply事前検査はsource媒体を一件ずつbounded read＋既存validate_asset_bytesで検証し、check_mediaへ借用する。distinct keyは(id,kind)、同key異lengthを拒否し、同一bytesの別kindは別leafなので別計上する。prepareのlegacy assets列/media_count互換は保持し、新計画の重複排除とは分ける。v1のprogress参照媒体がmanifest列にない場合、source参照検証を維持したうえで、復元先に既存exact媒体があることを確認する。存在しなければ新previewは復元不能として副作用前Errとし、無断でmanifest外媒体を取込対象へ追加しない。これはlegacy restoreでの参照確認失敗を前倒しするものである。

`disk_upper = history_added + media_missing_bytes + memory_bytes + migration_upper + intent_bytes + deck_bytes + progress_bytes` をchecked加算する。履歴二つの件数上限はP-Hの修正済み計画で先に判定する。既存正常媒体は0、破損をmissing扱いしない。temp→同じ完成leafの一枠を二重計上せず、旧metadata解放を差し引かない。preview時と最初のstaging直前にP-Iの実available_bytesを取得し、等値許可/不足拒否/取得Err/overflowはwriter0とする。filesystem overheadや他processの容量を予約したとは表示しない。

## 4. private observerと適用順

次はrestore_prepare.rs内だけのseamである。source/target pathはfixture closureが保持でき、observerへtoken・mutable current・writerを渡さない。通常入口はno-op observer、容量写像identity、Rの実関数を渡す。新global hook、public fault API、asyncは設けない。

```rust
enum RestoreEvent<'a> {
    Prepared, PreviewReady, BeforeStage,
    AfterHistory(&'a BlobRef), AfterMedia(&'a AssetRef),
    BeforeMemory, AfterMemory, BeforeCommit,
}
enum CapacityPhase { Preview, BeforeStage }
fn prepare_with_observer<O>(path: PathBuf, limits: super::Limits, observer: &mut O)
    -> Result<Prepared, String>
where O: for<'a> FnMut(RestoreEvent<'a>) -> Result<(), String>;
fn preview_with_hooks<O, Q>(prepared: Prepared, storage: &Storage, current: &Progress,
    observer: &mut O, capacity: &mut Q) -> Result<Prepared, String>
where O: for<'a> FnMut(RestoreEvent<'a>) -> Result<(), String>,
      Q: FnMut(CapacityPhase, u64) -> Result<u64, String>;
fn apply_with_hooks<O, Q, C>(prepared: Prepared, storage: &Storage, current: &Progress,
    observer: &mut O, capacity: &mut Q, commit: C) -> Result<(Vec<Entry>, Progress), String>
where O: for<'a> FnMut(RestoreEvent<'a>) -> Result<(), String>,
      Q: FnMut(CapacityPhase, u64) -> Result<u64, String>,
      C: FnOnce(&RestoreBase<'_, '_>, &str, &Progress, Option<&RootRef>)
          -> Result<Progress, String>;
```

Qは**実available_bytes成功後だけ**値を受ける。取得Errを成功へ変えず、QのOk/Err後にもtarget.recheckを行ってから値/Errを反映する。Cの通常値は `save_history_restore_under_guard`、試験のCは呼出し回数/借用候補を記録して同じ実関数へ転送する。偽の保存成功/Progress返却をoracleにしない。最終検査後から実RまでCでpath変更等を注入しない。

| eventの位置 | observer後、保持Result反映より先に行う検査 |
| --- | --- |
| Prepared：形式別prepare検証後/返却前 | source raw三metadata seal＋source全closure/媒体再検証。targetなし |
| PreviewReady：計画と初回容量判定後/preview発行前 | target.recheck、source/public fields/current、P-M旧exact CAS、媒体状態、P-H再計画を照合。容量Qはこのevent前に終了 |
| BeforeStage：applyのpreview照合後/最初のpublish前 | target.recheck、source全検証・public/current/旧metadata、P-H再計画、全媒体状態、memory/candidateを再照合→実容量再取得・Q後recheck。ここまでwriter0 |
| AfterHistory / AfterMedia：各publishのexact確認後 | target.recheck、source三metadata/current/旧metadata、今回のobjectのsource参照とtarget exact bytes。bufferはこの後解放。過去に完了したobject全件は次のBeforeMemoryと最終検査で再確認 |
| BeforeMemory：全history/媒体staging終了後/退避前 | target.recheck、source全検証/current/旧metadata、target next全closure、全予定媒体・全staged参照の検証 |
| AfterMemory：preserve_memory成功後 | 上記＋target.recheck_memory(予定exact bytes) |
| BeforeCommit：R呼出し直前 | target.recheck→source全seal/current/public/旧metadata・target next全closure/全staged参照/全媒体・memory exactを再照合→P-M sizes一致 |

全eventは `let observed = observer(event)` として保持し、targetがある場合はその同tokenのrecheckを最優先する。identity/seal違反を優先し、後検査が全成功でもobservedがErrなら停止する。target失効後に別pathを採用して読取/cleanupを続けない。無変更Errでも後検査は省かない。容量QやCは追加observer点ではなく上記の限定役割である。

stagingはP-H missing source refs（incoming元root込み）→merged root最後→媒体missingの順で一件ずつpublishし、共有payloadを集めない。既存媒体は事前check_mediaで確認し、最終にも再確認する。退避は予定memory bytes一組をP-Iへ渡し、R完了/失敗までrecheck_memory用に保持する。BeforeCommitの後検査成功後はP observerを挟まず、同RestoreBase/deck/candidate/incomingでRを一度呼ぶ。返値はR実保存Progress＋予定deckだけである。R以後にP独自rollback/pending削除/reunion/cleanupを行わない。事前失敗は全ledger不変、staging開始後の失敗は旧metadata/rootを保ち追加object/temp/memoryを残す。intent後の既知未完了/不明・block/復旧はRの既定責任である。

## 5. 独立証拠・引継ぎ

| AC / 境界 | 必須oracleと到達先 |
| --- | --- |
| AC16 / 中間dispatch | P-Vだけのv2 None/Some、v1 Someは全ledger不変Err、v1 Noneは旧成功oracle。P-A後にSomeだけ新実Rへ到達。外部prepare targetで確認 |
| AC16 / seal | v1 object/位置配列、v2 strict/array拒否。public path/deck（TSV同値になるtab変更を含む）/Progress、source metadata/closure/媒体、current draft、旧disk変更を別caseにし新適用0。private observerと外部targetで分担 |
| AC14 / preflight | 既存同bytes媒体0追加、同長破損/dir/hardlink/読取不能はstaging0、missing/別kind/重複の容量、等値/1不足/overflow/実取得後Err。Q注入を実disk-fullと呼ばない。check_mediaのnative到達はP-I3側 |
| AC15/16 / apply | v1現root保持、v2全版/trash、ai_calls最大、日本語draft exact保全。各eventのErr/正常、source/target後検査、R呼出し0/1、R実返値採用。各publish前後はP-I3証拠と接合 |
| AC16 / memory identity | AfterMemory/BeforeCommitで同内容別backupsへの実差替えOk/Err、無変更Err/Okを分離。前3件R0・注入後両tree追加write/cleanup0、正常R1。差替え不成立を拒否PASSにしない |
| AC16 / 実R中断 | 下記固定metadataのOS衝突をP-Aから通す。Rの詳細checkpoint/第三状態/unknownは既存R private試験へ分担し、P-A直接到達と区別 |

実R中断fixtureは、既存custom.tsvをWindows readonly handleで開き `share_mode(FILE_SHARE_READ)` にして保持する。通常読取/CASは許可し、rename/replaceをOSに拒否させる。fixtureはpreview前に用意し、正常対照では同じ内容をlockなしで適用する。失敗caseではP-Aのstaging/memory完了、実R一回、専用pending発行、最初のmetadata置換失敗、旧deck/progress保持とpending exact残存を確認する。handle解放・Storage終了後に別processの既存復旧入口で完了することを検査する。preflightで止まる環境、pending不在、通常読取も拒否されたfixtureは実R中断未到達でありPASSにしない。archive先はpid+nanos名であるため予測やsleep競合で衝突させない。自然なOS衝突が成立しなければ既存R証拠だけでP-A end-to-endを合格にせず、追加test接合をplannerへ戻す。

追加判断はP-I3 check_mediaの設計/限定Pre・作者所有だけである。P-V/Aの本体file数とC/I6の未決を維持する。P-V/A作者は既定external targetとrestore_prepare.rs専用cfg(test)の実在case/非0件を確定し、RED→本体→runner/Postへ進む。既存v1/V3/E bytes・P-M/H・Rの影響回帰を接合し、未到達/未実測を分ける。本書は静的設計のみで、実装・試験/build・実機・git書込は未実施、usage/model実行metadataは未取得である。
