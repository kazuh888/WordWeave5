# I3-P-I：host内の復元先・保全の限定設計

2026-12-14。planner指定 designer `gpt-6-astra/high`、API/interface Skill適用。[P設計§3/4](design-i3-restore-prepare.md) と [I3-P計画](save-resume-plan.md) の限定Pre用である。AH-AC14–16の原本保全・容量・復元前publishを担当する。本体所有は計画どおり `src/store.rs` / `src/assets.rs` の2本、独立作者は同fileの専用cfg(test)を逐次所有する。**P-M Post前には本体/試験へ着手しない。** 本書だけを作成し、runtime検証・他file変更・git書込は行っていない。実行metadata/usage counterは未取得である。

## 1. 境界・型

`NewExternalDirectory` / `CreatedExternalDirectory` はhost内部を拒否する契約であり流用しない。store.rsの `external_destination_windows` 内にprivateなhost専用 `RestoreState` を置き、既存 `Observation` / `BoundEntry` / `fingerprint_handle` / native create・renameを共有する。既存外部tokenへ偽guard/空protected rootsを渡す方法は採らない。既存API・外部宛先検査・AssetStore::put/read/inventoryの意味は不変である。

```rust
// P設計§3の署名を維持。fieldは全てprivate、Clone/Deserializeなし。
pub(crate) struct RestoreTarget<'s, 'g> {
    storage: &'s Storage,
    guard: &'g ProgressWriteGuard,
    // Windows RestoreState、thread-bound PhantomData<Rc<()>>
}
pub(crate) fn observe_restore_target_under_guard<'s, 'g>(
    storage: &'s Storage, guard: &'g ProgressWriteGuard,
) -> Result<RestoreTarget<'s, 'g>, String>;
// available_bytes / recheck / publish_history / publish_media / preserve_memoryは既定どおり。
impl RestoreTarget<'_, '_> {
    // 追加理由：P-Aのmemory後/最終observer後に予定exact bytesを再確認する。
    pub(crate) fn recheck_memory(&self, expected: &[u8]) -> Result<(), String>;
}
// assets.rs。既存check_format/hashを共有する唯一の追加crate入口。
pub(crate) fn validate_asset_bytes(reference: &AssetRef, bytes: &[u8]) -> Result<(), String>;
```

guardは既存のprocess-wide排他でありStorage別の新mutexではない。targetは一つのStorage/guardを最後までborrowし、同threadで同期使用する。取得・全操作の前後で `ensure_writable` と `commit::pending_checked` を検査する。pendingがあれば復旧せず拒否する。early-trialと非Windowsでは新tokenを発行せず、既存入口の挙動を変えない。targetはmetadata CASや利用者承認の証明ではなく、R/P-M/Cのgateを代用しない。

許可先は当該rootの `assets/<AssetRef::filename()>`、`audio-history/assets/<sha256>.bin`、`backups/progress-memory-before-restore-<pid>-<stamp>.json` とその同一directory内の専用tempだけである。入力pathや任意leafを受けるcrate入口は作らない。custom.tsv/progress.json/pending、history recovery/work、任意backup名を書けない。新規directoryはassets・audio-history・audio-history/assets・backupsだけであり、rootやその祖先は作らない。

## 2. 観測・容量・新規directory

取得は読取のみである。元Storage.dirの絶対経路を既存validate_path/walkで全成分観測し、通常directoryのrootが存在することを要求する。root handleのVolume GUID解決先と元経路のidentityを照合し、両側の祖先観測を保持する。Storage._lockの生handleから得たfinal pathの親も同root identityであることを照合する（app.lockの再openへ依存しない）。以後Storage.dirを再解釈して別rootを採用しない。

許可directoryは存在/欠損を固定する。存在分はreparseでないdirectoryの観測handleと、identity照合済み `open_bound_parent` のnative parent handleを保持する。欠損分は元/解決先の観測を保持し、publish開始後に親から一段ずつ `create_directory_at` で作る。FILE_CREATEの成功handleを採用し、handle fingerprintとpath観測を照合してから**その作成対象だけ**欠損→保持済みへ更新する。作成と観測の間の差替え・他者作成は拒否し、別directoryを再採用しない。作成後observerがErrでも作成結果と全観測を検査してからErrを返す。作成失敗時に現れたdirectoryを「自分の成功」としない。

`recheck()` はguard/pending、元/解決先全観測、保持directoryのhandle/path identity、既知欠損を検査する。identity・型・観測不能・guard/pending違反を検出したtokenは `Cell<bool>` で恒久失効し、pathを戻しても使えない。全失敗でcleanupは0である。token失効をRの「intent結果不明」へ勝手に昇格させず、共通guardのblock解除/設定もしない。

`available_bytes()` はrecheck→保持rootの解決済みpathで既存 `GetDiskFreeSpaceExW` のcaller availableを取得→Errでもrecheck→取得Resultの順である。mount/junctionを許さない許可先は同rootのvolumeに属する。取得不能はErr、0は実値であり無限容量へ補正しない。合計のchecked加算・不足判定はP-H/V/Aが所有し、P-Iは値を捏造しない。preview/staging直前の容量は予約ではなく、途中I/O失敗はなお起こり得る。

## 3. content publish・exact memory seal

入力はdirectory作成前に検証する。mediaはvalidate_asset_bytesがreference.validate→長さ一致→既存check_format→既存sha256一致を行う。historyはBlobRef.validate後、同hash/lengthのFileBlob AssetRefへ写像して同検査を使う。役割別文書・closure・quotaはP-H/Vの責任であり、FileBlob合格を履歴文書検証へ読み替えない。

既存leafは通常file・links=1・identityを捕捉し、**保持parentから単純名で**readonly openし、handleとpathのidentity一致→長さ→固定サイズchunkで入力bytesとのexact比較/EOF→handle/pathと全directoryの後検査を行う。同bytesなら書込0、違うbytes・同長破損・link・directory・読取不能は修復せず拒否する。観測後にleafが消失しても新規作成へ切り替えない。逆に欠損観測後の侵入は、内容一致でも競合として拒否する。

新leafは同parent内の `.tmp-restore-<pid>-<stamp>` をFILE_CREATE→保持handleへwrite_all→sync_all→既存 `rename_new_at` のno-replace→readonly reopen/exact照合の順である。tempは `.bin` 等を付けず、既存history inventoryのresidual計上と教材AssetStoreの `.tmp-` 扱いに整合させる。新名の衝突・時刻取得不能はErrであり再試行/unwrap/置換しない。既存atomic_writeは置換/cleanupを行うため使わない。

追加private `fn open_restore_read_at(parent: &File, leaf: &OsStr) -> io::Result<File>` は既存native_leaf/FFIを再利用し、FILE_OPEN、FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE、FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT、share=7で開く。新しい権限・backup privilege・oplockは要求しない。現nt_fileの非directory accessはwrite/deleteなのでreadonly用途へそのまま使わない。返却handleをfingerprint_handleで通常file・links=1と検査する。単純名のRootDirectory相対openとreparse処理の根拠は [NtCreateFile](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntcreatefile) であり、この追加組合せの現OS実測は未実行である。

各Before/After observerのResultを保持し、実際のcreate/write/sync/rename結果に対応したhandle/path・全directory・guard/pendingの後検査を先に行う。callbackやsyscallのErrへ先に `?` を付けない。AfterReadの後はidentity検査だけで済ませず、保持readonly handleを先頭へ戻して**observerなしのexact再読/EOF・全後検査**を行う（正常も同じ2回読取、各回は予定長+EOF確認まで）。同identityへの内容改変を初回read結果で見逃さず、observer Errでもこの後検査を行う。identity/seal不一致があれば以後write/cleanup0。実rename Errなのにtemp消失/公開先出現など結果が確定しなければtoken失効で停止し、代替先から成功を合成しない。実rename成功後のobserver Errでも公開先exact照合を行ってからErrを返す。正常なobserver Errだけなら共通guardをblockせず、呼出側はその適用を停止する。

memoryは1..=既存PROGRESS_LIMITの予定bytesを受け、同一tokenで一度だけ新規名へpublish/exact照合する。Progressの内容生成・最新root差替えはP-V/A側である。private MemorySealは固定leaf、expected SHA-256/bytes、完了状態を記録し、callerが名前を変更できない。memoryの既存同名は同内容でも再利用しない。`preserve_memory` のOkはexact照合済みsealがある場合だけである。

**handle寿命の境界**：create～publish～初回exact照合中はtemp/公開fileのhandleを保持し、同じfile identityへ処理を束縛する。完了後はfile/readonly観測handleを全て閉じ、backups directory handleだけをtarget終了まで保持する。sealはfile identityの永久継続保証ではなく、同じ保持backupsの固定名に予定exact bytesがあるという内容条件である。file ID再利用を永久に防ぐとの主張はしない。`recheck_memory(expected)` はtarget.recheck→expectedのcap/hash/lengthがsealと一致→保持backupsからreadonly open・expectedとのexact比較/EOF→Errでも全後検査、の順である。同内容別fileへの差替えは内容条件を満たし得るが、同内容別**backups directory**は必ずidentity違反になる。seal不在・内容違い・読取不能は失効して拒否する。

これによりP-Aはmemory後/最終observerのOk/Errを保持→target.recheck→recheck_memory(保持済み予定bytes)→他seal/closure/CAS検査→保持Resultを反映できる。最終実検査からRへはP observerを挟まない。file handle解放後から次の検査まで、また最終検査後の他process改変を排除する保証へ拡張しない。memory失敗後も旧metadata/rootはP-Iから変更せず、残存temp/公開済みmemoryを削除しない。

## 4. private seam・独立試験

以下はstore.rs内のみであり、通常入口は実query・実native操作・no-op observerを渡す。Windows stateの私有値へ触る試験は `external_destination_windows` 内の専用cfg(test)、crate入口の試験はstore.rs専用cfg(test)、形式/hashはassets.rs専用cfg(test)に置く。

```rust
fn restore_available_bytes_with<Q>(target: &RestoreTarget<'_, '_>, query: Q)
    -> Result<u64, String>
where Q: FnOnce(&Path) -> io::Result<u64>;

enum RestoreLeaf<'a> { Media(&'a AssetRef), History(&'a BlobRef), Memory }
// RestoreIoPointは既存ExternalIoPoint相当10点＋BeforeRead/AfterRead。
fn publish_restore_leaf_with<F>(
    target: &mut RestoreTarget<'_, '_>, leaf: RestoreLeaf<'_>, bytes: &[u8],
    stamp: Option<i64>, observer: &mut F,
) -> Result<(), String>
where F: FnMut(RestoreIoPoint, &Path) -> io::Result<()>;

// Windows module内。write/sync/renameが通る同じ前後検査body。
enum RestoreFilePhase { Write, Sync, Rename }
fn restore_file_step<F, A>(
    target: &RestoreTarget<'_, '_>, entry: &BoundEntry, destination: &Path,
    phase: RestoreFilePhase, observer: &mut F, action: A,
) -> Result<(), String>
where F: FnMut(RestoreIoPoint, &Path) -> io::Result<()>,
      A: FnOnce(&File) -> io::Result<()>;
```

stampは通常 `timestamp_nanos_opt()` を渡し、fixtureだけ固定値/Noneとする。actionは通常保持handleへのwrite/sync/native renameで固定する。private直接試験は同じbodyに「保持handleへ一部を実writeしてErr」「実sync後Err」を渡せる。これは合成I/O faultであり実disk-full/実sync障害とは報告しない。create/renameの実OS衝突は既存native *_observed wrapperへ既存leafを直接渡して確認し、上位の不存在検査で止まった結果をsyscall到達の証拠にしない。上位検査は維持する。

| 独立oracle | 到達・保全条件 |
| --- | --- |
| 許可先/入力/guard | 全公開入口から固定directory/name以外を書けない。不正ref/format/hash、rootとStorage lock不一致、early-trial、pending、blockを拒否。observe/capacityはtree不変。新tokenを外部guardで構築しない |
| 容量 | 実query成功対照と、実query実行後のErr/0写像。query内で末端directoryを差替えOk/Errの双方で後検査・恒久失効。合計不足/overflowの最終拒否はP-V/Aの試験でありP-I合格と混同しない |
| 既存leaf | 正常same bytesでnative create/write/rename0。破損・長短・hardlink・通常dir・読取Errで元bytes/identity不変。readonly openの正常対照と要求accessを確認し、ACL変更でfixtureを作らない。AfterReadの同identity内容改変Ok/Errを後段exact再読で拒否する |
| 新規publish | 通常create/write/sync/rename/read到達とexact成功。各Before/After Err、途中write Err、real create/rename衝突。衝突の侵入物bytes/identity・元temp保持、追加write/cleanup0。native statusと到達数を記録する |
| identity/失効 | active tempと別枝の末端directoryを実差替えし、observer Ok/Err双方で拒否。戻しても次publish不可、両treeは注入直後から不変。必要directoryの作成と観測の間も別実dirへ差替え、作成handleからの採用を検査する |
| memory | 正常exactと同名衝突/clock None/大きさ/読戻し破損・Err。完了後にbackups内全file handleを閉じたことを実rename成立で確認し、同型同内容の別backupsへの差替えOk/Errでrecheck/recheck_memory拒否、追加write/cleanup0。無変更Errと無変更Okを別caseにする |

Storageは開始時からapp.lockを保持するため、root/祖先のopen子孫あり実renameを正常fixtureとして要求しない。開いた子孫を持つdirectoryのrename制約は [FILE_RENAME_INFORMATION](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information) にある。ACL変更・OS5再試行・lock解除で迂回しない。root/祖先の後段比較は、完成stateの**観測pathだけ**を別の同type実directoryへtest-memory上で変え、元fingerprint/handleを保ってnative recheckの不一致→恒久失効を独立fixtureごとに確認する。元/解決先の祖先、root、各許可directoryを列挙し、最初の失効で残りの分岐を隠さない。これは比較分岐の証拠であり実移動ではない。上位の後検査呼出しは末端実差替えと接合する。

## 5. 引継ぎ・未検証

P-Iの追加crate入口は既定5methodにrecheck_memoryだけであり、親が同2file内の限定再照合seamとしてPre対象に含めることを確認した。限定Pre→P-M Post→独立作者→本体→独立runner/Postの順を維持する。native readonly open、hostのlock/root照合、memory後backupsの実renameは本設計では未実測であり、失敗時は独立oracleを緩和せず戻す。既存E-DのPostはこれらの新経路の実測を代替しない。新権限/対応FS拡張が必要なら未決として親へ返す。P-H/V/Aの不足/quota・内容承認・controller停止、R内部の復旧保証は本書で拡張しない。
