# I3-E-D：Windows宛先の限定詳細設計

2026-12-13。planner指定 `gpt-6-astra/high`。承認済み [spec.md](spec.md) AH-AC16、[E設計](design-i3-export.md) §3–6、[再開計画](save-resume-plan.md) E-Dを具体化する。API/interface Skillを適用した。所有は本書のみである。本体の所有候補は `src/store.rs` 一本であり、E-R/V3の未完成差分・E-Sの実装に依存しない。実行metadata・usage開始/終了counterは未取得、実行試験なしである。

## 1. 不変の境界とAPI

既存 `write_external_file` の既存leaf置換、`create_external_directory` / `write_external_bundle`、v1の履歴保存拒否、normal/early-trial保護root、write-block中の外部退避を変更しない。既存 `prepare_external_destination(..., Directory, ...)`、path/component検証、保護region判定、FileIdentityと保持handleによる観測を再利用する。旧helperを新規leaf専用へ変更せず、E専用の経路を追加する。

以下はE設計どおり `src/store.rs` のExternalExportGuard付近に置くcrate限定APIである。fieldはprivate、Clone/Deserialize/任意path constructorは設けない。

```rust
pub(crate) struct NewExternalDirectory<'g> { /* CheckedExternalDestination<'g> */ }
pub(crate) struct CreatedExternalDirectory<'g> { /* guard + owned Windows state */ }
pub(crate) fn plan_new_external_directory<'g>(
    root: &Path, dest: &Path, guard: &'g ExternalExportGuard,
) -> Result<NewExternalDirectory<'g>, String>;
impl<'g> NewExternalDirectory<'g> {
    pub(crate) fn available_bytes(&self) -> Result<u64, String>;
    pub(crate) fn create(self) -> Result<CreatedExternalDirectory<'g>, String>;
}
impl CreatedExternalDirectory<'_> {
    pub(crate) fn create_child(&mut self, relative: &Path) -> Result<(), String>;
    pub(crate) fn recheck(&self) -> Result<(), String>;
    pub(crate) fn with_checked_path<T>(
        &self, read: impl FnOnce(&Path) -> Result<T, String>,
    ) -> Result<T, String>;
}
pub(crate) fn write_new_external_file_under_guard(
    output: &CreatedExternalDirectory<'_>, relative: &Path, bytes: &[u8],
) -> Result<(), String>;
```

Windows stateは既存の親/保護root/元path traversalのobservationsを終了まで保持する。さらに作成rootと各子の `path + FileIdentity + Fingerprint + File` を所有し、元のdirectoryを同じpathの別objectへ差し替えない。親への参照はそのstate内の保持handleだけから取り出す。identity不一致を検出したtokenにはprivate `Cell<bool>` の失効印を立て、pathが戻っても再利用しない。非Windowsは既存同様に拒否し、空の検査結果で成功させない。

relativeはNormal componentのみ、各componentへ既存の厳格なleaf検証を適用する。空、絶対path、`.` / `..`、ADS、separator入りleaf、予約名、末尾dot/space等は拒否する。親は既に追跡済みでなければならず、create_dir_all、未追跡中間directoryの採用はしない。fileは通常fileかつlink数1を要求する。

## 2. 容量と担当

Cargo.tomlには `fs2 = "0.4"`、ローカル解決済みsourceは0.4.3がある。しかし同版Windowsのavailable_spaceはGetVolumePathNameWの261要素bufferとGetDiskFreeSpaceWを使い、算出したfree_spaceをそのまま返す。今回の既存adapterはVolume GUIDのresolved pathを使うため、新しい依存やfs2更新を入れず、既定E設計どおりkernel32の `GetDiskFreeSpaceExW` を限定FFIで呼ぶ。

private `fn available_on_directory(path: &Path) -> std::io::Result<u64>` をWindows adapter内に置く。検査済み親のresolved pathをNUL終端UTF-16へ変換し、`lpFreeBytesAvailableToCaller` の64bit値を採用する。total/freeへの代替・32bit切詰めはしない。pathはnullにせず、容量照会の前後で元observationsを再検査する。照会Errでも後検査を実施し、差替えがあればその拒否を優先する。容量照会のFILE_LIST_DIRECTORY権限不足はErrであり、ACL変更・権限昇格・無限容量への代替はしない。[Microsoft API契約](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getdiskfreespaceexw)

**E-Dは容量値取得とidentity維持、E-Sは必要bytesのchecked加算・不足比較を所有する。** E-Dにbackup内訳や重複排除を持ち込まない。E-Sは全最終fileの論理長をchecked加算し、overflowまたはrequired > availableならcreate前拒否、等値は許可する。容量不足/overflowのexport全体oracleはE-Sで固定し、E-Dの取得単体試験をその代替にしない。予約・metadata・同時利用による不足は残り、write/sync失敗処理を省略しない。

## 3. 作成と観測を一操作に束縛する

`fs::create_dir(path)` の後に `observe(path)` するだけでは、両者の間に侵入した通常directoryを作成結果へ誤採用する。E専用は **NtCreateFileのFILE_CREATEでdirectoryを作り、同時に返るhandleからidentityを取得する**。CreateDirectory→再openや、観測前に同じ隙間を持つ一時directory方式へ戻さない。[NtCreateFileの公式契約](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntcreatefile)

`external_destination_windows` 内に次のprivate関数を置く。低層はguardを取得せず、Eの保持stateからだけ呼ぶ。

```rust
fn open_bound_parent(path: &Path, expected: FileIdentity) -> std::io::Result<File>;
fn create_directory_at(parent: &File, leaf: &OsStr) -> std::io::Result<File>;
fn create_temp_at(parent: &File, leaf: &OsStr) -> std::io::Result<File>;
fn rename_new_at(file: &File, parent: &File, leaf: &OsStr) -> std::io::Result<()>;
fn fingerprint_handle(file: &File) -> Result<Fingerprint, ExternalDestinationError>;
```

`fingerprint_handle` は既存observeのhandle上のGetFileType/GetFileInformationByHandle/GetFileInformationByHandleEx検査を同条件で抽出する。既存path側のsymlink_metadata、reparse/type/link判定は残す。旧observeの受理範囲・error変換を変更しない。

最初の親は、既存checked stateの保持handleのfinal_path（検証済みVolume GUID形式）からNT名へ限定変換し、NtCreateFileのFILE_OPENで追加handleを得る。`\\?\Volume{...}\...` から `\??\Volume{...}\...` へのprefix変換だけを許し、任意device名を受けない。このhandleのfingerprintが元の親identityと一致し、元observationsの前後検査も成功してから使う。これによりRootDirectoryにはNtCreateFileで得たhandleを渡す。別物を開いた場合は書込み前拒否である。

作成はRootDirectory=保持親handle、ObjectName=検証済み単一leaf、CreateDisposition=FILE_CREATE（2）、CreateOptions=FILE_DIRECTORY_FILE（1）| FILE_SYNCHRONOUS_IO_NONALERT（0x20）とする。FILE_OPEN_IFは使わない。directoryのDesiredAccessはFILE_READ_ATTRIBUTES | FILE_TRAVERSE | SYNCHRONIZE、ShareAccessはREAD | WRITE | DELETE（7）、security descriptor/EA/allocationはnull、ObjectAttributesはOBJ_CASE_INSENSITIVEである。既存entryは種類を問わず衝突となる。DIRの互換option一覧にないFILE_OPEN_REPARSE_POINTを無条件にORしない。FILE_CREATEで既存leafを開かず、返却handleのreparse/type検査でも拒否する。

成功status、IO_STATUS_BLOCK.Information=FILE_CREATED、valid handleを確認し、handleを直ちにFileのRAII所有へ移す。handle fingerprintを基準に、現在のpathをobserveして同一identity/typeであることを確認する。**ここで別path objectのhandleへ入れ替えない。** 元親/保護rootのobservationsを再検査し、計画時の「今回作成するleafの不存在」だけを新identityへ遷移する。同leafの元path/resolved pathの複数観測はすべて作成handleと照合する。その他の不存在観測や既存handleは消さない。新stateを返す前に全体を再検査する。

root/子作成の返却handleを得た直後に第三者がrenameした場合も元objectを保持できる。path照合が不一致ならErr、追加child/file作成0、元directory・差替え先とも保全する。失敗時にpathを調べて「作成済みのようだから成功」と推測しない。作成が実施されたか不明な異常statusでも残存directoryの自動削除・再採用をしない。

## 4. 新規tempとleaf公開

temp名は既存atomic_temp_path相当の生成と厳格な単一leaf検証を使い、追跡済み親の下にcreate_temp_atで作る。生成名の衝突はErrであり、既存tempを開く・削除する・無制限に再試行する動作はない。NtCreateFileはFILE_CREATE、FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT、DesiredAccess=GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE、ShareAccess=7である。既存link/fileは開かず、作成した同一Fileをwrite_all→sync_all→renameの間保持する。別pathからtempを開き直さない。

directory chainとtempのpath/handle identity、通常file・link数1をtemp作成後、write前後、sync前後、rename前後で検査する。各境界の差替え拒否後は書込み・renameを続けない。leaf不存在の事前観測を行った上で、公開の置換拒否そのものはOSへ渡す。

`rename_new_at` はSetFileInformationByHandleのFileRenameInfo（3）、FILE_RENAME_INFO.ReplaceIfExists=false、RootDirectory=追跡親handle、FileName=単一leafを使用する。sourceは保持temp handleである。FileNameLengthはUTF-16のbyte長をchecked算出する。既存leafや直前侵入leafに対して置換しない。MoveFileExのREPLACE_EXISTINGや既存atomic_write_with_tempへ委譲しない。[FILE_RENAME_INFO](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_rename_info)、[SetFileInformationByHandle](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-setfileinformationbyhandle)

rename後はleafを元tempのidentityと比較する（元temp名の不存在を事前観測のまま照合しない）。成功/失敗どちらでもdirectory chainを後検査する。Errを成功に読み替える処理はE-Dには置かない。E-Sのmarker公開後は、E設計どおり同tokenの安全なexact再読により「完了/未完了/不明」を判定する。rename実施後のobserver Errもこの経路へ届く。

E専用経路は失敗時の自動cleanupを一切しない。DROPではhandleを閉じるだけとし、DELETE_ON_CLOSEも設定しない。これにより差替え検出後のpath指定削除を構造的に避ける。hostと元sourceは常に読取のみである。途中dir/tempが残ることは既定E契約どおりであり、同じ既存directoryへのmerge再試行は拒否する。

## 5. private試験seamと独立oracle

E-Rとは独立して `src/store.rs` の新API直近に以下を置く。既定入口は常に実capacity query/実I/Oとno-op observerを渡す。test moduleからprivate関数を呼べるだけとし、公開fault口・global hook・gate resetを追加しない。

```rust
fn available_bytes_with<Q>(
    plan: &NewExternalDirectory<'_>, query: Q,
) -> Result<u64, String>
where Q: FnOnce(&Path) -> std::io::Result<u64>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExternalIoPoint {
    BeforeDirectoryCreate, AfterDirectoryCreate,
    BeforeTempCreate, AfterTempCreate,
    BeforeWrite, AfterWrite, BeforeSync, AfterSync,
    BeforeRename, AfterRename,
}
fn create_external_directory_with<'g, F>(
    plan: NewExternalDirectory<'g>, observer: &mut F,
) -> Result<CreatedExternalDirectory<'g>, String>
where F: FnMut(ExternalIoPoint, &Path) -> std::io::Result<()>;
fn create_external_child_with<F>(
    output: &mut CreatedExternalDirectory<'_>, relative: &Path, observer: &mut F,
) -> Result<(), String>
where F: FnMut(ExternalIoPoint, &Path) -> std::io::Result<()>;
fn write_new_external_file_with<F>(
    output: &CreatedExternalDirectory<'_>, relative: &Path, bytes: &[u8], observer: &mut F,
) -> Result<(), String>
where F: FnMut(ExternalIoPoint, &Path) -> std::io::Result<()>;
```

observerのPathはその段階の対象directory/temp/最終leafである。順序は **Before observer→実identity検査→実syscall→After observer→必須後検査** である。AfterDirectoryCreate/AfterTempCreateは返却Fileの所有を確立してから、path観測結果を採用する前に呼ぶ。BeforeでErrなら実syscallは0回だが後検査は行う。syscall ErrでもAfterと後検査へ進み、After Errを `?` で返してidentity検査を飛ばさない。最初のI/O errorを保持し、identity不一致があればそれを優先する。queryもErr/Okとも必須後検査へ進む。with_checked_pathもread Err/Okとも同じ後検査を行う。

**上位Before observerでの侵入拒否は、OSの実衝突の証拠にしない。** 不存在leafの再検査で止まることがあるためである。上位検査はそのまま維持し、実衝突は `external_destination_windows` 内の独立 `#[cfg(all(test, windows))]` 子moduleから、§3のprivate低層wrapperへ既存leafを直接渡して検査する。所有は同じ `src/store.rs` 一本であり、test専用public/re-exportは追加しない。

実syscall到達は次のprivate共通bodyで確認する。既定のcreate_directory_at/create_temp_at/rename_new_atは対応するbodyへ `|_| {}` を渡す。observedは実FFI呼出し直後にraw返値を一度通知するだけであり、呼出し省略・返値差替え・fault注入はできない。

```rust
fn create_directory_at_observed<F>(parent: &File, leaf: &OsStr, observed: F)
    -> std::io::Result<File> where F: FnOnce(i32);
fn create_temp_at_observed<F>(parent: &File, leaf: &OsStr, observed: F)
    -> std::io::Result<File> where F: FnOnce(i32);
fn rename_new_at_observed<F>(file: &File, parent: &File, leaf: &OsStr, observed: F)
    -> std::io::Result<()> where F: FnOnce(i32);
```

前二者はNtCreateFileのNTSTATUS、後者はSetFileInformationByHandleのBOOL返値を通知する。Win32失敗時のlast_os_errorはcallbackより前に捕捉し、callback後のerrorを誤採用しない。低層はleaf形式・buffer長を検査するが、filesystem上のleaf不存在を事前判定せず、FILE_CREATE/ReplaceIfExists=falseを実OSへ渡す。独立fixtureは正当なleaf、実NtCreateFile由来の親handle、renameでは実create→write→sync済みtempを用意する。各呼出しについてcallback count=1とraw返値、Resultを併記し、上位事前拒否や合成Errと区別する。

| 独立fixture | oracle/範囲 |
| --- | --- |
| capacity queryが0/u64::MAX/Err、query内で親差替え後Ok/Err | callは1回、実検査を共有、差替え時Err、dest未作成。取得Errを無限容量にしない。requiredの不足/overflowはE-S所有である |
| BeforeDirectoryCreateで同名通常directory/file/linkを侵入 | 上位の不存在/identity検査による事前拒否を維持、既存sentinel bytes不変、既存dirの採用0。これだけでFILE_CREATE実衝突済みとはしない |
| AfterDirectoryCreateで元dirをrenameし同名通常dirを置く | 元handle identityとpath不一致、token返却/追加書込み0、両者の注入直後ledgerを保全。子でも同じ |
| root/各子/元親をBeforeWrite/BeforeSync/BeforeRename、read callback中に差替え、callback OkとErrを分離 | 以後のwrite/rename/cleanup0。内容一致の別通常dirでも拒否。元dirと差替え先の注入直後ledger不変 |
| BeforeTempCreateでtemp名侵入、BeforeRenameで最終leaf侵入 | 上位事前拒否を維持し、侵入bytes/identity不変、temp自動消去0。実syscall衝突の証拠は次の低層直接試験で得る |
| create_directory_at_observed/create_temp_at_observedへ不存在leafと既存leafを直接渡す | 不存在は実syscall到達1回・成功・新identity取得、既存は実syscall到達1回・失敗NTSTATUS・Err。通常file/directory/hardlink/reparseを区別し、既存entryのbytes/identity（directoryは子sentinel、linkはlink自体と参照先）を前後保全。衝突時に返却File/別object作成なし |
| rename_new_at_observedへ不存在leafと侵入済みleafを直接渡す | 不存在は実syscall到達1回・非zero・Ok、元temp identity/bytesがleafへ移りtemp名は消える。既存leafは到達1回・zero・OS errorを持つErr、侵入entryのbytes/identityと元tempの名前/bytes/identityが全て不変。file/directory/hardlink/reparseを区別し、link参照先も保全 |
| create/write/sync/renameのBefore/Afterで合成Err | 同じ本体の失敗経路、後検査必須、source不変、成功済みfile/tempを保全。AfterRename Errでは実leafが公開済みであることを確認 |
| 保護normal/early-trial root自身/子孫、alias/junction、元pathのjunction/../safe、既存dest、未知中間子 | 既存保護判定を保持、write/create0、双方ledger不変 |
| guard再入/競合/poison、write-block中 | 既存と同じexclusion。token使用中のwriter非重複、再入/poison拒否。export後もblockが残る。隔離processで検査しresetしない |
| 旧公開file置換・旧bundle/v1拒否 | 既存oracle不変。新規専用APIとの混同なし |

合成Errは実OSのdisk-full/flush障害を再現したという証拠ではない。実no-replace衝突、実directory差替え、実作成・write・sync・rename正常動作は別のWindows fixtureで確認する。巨大容量消費、権限変更、sleep、実学習データは用いない。hardlink/junctionの環境条件は既存試験方針に従い、作成不能を成功へ読み替えない。markerの完了/不明oracleとE01–08の全体接合はE-Sへ渡す。

## 6. FFIの検証責任・残余とhandoff

kernel32追加はGetDiskFreeSpaceExW、SetFileInformationByHandleである。ntdllのNtCreateFileをローカル `extern "system"` 宣言で追加する。新crate/feature変更は不要である。既存adapterと同じくunsafeを狭いwrapperへ閉じ込める。UNICODE_STRING、OBJECT_ATTRIBUTES、IO_STATUS_BLOCKのstatus/pointer union、FILE_RENAME_INFOはrepr(C)と正しいpointer幅を使い、サイズ/align/field offsetを固定ABIで独立確認する。可変名bufferはheader alignmentを満たす所有allocationで確保し、paddingを初期化、容量/byte長はchecked計算する。Vec<u8>をalignment保証なしでstruct pointerにcastしない。UTF-16値の所有期間はsyscall終了まで、Fileのfrom_raw_handleは成功handleへ一度だけである。NTSTATUSをWin32 GetLastErrorで解釈せず、失敗statusを保持してErrへ変換する。

通常ユーザーのdirectory/file accessとtempのDELETEアクセスを要求するが、管理者、SeBackupPrivilege、ACL変更、任意deviceアクセス、外部送信は必要としない。対応権限・API/FS能力を得られなければ拒否する。代替としてCreateDirectory→path再open、既存leaf置換、未確認identityを許すfallbackはない。現OS上のFFI ABI/link・Volume GUID親のNT open・相対rename可否は **未実行** であり、独立PreとWindows実装試験で確認する。既定環境で成立せず新権限/依存/対応範囲変更が必要なら親/plannerへ戻す。

保持handleは、path差替え後に別objectを採用する問題と作成/観測間の隙間を解消するために使う。全processへの排他ではない。検査直後のrenameや祖先移動をすべて阻止する保証、ABA変更の全履歴検知、他processによる内容改変防止、電源断後のdirectory-entry耐久性、返却後の不変性は追加しない。操作は元handleに束縛し、各観測境界の不一致を拒否する。容量も瞬間値であり予約ではない。

handoffはE-Dの同一fileを独立作者→実装者へ逐次所有させる。作者は上記private署名とoracleを使用し、ABI/unsafe・作成handle・no-replace・error後検査・旧契約を独立レビューする。本書作成はPre PASS/実装開始/Windows検証完了の代替ではない。既定のfocused/回帰/全体gateは維持し、E-R本体・テスト、E-S coordinator、V3、R/P/UIには手を付けない。
