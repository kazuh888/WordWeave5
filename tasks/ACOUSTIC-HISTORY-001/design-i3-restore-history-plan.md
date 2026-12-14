# I3-P-H：履歴計画の署名と受入分担

2026-12-14。基準 HEAD `f6532c6ed7fa00fa0a8bee61829a212facbde08f`。planner 指定 designer=`gpt-6-astra/high`。本書だけを所有し、API/interface Skillを適用した。承認済み [spec](spec.md) AH-AC14–16を再利用する根拠は [plan](plan.md) 冒頭と [限定計画](save-resume-plan.md) I3-Pである。[P設計](design-i3-restore-prepare.md) §3/4の詳細化であり、P-I1/2/3全Post・所有返却前はP-H本体/試験を開始しない。UI設計、実装、試験実行、build、git書込は範囲外である。

## 1. 現物と境界

- `audio_history/backup.rs` の `plan_history_union` と `verify_backup_history` をそのまま使う。前者はpureな構造計画、後者はexact rootと全closureの検証であり、どちらも保存権限ではない。
- `audio_history/recovery.rs::inventory` は全history treeを走査し、未参照 `.bin` のhash/length、recovery JSONを検証し、work/tempもretainedへ加える。未知file、危険path、壊れたrecoveryを黙って除外しない。返却 `objects` は**検証済みの実在object**であり、単なるfilename集合ではない。
- 現rootは `ProgressHistoryHead::read_current` のstrict readerから得る。`ReadSession::trial` はID/構造/256KiB cap付きでheadを読める。部分閲覧 `read_snapshot` は使わない。
- Rのmerged rootはcompact `serde_json::to_vec`＋既存SHA-256である。P-Hも同じDTO/serializer/既存hash関数を使い、JSON formatterを別実装しない。Rの独立したauthority再計算は維持する。
- P-Hの新入口はcrate限定である。`src/lib.rs` 経由の外部integrationから直接呼べない。`pub`化、`#[path]`による本体複製、test専用public façadeは採らない。

## 2. 型・借用契約

本体は `src/audio_history/backup.rs`、再公開は `src/audio_history.rs` のcrate限定useである。限定PreのP2二件を受け、§3aの既存走査共有のため `src/audio_history/closure.rs` と `src/audio_history/recovery.rs` の追加所有をplannerへ要求する。現3fileから計5fileとなり、承認前にこの追加本体/試験へ着手しない。次の型はDeserialize/Cloneなし、field privateであり、書込token、Storage、guard、source handleを保持しない。

```rust
pub(crate) struct RestoreHistoryPlan { /* §3の値を所有 */ }
pub(crate) struct RestoreHistoryDiff { /* 件数とID列を所有 */ }

pub(crate) fn plan_restore_history_under_guard(
    storage: &Storage, guard: &ProgressWriteGuard,
    source: &Path, incoming: Option<&RootRef>, quota: HistoryQuota,
) -> Result<RestoreHistoryPlan, HistoryError>;

impl RestoreHistoryPlan {
    pub(crate) fn base(&self) -> Option<&RootRef>;
    pub(crate) fn incoming(&self) -> Option<&RootRef>;
    pub(crate) fn next(&self) -> Option<&RootRef>;
    pub(crate) fn incoming_objects(&self) -> &[BlobRef];
    pub(crate) fn missing_objects(&self) -> &[BlobRef];
    pub(crate) fn merged_bytes(&self) -> Option<&[u8]>;
    pub(crate) fn quota(&self) -> &QuotaPlan;
    pub(crate) fn projected_warning(&self) -> bool;
    pub(crate) fn diff(&self) -> &RestoreHistoryDiff;
}
impl RestoreHistoryDiff {
    pub(crate) fn added(&self) -> &[TrialId];
    pub(crate) fn duplicates(&self) -> &[TrialId];
    pub(crate) fn current_trials(&self) -> u64;
    pub(crate) fn incoming_trials(&self) -> u64;
    pub(crate) fn next_trials(&self) -> u64;
    pub(crate) fn current_trash(&self) -> u64;
    pub(crate) fn incoming_trash(&self) -> u64;
    pub(crate) fn next_trash(&self) -> u64;
}
```

`QuotaPlan` は既存型を再利用する。`before` はinventory原値、`added_object_bytes` はmissingのdistinct合計、`projected_bytes=before.retained_bytes+added_object_bytes`、`intent_delta_bytes=0` である。restore専用intentはhistory/recovery配下のintentではなく別disk枠であり、ここで加算しない。warningはprojectedの80%以上をu128比較で求め、before.warningを書き換えない。`quota.limit_bytes==0` は既存HistoryWriterと同じInvalidDocumentである。

incoming_objectsはincoming元rootを含む検証済みclosure全参照、missing_objectsはそこへmerged rootを加え、inventoryにないものだけである。ともにSHA昇順・distinctとする。merged_bytesはMerged時だけ一つのbufferを持ち、その参照はnextである。KeepCurrent/UseIncomingではexact元RootRefを保持し、再serializeしない。MergedのHistoryRoot文書は計算後に解放でき、payload全件を所有しない。added/duplicatesの順序はUの返却を維持する。

P-Vはplanをpreviewにmoveし、summary構築時にgetterをborrowする。P-Aは同じguardで新計画を作り、base/incoming/next、両参照列、merged bytes、diffを旧計画と照合する。quotaは再計測して拒否判定を更新し、変動を暗黙rebaseの理由にしない。容量表示と再確認の扱いは既定P-V契約に従う。Storage/guardの借用は関数内で終わり、UI待機へ持ち越さない。

## 3. 計算順・容量・失敗

1. guard.ensure_writable、`recovery::guard`、`commit::pending_checked` のstrict検査、quota非0を確認する。既存pendingはPendingMaterial、危険path/読取失敗は既存分類へ写像する。guardを再取得せず、recover/open/saveは呼ばない。履歴recovery intentはinventoryで厳格に検証・計上するが、ここで再実行/削除しない。
2. strictな現RootRefを取得し、現rootとincomingをV2で検証する。読取limitsは各snapshotでmax_nodes=100,000、max_total_bytes=u64::MAX、役割別capは不変である。2GiB製品quotaを読取capへ混ぜない。source manifest/媒体/omissionsの検証はP-Vが所有する。incoming=Noneでもtarget側検証は省略しない。
3. inventoryを取得してUを呼ぶ。Trial/receipt衝突は全体Conflict。Mergedだけroot.validate、compact bytes長8MiB、hash/lengthを検査してnextを作る。§3aで合成nextのdistinct closureを正確に計数し、100,000超をここで拒否する。incoming元rootはno-opの場合も必要参照へ残す。receiptだけ追加するMergedも追加root bytesを計上する。
4. current/incomingのheadを各rootに対応するReadSession::trialで厳格に読み、現在headのtrash状態を数える。previous revisionのtrashを件数へ足さない。nextの件数はU採用/維持またはcurrent＋addedで求め、同ID同内容を二重計上しない。Running/Sending/失敗/不明等を動作へ変換しない。
5. 下記pure helperで追加参照、QuotaPlan、§3aの投影inventory entry数を求める。現在closure合計ではなくinventory全retainedへ加算する。同hash異lengthはRelationshipMismatch、加算overflowまたは投影entry数100,000超はLimitExceeded、projected bytes>limitはQuotaExceeded。各上限の等値は許可し、既存retainedだけで超過していれば追加0でも拒否する。破損した既存objectを「欠損」として置換しない。
6. 返却前にguard/pending/現rootを再確認し、root変化はConflict。成功/拒否とも追加file/dir、cleanup、intent発行、engine/通信は0である。これは外部processによる任意変更を完全排除するtokenではない。P-V/Aのexact metadata seal、P-Iのidentity再検査、staging後のnext全closure検証、Rの最終CAS/authorityを代替しない。

計数helperは同file内privateで、productionも一度だけ通る。実I/Oで再現困難なu64 overflowと参照衝突を独立試験へ渡すための境界であり、別のtest計算bodyを持たない。

```rust
fn plan_restore_objects(
    inventory: &recovery::Inventory,
    incoming: &[BlobRef], merged: Option<&BlobRef>,
) -> Result<(Vec<BlobRef>, QuotaPlan, usize), HistoryError>;
```

同hash/同lengthは一度、incoming内・incoming対merged・incoming/merged対inventoryの異lengthはそれぞれ拒否する。helperはBlobRef.validateを行い、検証済みinventoryのledger整合性やfile bytesは再走査しない。合成衝突試験はSHA-256実衝突の実証ではない。

P-Hがdisk見積へ渡す値は `quota().added_object_bytes` だけである。P-V/Aは追加教材媒体、memory退避、P-Mのmigration上限/intent/new deck/new Progressをchecked加算し、P-Iの実available_bytesと比較する。既存temp/recoveryはretainedへ既算入、mergedはmissingに含まれる場合だけ加算する。別directoryへの同bytesコピーは別枠である。実disk照会/不足/取得失敗をP-Hで偽装せず、private算術試験の成功を実disk-full試験へ読み替えない。

状態は「読み取り検証→計画返却」または「Err」であり永続状態の遷移はない。同期処理で新async/token/中断操作を追加しない。確認取消しはpreviewのdrop、適用開始後のstaging→memory保全→R intent/復旧はP-A/Rが所有する。P-H失敗から自動修復、削除、union再適用は行わない。

### 3a. 限定Pre P2是正：二つの件数上限

**next closure。** `closure::verify_snapshot` はrootも `ReadSession.objects` へ入れてからtrial全体を走査する。既存署名を維持し、同じbodyを次へ抽出する。V2の `verify_backup_history` だけが追加boolをprivate snapshotに保持し、従来verify_snapshotは先頭二値を返すwrapperとなる。V2公開入口/ReadSessionの上限・検査順・bytes/全版検証は変えない。

```rust
// closure.rs、pub(super)。boolはrootがroot文書以外の役割でも参照されたか。
pub(super) fn verify_snapshot_roles(
    reader: &HistoryReader<'_>, root: &RootRef,
) -> Result<(HistoryRoot, VerifiedClosure, bool), HistoryError>;

// backup.rs private。両snapshotは上記の実検証からのみ生成する。
fn merged_closure_count(
    current: &VerifiedHistorySnapshot, incoming: &VerifiedHistorySnapshot,
    merged: &RootRef,
) -> Result<usize, HistoryError>;
```

ReadSessionにprivateな `Option<(Sha256, bool)>` のroot役割追跡を追加する。通常のsessionはNoneである。verify_snapshot_rolesはrootのdocument読取成功後、trial走査前に `(root.sha256, false)` を設定する。以降の共通 `account` で同hashへの参照が成功したらtrueとする。`original` はverified bytes再読を省く場合もaccountを通るため、payload参照を落とさない。各hashの長さ不一致は従来どおり拒否する。rootは初めからobjectsに残し、走査中の既存100,000判定を弱めない。試験専用の別traversalやJSON参照探索は作らない。

merged_closure_countは各snapshotのclosureから**そのsnapshotのroot文書としてだけ存在する一参照**を除いた集合をunionし、merged参照を一つ加える。各snapshotのrootについてbool=trueなら除かない。除去は二つの集合をunionする**前に個別に**行う。したがってcurrent rootのbytesがincoming trialの原音等として参照される場合、incoming側に残る同hashを消さない。別役割を含む同hash異lengthは拒否し、distinct数をchecked計数して `HistoryLimits::v1().max_nodes` の100,000ちょうどを許可、1超をLimitExceededとする。KeepCurrent/UseIncomingは既にV2検証したclosureの件数、Noneは0である。

Uが成功すれば全current headとincomingの追加headを保持し、同ID重複headの内容は一致するため、このpayload unionがnextの正確なclosureとなる。receiptはobject参照を増やさず、receiptのみ合成でも旧rootの文書役割を新rootへ置き換えて数える。元rootを保存するためのincoming_objects/missing_objectsとは別集合であり、これらの長さをnext closure数に流用しない。planにはnext件数をprivate値として保持できるが、新公開getterは不要である。

**inventory全entry。** 既存 `recovery::inventory` の `entries += 1` はfileとdirectoryを両方数え、起点の `audio-history` 自体は数えない。別tree walkを追加せず、同関数の返却Inventoryへ `pub entries: usize` と `pub assets_present: bool` を追加し、既存 `ENTRY_CAP` を `pub(super)` にする。assets_presentは既存走査が直下の安全なassets directoryを検証したときだけtrueとし、history不在はentries=0/falseである。早期/通常return双方へ同じ値を返す。全既存callerのbytes/検証結果は不変である。

`plan_restore_objects` は既存missing distinct列を得た後、`D = 1` iff `missing.len()>0 && !assets_present`、他は0として、`projected_entries = inventory.entries.checked_add(missing.len()).checked_add(D)` を計算し、共有した `recovery::ENTRY_CAP` と比較する。現在数はwork配下の全file/dir、temp、recovery、未参照objectを含む。新規assets directoryは1、新規audio-historyは走査起点なので0であり、media/backups/metadataはこのtree外なので0である。既存正常leafの再利用は新規leaf/tempなしで0、mergedやincoming元rootもmissing列内で一度だけ数える。

[P-I設計](design-i3-restore-target.md) の新規history publishは同じassets内のtemp一つをno-replace renameで目的leaf一つへ移すため、tempと完成leafに二枠を足さない。逐次stagingの各時点の増分はmissing件数以内である。失敗でtempが残れば処理を止め、次回inventoryが実在entryとして数える。したがって上式は既存writer手順の成功時最終数であり、予定外の第三者作成を含まない実行中最大数も覆う。P-Aはstaging直前にも新inventoryから同じ計画を再計算し、失敗後の自動継続はしない。100,000ちょうどを許可、1超/overflowを**最初のpublish/dir作成より前**に拒否する。P-Iのstage後実検証とRの最終検証は残す。

## 4. 独立受入と実到達

| ID / 仕様 | 実入口とoracle | 証拠の所有 |
| --- | --- | --- |
| H01 / AC16 | None/採用/no-op/merge、receiptのみ追加・Trial/receipt衝突。手製rootからnext/added/duplicates/orderを照合 | private計画入口。既存U targetはpure規則の回帰 |
| H02 / AC15/16 | 全結果版/previous/reflection/trash・共有原音・Running/Sending等のfixture。元rootを含むexact ref列、current/incoming/next件数、merged raw bytes/hashの手書き期待値。欠落/破損で拒否 | private計画入口。既存V2全closure回帰 |
| H03 / AC14 | 未参照object、**正当な**recovery intent、nested work/tempを実配置しretainedへ全計上。追加原音共有・既存object再利用・incoming元root/mergedのmissing判定 | private実inventory→計画。壊れたrecoveryは別拒否case |
| H04 / AC14 | projectedの直前/等値/1超、80%直前/等値、retained超過＋追加0、quota0。synthetic inventoryでu64 overflow、3経路の同hash異lengthと同hash一致を検査 | private実計画＋同じprivate計数helper。合成/実配置を区別 |
| H05 / AC14/16 | pending regular/危険型、壊れたprogress、source/target object破損、unknown inventory、write-blockの拒否。成功/拒否でsource/targetのfile bytes/dir集合不変、保存/解析/送信入口なし | private実計画。global gateは既存の隔離process方式、reset口なし |
| H06 / AC16 | 手製の異ID共有原音/全版/trashケースで公開Uと公開HistoryReader::verify_closureの前提が両立し、合成入力不変/実file ledger不変 | `tests/audio_history_restore_plan.rs`。P-H入口へ到達した証拠とは数えない |
| H07 / AC16 | next distinct件数100,000/100,001、共有payload、receiptのみ合成、None/採用/no-op。同じ元root hashが他方の原音役割に現れるとき残り、root文書役割だけなら除かれる。各入力snapshotが単独では上限内でも合成1超はstaging前拒否 | private merged_closure_countの手製集合境界＋実V2経由の元root bytesを別trial原音にする小fixture。closure.rs専用試験で役割boolと旧verify_snapshotの結果同値。合成集合の境界だけを実100,000file検証と呼ばない |
| H08 / AC14/16 | workのnested dir/空dir/temp・正当recovery・未参照objectを含む実走査entries。assets既存/不在、history不在、既存再利用0、新規leafとmergedのdistinct追加、temp→leaf一枠を照合。投影100,000/100,001とusize overflowを手製Inventoryで検証 | recovery.rs専用private試験で実走査件数＋backup.rsのproduction計数helper境界。private実計画から追加先directory/fileゼロを照合。実treeの高件数境界はrunner費用と区別して記録 |

外部targetは既存U全ケースの複製を作らず、H06の接合前提だけを少数追加する。H01–05/07/08の計画判定主体は `src/audio_history/backup.rs` の専用 `#[cfg(test)] mod i3_restore_plan_tests`（Windows依存caseは適切にcfg）である。H07/08には各共有走査側の専用cfg(test)も必要となる。plan/getterがないcompile失敗は行動REDではない。最小未実装入口接合後にprivate入口まで到達する非0件REDを得る。H06は既存コードでGREENになり得るため、これだけでP-H完了としない。

作者→実装者は同fileを逐次所有する。作者はledgerをStorage fixture初期化後に捕捉し、既存app.lockの読取制約を区別する。期待値をU/計数helperから生成しない。runnerは作成後の実在名/件数を固定して `cargo test --locked --test audio_history_restore_plan` と `cargo test --locked --lib audio_history::backup::i3_restore_plan_tests` を実行し、変更影響の `audio_history_union`、既存 `audio_history::backup::i3_v2_snapshot_tests`、`audio_history_closure` を回帰とする。後段未到達をPASSへ含めず、既定Pre/Post・Windows全体gateは変更しない。

## 5. 引継ぎと未決

本書は署名と試験分担の事前設計であり、P-H開始許可ではない。P2是正にはclosure.rsの同一traversal役割追跡とrecovery.rsの同一inventory件数返却が必要であり、**既定3fileだけでは所有が不足する**。plannerへ5fileへの限定追加所有、作者の両file末尾専用cfg(test)、対応する実在lib filter/回帰の追加を返す。親はこの確定と限定再Pre、P-I全Post・完成API接合後に既定Astra/high作者へ渡す。モデル/独立性/全体gate、外部public境界は変更しない。P-V/Aのobserver正確署名・挿入位置、C/I6の承認画面/停止/世代/揮発情報は本書で閉じない。

検査は本書の参照先存在・差分/署名と現物の静的照合のみであり、runtime/Windows実機は未実行である。開始/終了usage counter、週枠、実行model/effort metadataは未取得であり、指定値と区別する。既存の他者差分を保存し、計測文書は所有外のため親へ欠測情報を返す。
