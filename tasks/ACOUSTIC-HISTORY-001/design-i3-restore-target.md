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

## 6. P-I2限定追補：正規lock名と相対rootの再照合

2026-12-14、designer `gpt-6-astra/high`。基準HEAD `f6532c6ed7fa00fa0a8bee61829a212facbde08f` と作業中のP-I2 `store.rs` を静的照合した。Post P2は、生app.lockを同じ親で別名へrenameして正規app.lockを別Storageが取得しても、現 `RestoreState::check_identity` の「生handle fingerprint＋final_path.parent＋親identity」では拒否できない点である。本追補は§2のlock確認を以下へ強化する。過去の設計SHA/Pre記録はその時点の証拠であり書き換えない。所有はP-I2既定 `src/store.rs` 一本の本体・専用cfg(test)だけで、共有設定・Storage::at/open・通常writer全体を変更しない。

### 6.1 取得・各再確認でのlock束縛

RestoreStateには既存 `lock_fingerprint` に加え、解決rootから作った `expected_lock_path = resolved_root.join("app.lock")` を保持する。元rootと解決rootそれぞれの正規 `app.lock` leafを既存 `observe` で観測し、通常のObservation列へ保持する。このobserveは **FILE_READ_ATTRIBUTESだけ、OPEN_REPARSE_POINT、既存share=7** の属性観測である。内容read用の通常open、try_lock_exclusiveの再実行、生lockのclose/reopen/share変更は行わない。属性観測が当該環境で取得不能ならErrとし、親一致だけへfallbackしない。

取得時と全 `recheck` は次を一つのprivate検査bodyで共有する。

1. 生 `storage._lock` のfingerprintが通常file・非reparse・links=1であり、捕捉済みfingerprintと一致する。既存fingerprint_handleが返すvolume/file IDとattribute判定を使う。
2. 生handleの**完全な** `final_path` がexpected_lock_pathと一致する。Volume GUID形式と全componentを既存validate_pathで検査し、Windows ordinal case比較は既存same_planned_nameをcomponent単位で使う。大小文字以外の別名、末尾追加、別親、ADS等を同じ名前と扱わない。file_nameだけ／parentだけの照合では足りない。
3. 元root/app.lockと解決root/app.lockの属性観測がともに存在する非reparse通常fileでlinks=1、かつ生handleと同じvolume/file ID・fingerprintである。親directoryの保持identityも従来どおり一致する。正規pathが欠損、別file、junction/symlink、directory、読取不能なら拒否する。
4. path観測の後に生handle fingerprintと完全final_pathをもう一度取得し、同じ値であることを確認する。正規leaf観測handleも保持するため、観測したfile IDの使い回しを別file一致の根拠にしない。

lock用path観測を加える以外は既存祖先/directory/欠損観測を維持する。取得途中の不一致はtokenを発行せず、取得後の不一致/観測Errは既存 `invalid` を立てる。pathを戻しても同tokenは復活せず、available_bytesはprecheck失敗時query0、query中の変更はOk/Errの双方で後検査して失効する。P-I3のpublish/memoryも既存recheckを通るため同条件を継承する。token失効から共通guardのblock解除・lock取り直し・cleanupを行わない。

### 6.2 相対Storage.dirと新preview

現 `RestoreState` は取得時の相対Storage.dirを絶対化する一方、R/P-H等は借用Storage.dirを再利用する。そこでP-I2 stateに `storage_dir_at_capture: PathBuf`、`cwd_at_capture: Option<PathBuf>`、`absolute_at_capture: PathBuf` を保持する。cwdは相対入力だけSomeとし、既存absolute_unobservedで **まだ正規化していない** 絶対表現を捕捉する。既存walkが先に各componentの安全性を検査する順序を保つ。

取得はguard許可→このpath捕捉→root/正規lockの全観測→同じpath再検査と固定rootでpending検査→token返却とする。取得前のcheck_restore_accessに未束縛の相対Storage.dirを渡して別rootのpendingを読ませず、pendingは捕捉した安全な絶対rootから確認する。取得中にCWDが変化した場合もtokenを発行しない。

各recheckの先頭と末尾で、Storage.dirが捕捉入力と同じであり、相対入力なら現在CWDが捕捉CWDと同じ、現在のabsolute_unobserved結果がabsolute_at_captureと同じであることを検査する。その上で保持した元/解決先のroot/lock/祖先identityを再照合する。CWD変更でたまたま別rootが同じ内容でも失効する。絶対Storage.dirはCWDに依存しないため、無関係なCWD変更だけでは拒否しない。relative表現の受理を全面禁止したり、Storage.dirを書換えたりしない。

新P-V/Aは、**RestoreTargetを観測・recheckしてから** RestoreBase捕捉/P-H計画などStorage.dirを使う処理へ進む。各observer/Qの後とR最終呼出し直前にも同tokenをrecheckし、その検査と後続R/P-H呼出しの間へCWDを変更できるhookを置かない。CWDがpreview待機中に変わればapplyの新target取得で生lock/root対応が不一致となり副作用前拒否する。CWDを元へ戻すことは新previewの再計算を許す条件であり、失効した旧tokenを復活させない。

これは同期呼出しの観測境界でのCWD変更検出である。別threadによる任意時点のSetCurrentDirectoryとR内部path利用までを原子的に固定する契約は追加しない。今回の静的検索ではsrcのset_current_dirはtest内であり、通常処理での変更は確認していない。通常処理へCWD変更が導入される場合やその競合まで受入対象とする場合は、絶対rootをR等へ渡す別設計が必要となる。Storage全体改修や相対pathの黙った再採用でこの制約を隠さない。

### 6.3 独立作者への限定oracle

| case | 実操作と判定 |
| --- | --- |
| 正常対照 | 正規名の生lock、元/解決先leaf、生handleの完全final pathとidentity一致で取得/recheck/実容量成功。属性観測の要求accessはREAD_ATTRIBUTESのみ、内容read/再lockなし |
| 同親rename後の取得 | Storage::atの生lockを保持したまま同親の別名へ実renameし、別Storage::atが新しい正規app.lockのexclusive lock取得に成功することをfixtureで先に確認。旧Storageからtoken発行0、新Storageは正規lockの正常対照となる |
| 取得後rename/再lock | 旧token取得→同親実rename→別Storageが正規app.lock取得→旧token recheck/available_bytes Err。正規pathを元の生lockへ戻しても旧tokenはErr、新tokenだけ正常に取得できる。二つの生lockをfixture操作以外でcloseしない |
| query中rename | 実queryを一度行ったseam内で同親rename/再lockし、query結果Ok/Errを分ける。後検査で失効し、以後query0。実renameまたは再lock不成立を拒否PASSにしない |
| leaf拒否 | 正規leaf不在/別file/危険型・属性観測不能を独立caseとする。上位の親不一致で止まるfixtureを完全名/leaf同一性の検証へ数えない。既存parent/root試験も維持する |
| relative/CWD | 隔離子processでA/hostをrelative Storageとして捕捉し、同じ内容のB/hostを用意。CWDをBへ移すと旧tokenが失効し、新規取得も旧生lockとB root不一致で拒否。Aへ戻しても旧tokenは失効、新tokenは成功。query中変更のOk/Err両方、絶対Storage＋CWD変更の正常対照も確認 |

ledgerはfixtureのrename/新lock作成直後を基準にし、旧別名lockと新正規lockの両方を含める。生lockの内容readが排他で拒否される場合、専用fixtureの既知空bytes・長さ・属性/identityを記録し、名前だけに依存した通常file読取を行わない。検証処理自身の追加file/dir/write/cleanupは0である。復元先fixture以外のCWD/環境へ影響させないため、CWD caseは既存の有限timeout子processと復帰guardを使う。

本追補を独立Preへ返す。公開署名・file数・model/effort・既定gateは変更しない。実rename/属性open/再lockとCWD試験は本設計では未実行であり、P-I2作者→最小差分/RED→実装→独立runner/Postの証拠で確定する。P-I3 check_media、P-H、P-V/Aの他の未完をこの追補で承認しない。今回もusage/model実行metadataは未取得である。

## 7. P-I3限定追補：private試験seamの接合

2026-12-14、designer指定 `gpt-6-astra/high`。P-I3の既定計画/限定Preと [preview設計§3](design-i3-restore-preview.md) のcheck_mediaを入力とする。§6、既存所有・モデル・gateは保持する。本追補はstore.rs本体の固定済み部分と既存設計の静的接合だけであり、進行中P-I2試験へ編集/実行を加えない。P-I3開始許可ではなく追加Preへの入力である。

### 7.1 読取入口・配置

`RestoreIoPoint`、`RestoreLeaf`、以下check_media_withと既定publish_restore_leaf_withは **store.rs直下のprivate**、native file/dir bodyは `external_destination_windows` 内privateに置く。crate入口check_mediaはno-op observerでcheck_media_withを呼ぶ。public/test-only再公開、global hook、別のtest検証bodyを作らない。

```rust
// store.rs直下。既定crate入口と同じbool意味、入力検証と判定本体。
fn check_media_with<F>(
    target: &RestoreTarget<'_, '_>, reference: &AssetRef, expected: &[u8],
    observer: &mut F,
) -> Result<bool, String>
where F: FnMut(RestoreIoPoint, &Path) -> io::Result<()>;

// external_destination_windows内。既存leaf・publish後・memory再照合で共有。
fn read_restore_leaf_with<F>(
    target: &RestoreTarget<'_, '_>, parent: &BoundEntry, leaf: &OsStr,
    expected: &[u8], observer: &mut F,
) -> Result<(), String>
where F: FnMut(RestoreIoPoint, &Path) -> io::Result<()>;
```

check_media_withはrecheck/validate_asset_bytes→固定媒体先の存在判定を行い、安全に確認した欠損ならfalse（Readイベント0）、既存ならshared read body成功後trueとする。parentはtarget.state.directories内の当該保持assets entry、leafは既存filenameから得た単純名である。任意pathを受けない。通常入口から必要なadapterの橋渡しだけをpub(super)にできるが、上記読取body/試験口自体をcrateへ公開しない。missingからのdirectory作成・temp作成・write・cleanupは0である。

shared read bodyは保持parentからopen_restore_read_at→通常file/links=1/handleとpath identityを捕捉→BeforeRead→後検査→最初のexact比較/EOF→AfterRead→identity/全target再検査→保持readonly handleを先頭へ戻すobserverなしexact再読/EOF→全後検査の順である。AfterReadがErrでも後半を省略しない。最初のread自体がErrならそのResultも保持し、安全なidentityが確認できる範囲で同じ後検査/再読を行う。identity不一致後は別leafをopenし直さない。recheck_memoryも同bodyをno-opで使い、予定sealとの事前一致は従来どおり別に確認する。

### 7.2 12点と対応path

```rust
enum RestoreIoPoint {
    BeforeDirectoryCreate, AfterDirectoryCreate,
    BeforeTempCreate, AfterTempCreate,
    BeforeWrite, AfterWrite, BeforeSync, AfterSync,
    BeforeRename, AfterRename, BeforeRead, AfterRead,
}
```

| 点 | observerへ渡すpath / 発火条件 |
| --- | --- |
| BeforeDirectoryCreate / AfterDirectoryCreate | 今回一段だけ作成する解決済み絶対directory。既存directory再利用では発火しない |
| BeforeTempCreate / AfterTempCreate | 今回の解決済み絶対temp名。新規publishだけで発火する |
| BeforeWrite / AfterWrite、BeforeSync / AfterSync | 保持tempの絶対path（最終leafではない） |
| BeforeRename / AfterRename | 最終destinationの絶対path。temp pathは保持entryから判定し、observerのpathに混在させない |
| BeforeRead / AfterRead | 読only handleを捕捉済みの既存/公開済みleafの絶対path。初回exact比較を囲み、observerなしの再読には再発火しない |

Beforeは前提検査後に発火する。そのOk/Errにかかわらず後検査し、Errならnative action0・対応After0で止まる。Before/後検査成功後にnative actionを一度試行した場合は、そのOk/Err双方で対応Afterを一度発火して結果を保持する。途中で不成立となったfixtureを後段イベント到達と数えない。identity/seal違反が最優先、全後検査成功時はnative結果、次にAfter observer結果の順で返す。

### 7.3 Windows file stepの正確な借用と状態

§4の署名をそのまま確定する。`RestoreFilePhase` と関数はWindows adapter内privateである。型名のtargetは **store.rs直下の実RestoreTarget** であり、独立したコピーstate/tokenではない。

```rust
enum RestoreFilePhase { Write, Sync, Rename }
fn restore_file_step<F, A>(
    target: &RestoreTarget<'_, '_>, entry: &BoundEntry, destination: &Path,
    phase: RestoreFilePhase, observer: &mut F, action: A,
) -> Result<(), String>
where F: FnMut(RestoreIoPoint, &Path) -> io::Result<()>,
      A: FnOnce(&File) -> io::Result<()>;
```

stateは `&target.state`、Storage/guardはtargetの同じ借用から取得し、target.recheckを使って§6も検査する。entryは**今回のFILE_CREATEが返したtemp handleを所有する局所BoundEntry**であり、target.state.directoriesの要素ではない。destinationは選択済みRestoreLeafから決定した固定最終pathで、そのparentをstate.directoriesの保持entryへ照合する。Write/Syncのactionにはentry.handleだけを渡す。Renameの通常actionは同じentry.handleと、この保持parent.handle＋単純destination名を捕捉して既存rename_new_atを一度呼ぶ。試験は同じbodyへ実部分write→Err、実sync→Errを渡せる。

全phaseのBefore後はtemp handle/path一致・destination欠損・全targetを検査する。Write/SyncのAfter後とRenameがErrの場合は同じ未公開状態、RenameがOkの場合はdestinationが同じhandle identityかつtemp欠損という公開状態を検査する。entry.pathは元temp名のまま保持し、rename後に別fileをentryとして採用しない。RenameがErrなのにtemp消失/公開先出現など結果が一致しなければ恒久失効する。rename成功後のobserver Errでも公開状態を検査してからErrを返し、追加write/cleanupはしない。

publish側はrename actionを囲む局所の `Option<bool>` に実native結果だけを記録する（初期None、試行時Some(result.is_ok())）。stepの合成Errからnative失敗を推測しない。Some(true)なら、stepがobserver Errを返していても同tokenが有効であることを確認し、shared read bodyによる公開先exact再照合まで行ってから保持Errを返す。このErr後の照合にはno-op observerを渡し、新たなfault callbackを連鎖させない。token失効時は追加openを行わない。正常なstep成功時の公開先照合には元observerを渡しBeforeRead/AfterReadへ到達する。memory sealを成功として確定するのはstep/読取の両方が成功した場合だけである。

### 7.4 作成結果の採用と作者の到達条件

directory作成は&mut targetを受ける既定publish body内で行う。native create成功handleを局所所有→AfterDirectoryCreateのResult保持→親/他の観測と作成handle/pathを照合→**その欠損slotだけ**作成handleに束縛して更新→全target.recheck→observer結果、の順である。自分が作ったdirectoryに旧「欠損」期待をそのまま当てて失効させない一方、pathに現れた別directoryを採用しない。native Errなら成功handleがないためslot更新なし、欠損維持と全targetを後検査する。tempも成功handleだけを局所entryに採用し、Err時にpathから代替handleを取得しない。更新のmutable borrowはobserver/recheck前に終え、stateを取り外した偽tokenやunsafeな別借用を作らない。

identity・型・観測不能・検証済み内容seal不一致は既定どおり恒久失効する。安全性検査が全成功する単独observer Err/既知の部分write・sync Errは、Errを返して処理を止めるが共通guardをblockせず、残存物を削除しない。P-I2のlock/CWD失効も同じ再検査へ含む。

独立作者はstore.rs専用cfg(test)からcheck_media_withの正常/安全な欠損/AfterRead同identity改変Ok・Err/無変更Errを直接呼ぶ。Windows adapter内専用cfg(test)はshared readとfile stepのnative到達、12点の正確なpath、Before Errのaction/After0、native Err時のAfter1、作成handle採用・非採用と恒久失効を確認する。publish既存leafとcheck_mediaの両方が同じAfterRead再読bodyへ通る証拠を残す。fixtureの変更直後をledger基準として追加write/cleanup0を判定し、通常readが通らないfixtureを改変検出成功へ数えない。

追加所有・公開APIは不要である。追加Pre後もP-I2所有返却/独立Postと既定開始条件を待ち、作者→最小API→独立RED→実装→runner/Postを維持する。本追補では本体/試験の変更・実行・git書込を行っていない。usage/model実行metadataは未取得である。
