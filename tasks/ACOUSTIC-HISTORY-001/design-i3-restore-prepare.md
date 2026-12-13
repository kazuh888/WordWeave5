# I3-P：復元前の差分・保全・適用の限定設計

2026-12-13。designer指定 `gpt-6-astra/high`、API/interface Skillを適用する。所有は本書のみである。基準HEADは親指定 `95df2d4`、V3/E-R/D/SのPost完了を受領した。Rは [専用intent設計](design-i3-restore-intent.md) と [wire補足](design-i3-restore-wire-notes.md) の承認署名だけを前提とし、進行中commit実装の合格を仮定しない。入力は [I3設計](design-i3.md) §4/6/7/8、[限定計画](save-resume-plan.md)、[spec](spec.md) AH-AC14–16である。P本体はR3 Post後、以下の追加所有をplanner/限定Preで確定してからである。コード/既存文書/試験は未変更・未実行、実行metadata/usage counterは未取得である。

## 1. prepare・previewの拘束

既存 `backup::prepare(PathBuf) -> Result<Prepared,String>`、Preparedの公開deck/progress/path、media_count/restore署名は維持する。prepareはraw manifestのversionを読んでv1/v2へ明示dispatchし、未知版/重複versionを拒否する。v1の既存Manifest decoderはobjectに加え **`[1, deck_hash, progress_hash, assets]` の位置配列も受理する**。したがってraw判定をobject専用にせず、arrayは従来Manifest decoderへ渡し、型/長さ/version=1を従来どおり検査する。配列をv2へ変換せず、新v2の位置配列は拒否する。v2は完成V3だけを使い、v1は既存decoder・history非null拒否を保つ。両方ともsource ancestry/leafの安全性と上限をV3 readerで確認する。unknown fields等のv1既存受理範囲をv2 strictへ勝手に変更しない。外部sourceでStorageを開かない。

```rust
// backup.rsの既存Preparedへprivate source seal / Option<RestorePreview>を追加。
impl Prepared {
    pub fn preview(self, storage: &Storage, current: &Progress) -> Result<Self, String>;
    pub fn restore_summary(&self) -> Option<&RestoreSummary>;
    // 既存restore(self, storage, current)の署名は不変。
}
pub struct RestoreSummary { /* private、下記の読取専用値 */ }
struct RestorePreview { /* private seal、計画、summary。Deserialize/Cloneなし */ }
```

summaryは教材の旧/新件数・追加/変更/除外ID、履歴added/duplicates/next件数とtrash件数、履歴root変更有無、媒体数、omissions、履歴quotaとdisk見積を読取専用で持つ。教材は既存EntryのTSV内容単位で比較し、履歴のunionを教材mergeへ拡張しない。旧custom.tsv不在は不在として保持し、未知/読取失敗を0件にしない。標準教材との画面上の比較はCの既存データ接合で確認する。衝突/破損/不足はErrであり適用可能previewを発行しない。新UI/文言・操作は本書の対象外である。

previewは短時間だけ共通ProgressWriteGuardを取得し、Rのcaptureでstrict pending無し/書込許可/旧exact metadata/rootを捕捉する。sourceを再検証し、current全体のbounded serialize digest、source marker/deck/progressのexact digest、target絶対root、Rの旧metadata stamp、両root/union/必要ref列を束縛する。サイズと容量の事前検査まで読み取りのみで終え、guard/RestoreBaseをUI待機へ持ち越さない。公開Prepared fieldsは権限ではなく、確認済みsourceからの値と不一致ならpreview/applyを拒否する。

適用時は一度取得したguardを最後まで保持し、新しいRestoreBaseで同じ計画を再計算する。source metadata/closure、target旧exact stamp、current digest、出力deck/Progress stamp、root/union/ref列がpreviewと一致しなければ副作用前に拒否し、再確認へ戻す。空き容量は再取得し、不足時拒否するが単なる空き増減でデータ差分を勝手に作り直さない。CAS本体は最後もRが旧**exact bytes**を比較する。digestだけで旧bytesや確認済み権限を再構成しない。

v1またはv2 incoming=Noneは次rootを現正本と完全一致させる。ai_callsは従来どおりbackupとcurrentの日別最大値、その他非履歴はbackup値である。v2はpreview無しrestoreを拒否する。preview無しの既存v1 restore経路と既存oracleは残し、既存UIを今回変更しない。preview経由の新適用はR専用入口のearly-trial拒否に従う。旧v1/early-trialの従来入口を専用kindへ付け替えず、Cがこの制限を解消せず新経路へ接続しない。

## 2. metadata・escaped intentの事前確認をRと共有する

PだけでJSON escape量やR3のProgress bytesを再実装しない。R3 Post後の別単位P-Mで、commit/history_restore.rsとcommit.rsに以下の**crate限定read-only**接合を追加する提案である。R1の現所有・署名は今変更しない。

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RestoreMetadataStamp { pub(crate) sha256: Sha256, pub(crate) bytes: u64 }
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RestoreMetadataSizes {
    pub(crate) old_deck: Option<RestoreMetadataStamp>,
    pub(crate) old_progress: Option<RestoreMetadataStamp>,
    pub(crate) deck: RestoreMetadataStamp,
    pub(crate) progress: RestoreMetadataStamp,
    pub(crate) intent_bytes: u64,
    pub(crate) migration_upper_bytes: u64,
}
pub(crate) fn check_history_restore_sizes_under_guard(
    base: &RestoreBase<'_, '_>, deck: &str, candidate: &Progress,
    incoming: Option<&RootRef>,
) -> Result<RestoreMetadataSizes, String>;
impl RestoreBase<'_, '_> {
    pub(crate) fn deck_text(&self) -> Option<&str>;
}
```

baseのStorage/guardを使い、ensure_writable・pending無し・旧exact CASを再検査する。new deckのparse、candidateのwire2/構造、base/nextの対応、RootRef値と旧新64/100MBを検査し、R3が発行するProgress serializerとR1の専用envelope formatterを共有して350MB escaped capを調べる。**未stageのincoming/nextをtargetで読まない。** これはサイズ確認でありunion/全closure権限の成功ではない。R3 saveはstaging後に既定authority検証を省略せず行う。

R1のprivate encode_restore_pending署名を維持したまま、内部の借用transaction DTO＋限度付きwriterを共有bodyへ小さく抽出する。encoderはVecへ、サイズ確認はcounting sinkへ同じformatterを流す。旧exact Stringや350MB envelopeの余分な複製を作らず、候補Progressの一時bytesはstamp/計数後に解放する。書込時のR3も同じmetadata生成bodyを使う。getterは旧deckへのborrowだけである。大小境界・escape・None/emptyの独立oracleと既存R1/R3 bytesを維持する。

migration_upper_bytesは旧Progressがwire1ならそのexact長、そうでなければ0である。既存M退避が存在する場合も上限見積として計上し、これを正確な追加量と表示しない。サイズ確認にはM/file/pending作成、normal/history writer、engine/送信の呼出しがない。独立試験は未stageの正当な参照でもサイズ確認だけは成功すること、同入力のR3実pending長/stampとの一致、capちょうど/1超・CAS変化で副作用0を固定する。

## 3. 履歴計画・容量と内部I/O

履歴のread-only計画はaudio_history/backup.rsに置き、root moduleからcrate限定re-exportする。

```rust
pub(crate) struct RestoreHistoryPlan { /* private：base/incoming/next、refs、merged bytes、quota/diff */ }
pub(crate) fn plan_restore_history_under_guard(
    storage: &Storage, guard: &ProgressWriteGuard,
    source: &Path, incoming: Option<&RootRef>, quota: HistoryQuota,
) -> Result<RestoreHistoryPlan, HistoryError>;
```

guard.ensure_writable→strict recovery/pending検査→現root/source rootのV2全検証→recovery::inventory→Uの順で計画する。I1 PreparedHistory/receiptを偽造しない。KeepCurrent/UseIncomingは元RootRefを保持し、Mergedだけcompact exact bytes/hashを生成する。incoming元rootを含む全closure refsとmerged rootを保持する。trashはheadのTrial文書を厳格に読み、部分閲覧viewから件数を推測しない。planのgetterはroot/ref列・一つのmerged buffer・差分/QuotaLedgerだけであり、write権限を与えない。

履歴quotaは既存inventoryのretained（未参照object、recovery、work/tempを含む）＋現在未収録のdistinct hash/lengthをchecked加算する。incomingとmerged rootも数え、同hash異lengthは拒否、同hash原音は一度だけ数える。2GiB既定値/80%警告/上限ちょうど許可を維持し、超過ならstaging前に止める。読取capは既存100,000 nodes/役割別capとretained読取方針を維持する。AssetStore::inventoryは教材媒体だけの計測であり、history retainedの代用にしない。

disk見積はquotaと分離し、追加history＋追加教材媒体（id,kind単位）＋memory退避＋migration_upper＋intent＋new deck＋new Progressのchecked合計を**安全側の追加bytes上限**とする。別directoryに同bytesを置く場合は別fileとして計上する。逐次atomic tempがその新fileへ移る分は同じ一枠であり、無根拠な2倍係数を加えない。置換時に解放される旧metadata分は先取りせず、既存M退避の再利用も上限を減らさない。filesystem overhead/他process使用量の予約ではない。preview時とstaging直前に実容量を照会し、取得不能/不足/overflowは副作用前拒否、途中disk-fullは通常I/O失敗として扱う。

E-DのNewExternalDirectoryはhost内部を拒否するため直接使わない。P-Iではstore.rsに次の限定adapterを設け、E-DのWindows観測/作成handle/native no-replaceを内部共有する。新依存・権限・公開任意path writerは不要である。

```rust
pub(crate) struct RestoreTarget<'s, 'g> { /* storage/guard borrow、rootと許可directoryの保持観測 */ }
pub(crate) fn observe_restore_target_under_guard<'s, 'g>(
    storage: &'s Storage, guard: &'g ProgressWriteGuard,
) -> Result<RestoreTarget<'s, 'g>, String>;
impl RestoreTarget<'_, '_> {
    pub(crate) fn available_bytes(&self) -> Result<u64, String>;
    pub(crate) fn recheck(&self) -> Result<(), String>;
    pub(crate) fn publish_history(&mut self, reference: &BlobRef, bytes: &[u8]) -> Result<(), String>;
    pub(crate) fn publish_media(&mut self, reference: &AssetRef, bytes: &[u8]) -> Result<(), String>;
    pub(crate) fn preserve_memory(&mut self, bytes: &[u8]) -> Result<(), String>;
}
```

許可先は当該Storageのaudio-history/assets、assets、backupsのmemory退避名だけである。既存directoryは安全な型/identityを保持し、欠損dirは副作用開始後に新規作成handleへ束縛する。media/historyの既存leafは参照bytesを実読取検証して再利用し、破損時は修復/置換しない。新leafだけをno-replace publishして実hash/length照合する。assets.rsの既存check_format/hash処理から `pub(crate) fn validate_asset_bytes(reference: &AssetRef, bytes: &[u8]) -> Result<(),String>` だけを共有し、書込前検証を重複実装しない。履歴はFileBlobへ写像する。元/子identity不一致後は追加write/cleanup0、tempは次回計測へ残す。既存AssetStore::putを変更して全consumerへ新契約を広げない。

memoryは既存progress-memory-before-restore形式の独立fileへ新規公開し、予定exact bytesを再読確認する。同名既存先への置換、timestamp失敗時のunwrap、保存失敗を成功扱いする処理は持たない。作成directoryの追跡、guard借用、capacity前後・callback Err後の後検査はE-Dと同じ責務であり、P-I独立Preで内部host境界を確認する。

## 4. 適用・保全・失敗の境界

実coordinatorはbackup/restore_prepare.rsに置き、backup.rsのPreparedが呼ぶ。applyは次の順とする。

1. preview seal検査→guard→RestoreBase/RestoreTarget捕捉→sourceとtarget全検証/再計画→R共有サイズ確認→current memory退避bytesの計画→quota/disk再計測。ここまでwriter0、台帳不変である。currentの履歴fieldは信用せず、memory退避もbaseの最新rootを入れ、非履歴draftはcurrent値を保つ。
2. sourceの検証済みbufferを一件ずつ読み、欠損history/教材媒体をpublish・再読する。incoming元rootも含め、merged rootは最後にpublishする。target上のnext全closureをV2で確認する。全payloadをcollectしない。
3. memory退避をexact再読まで完了する。旧diskはRestoreBaseの旧exact bytesをR専用intent/archiveに保持し、wire1のM退避はRの既存helperで行う。Pが別の旧metadataコピー方式を追加しない。既存preserve_current_progressの外側wrapperは維持し、snapshot生成/under_guard処理だけを共用する。
4. 最後のR呼出し直前observerのResultを保持し、その後に **RestoreTarget::recheck→source seal/current digest/base metadata・target next closure・完了済みmemory退避sealの実再照合→R共有サイズ確認** を行う。observerがErrでも後検査を飛ばさず、identity/seal不一致を優先して拒否する。検査が全て成功しても保持observerがErrならRへ進まない。全検査/observerとも成功した場合だけ、**以後Pのobserverを挟まず** R3 save_history_restore_under_guardへ同candidate/next/incomingを渡す。Rの型検査・旧metadata/closure検査を、Pが保持するbackups等のdirectory identity検査の代用にしない。以後のpending/metadata/archive/unknownはR共有復旧だけが所有し、P独自rollback・再union・pending削除をしない。
5. 成功時はRが返した実保存Progressと予定deckだけを返す。ErrならUI用currentを変更せず、engine/POSTを呼ばない。

intent前のI/O失敗は旧metadata/root不変、追加object/temp/memory退避は保全し、次回のinventoryに算入する。memory退避の失敗ならmetadata commit0である。intent後はRの既知未完了/結果不明・共通blockへ従う。確認取消しはpreviewをdropするだけで、適用開始後の新取消し操作は作らない。新worker/async境界はなく、!Send guardを別threadへ送らない。

## 5. 小単位と独立証拠

| 候補単位（R3 Post後、planner確定待ち） | 最大所有 | 独立受入 |
| --- | --- | --- |
| P-M Rサイズ接合 | commit/history_restore.rs、commit.rs（2、専用cfg(test)逐次所有） | R実発行とのsize/stamp同値、escape cap、未stage可・authority別、CAS/no-write。R1/R3 bytes回帰 |
| P-I 内部publish/退避 | store.rs、assets.rs（2、専用cfg(test)逐次所有） | host限定/guard/実容量、既存同bytes再利用・破損拒否、native no-replace、identity、memory exact、各Err/no cleanup、旧外部/AssetStore契約不変 |
| P-H 履歴計画 | audio_history/backup.rs、audio_history.rs、tests/audio_history_restore_plan.rs（3） | U採用/merge/no-op/receipt衝突、全版/trash、retained残存物・共有原音・quota境界、計画ledger不変 |
| P-V prepare/preview | backup/restore_prepare.rs、backup.rs、backup/v2.rs、backup/export_v2.rs、tests/audio_history_restore_prepare.rs（5） | v1 object/位置配列の正常受理・従来型/長さ不正拒否、v2位置配列拒否、public fields/source/current/disk変更拒否、読取のみ、正確なsummary。V3 strict/旧v1 oracle維持 |
| P-A 適用接合 | backup/restore_prepare.rs、backup.rs、tests/audio_history_restore.rs（3） | staged全体検証→memory→Rの順、v1現root保持、ai_calls最大/日本語draft保全、全fault前後ledger、pending中断/再起動、R実保存値のみ返却 |

P-VではV3に `pub(super) struct RestoreSourceParts` と `VerifiedBackupV2::into_restore_parts(self) -> RestoreSourceParts`（pub(super)）だけを追加する。partsの同可視性fieldはsource:PathBuf、manifest_sha256/deck_sha256/progress_sha256:String、deck:Vec<Entry>、progress:Progress、history:VerifiedHistorySnapshot、assets:Vec<AssetRef>、omissions:BackupOmissionsである。現contentからmoveし、metadataを丸ごと二重保持せず、公開VerifiedBackupV2のconstructor/fieldや書込権限は増やさない。Eのbounded_deck/json/countingとProgressSnapshotのroot差替えserializerは必要なpub(super) wrapperで共有し、TSV/Progress規則をPへ複製しない。公開verify_v2のmarker必須、E exportの同じbytes/上限、V3 private observerは維持する。module所有外へのgetter追加が必要なら親へ戻す。

Pのprivate observerはprepare終了、staging前/各object後、memory前後、R呼出し直前に限定し、通常はno-op・実validatorを共用する。**各observerのOk/Errを保持→取得済みRestoreTarget::recheck→当該段階のsealの事後検査→保持Resultの反映** を共通順序とする。target未取得のprepare終了ではsource sealを検査し、memory完成後はその退避sealも対象とする。target不一致なら別pathを再採用してseal読取を続けず、保持tokenで拒否する。callbackへ `?` を付けて後検査を飛ばさない。検出後のR呼出し・追加write・cleanupは0である。

独立作者はmemory完了後と最後のobserverで、旧metadata/source/closureを変更せず、backupsを同型・同内容の別通常directoryへ差し替えるfixtureを置く。**差替え後Ok／差替え後Err／無変更Err** を別caseにし、前二者はidentity/seal拒否、後者は保持faultで停止、全てR呼出し0・追加write/cleanup0とする。注入直後を基準に移動元/代替先双方のledgerを保全し、無変更Okの成功対照ではRへ一度到達する。fixtureの差替え自体が不成立なら試験失敗であり、拒否成功へ数えない。Pの最終検査後からR内部全区間まで第三者変更を排除する保証へ拡張せず、Rの既定保証範囲は不変である。

容量Err/不足は実容量取得後の限定写像でcoordinatorの分岐を検査し、実disk-fullと称さない。R以後のfaultは既存R seamを利用し、試験公開口を増やさない。E05と同じく実差替え可能な末端dir/子作成前rootと、後段root/parentの別検査を区別し、open子孫ありの物理移動を観測済みにしない。

C/I6未決は進行中解析/送信の停止確認、揮発原音/reportの扱い、処理世代と遅延結果採用失効、現在の確認画面へのpreview/summary接続である。PはRuntime NotObservedを0件/停止済みへ読み替えず、新しい自動取消し・破棄・送信・再開を行わない。CはP/I6双方が確定するまで新applyをUIへ接続しない。既定の独立作者→RED→本体→runner/Postと全体gateを維持し、本書だけでR/Pの追加API・所有・開始を承認したことにはしない。
