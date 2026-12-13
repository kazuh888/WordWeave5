# I3-E-D：初回実測に基づく限定是正

2026-12-13。designer指定 `gpt-6-astra/high`。API/interface Skillを適用し、所有は本書のみである。[E-D詳細](design-i3-export-directory.md) のhandle保持・新規のみ・差替え拒否、[E-S追補](design-i3-export-coordinator.md)、AH-AC16を維持する。現 `src/store.rs` と ローカルの `logs/i3-ed-impl/green-01-tests.stdout.log` と `green-01-tests.stderr.log` を読んだ。本体/既存試験/他文書は未変更、再実行・OS5再試行・権限依頼なし。実行metadata/usage counterは未取得である。

## 1. 証拠と判断

初回結果は28件中19 PASS / 9 FAILである。eda04の通常renameはOS87、eda05のfile/directory/hardlink/junction衝突も全てraw BOOL=0 / OS87である。eda05の表示上のPASSは「APIが有効なrenameを実行して既存先を拒否した」証拠ではない。成功対照と意味のある衝突statusが必要である。

ed09/19/20/21は `swap_directory` の `fs::rename` がOS5となり、coordinatorの差替え検出へ到達していない。これはfixture不成立であり、保護検査のPASSでも検査漏れの証拠でもない。ed03/07/08/10には、子孫を開いていない時点で実差替えが成立した別の証拠がある。OS87の厳密な原因をAPI仕様一般またはbuffer長だけに断定せず、下記の直接native呼出しを次の単一実装案とする。

## 2. native renameへ限定変更

`src/store.rs::external_destination_windows` の既存private署名を維持する。

```rust
fn rename_new_at(file: &File, parent: &File, leaf: &OsStr) -> std::io::Result<()>;
fn rename_new_at_observed<F>(
    file: &File, parent: &File, leaf: &OsStr, observed: F,
) -> std::io::Result<()> where F: FnOnce(i32);

#[link(name = "ntdll")]
extern "system" {
    fn NtSetInformationFile(
        file: *mut c_void, status: *mut IoStatusBlock,
        information: *mut c_void, length: u32, class: i32,
    ) -> i32;
}
```

SetFileInformationByHandle(FileRenameInfo=3)の代わりに、**NtSetInformationFile(FileRenameInformation=10)** を一度だけ呼ぶ。fileは既存NtCreateFileで作成・write/sync済みの保持temp、RootDirectoryは同じ追跡済み親handle、FileNameは既存native_leafで検証した単純名、ReplaceIfExists=falseである。既存のDELETEアクセス、親のTRAVERSE/READ_ATTRIBUTES、share=7、guard、元親/root/子の保持と前後identity検査を変えない。権限昇格・ACL変更・POSIX/replace flags・再試行fallback・path指定renameへの切替はない。[NtSetInformationFile](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntsetinformationfile)、[FILE_RENAME_INFORMATION](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)

native bufferは別名 `FileRenameInformation` のrepr(C)とし、先頭union相当4byteを0、RootDirectory、u32 FileNameLength、u16 FileName[1]の順とする。pointer幅に応じた既存ABI試験を更新する（64bitはroot offset 8 / length 16 / name 20 / size 24、32bitは4 / 8 / 12 / 16）。名前はbyte長をchecked計算し、公式の最低長に合わせ **size_of(header)+name_bytes** をchecked確保してu32へ変換する。alignedなusize allocation全体を0初期化し、name offsetからUTF-16をコピーする。FileNameLengthはpaddingを含めない。既存IoStatusBlockを使い、呼出し中のbuffer/handle寿命を維持する。

observerのi32の意味はBOOLから**実NTSTATUS**へ変わる。同期handleでの実結果を捕捉してから一度通知し、正常はSTATUS_SUCCESS=0、失敗はstatusを16進で保持するio::Errorとする。GetLastError/raw_os_errorでNTSTATUSを読み替えない。同期完了を前提とする既存FILE_SYNCHRONOUS_IO_NONALERTを外さず、IO_STATUS_BLOCKも確認する。未完了/想定外statusを成功にせず、非同期化・追加syscallでの再試行は別設計となる。E-S側のResult<(), String>契約は不変である。

独立作者はeda04/05を対として更新する。同じ親/権限/handle/buffer構成の不存在名で到達1回・STATUS_SUCCESS・元temp identity/bytesのleafへの移動・元名不存在を先に確認する。各既存先はtempと異なるidentityであることを確認し、到達1回・Err・衝突に対応するstatus・侵入先と元tempの名前/identity/bytes保全を要求する。単なる負statusでAPI不正を合格にせず、STATUS_INVALID_PARAMETER等は阻止として残す。ReplaceIfExists=falseで別objectが存在する基本oracleはSTATUS_OBJECT_NAME_COLLISION（0xC0000035）である。type/FSにより別statusとなれば理由を独立確認し、観測値だけへ期待値を合わせない。[Microsoftの衝突条件](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fsa/87f86c9b-6c2a-4803-84b7-131a74a434fa)

## 3. 実差替えとOSによる阻止を分ける

公式文書は、openされた子孫を含むdirectoryのrenameを制限する。現handleを一時closeする、共有条件/権限を変える、oplockで迂回する処理を導入しない。既存OS5ログを残し、同条件を繰り返して通るまで試さない。以下は**異なる、open子孫を作らないfixture構成**である。対象自身の保持handleは残す。対象の閉じたsentinel fileや内容複製は許容するが、試験側の列挙/読取handleもrename前に閉じる。[directory renameの制約](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)

| 対象/旧case | 是正する実fixture | 保持するoracle |
| --- | --- | --- |
| parent / ed09 | parentの実移動はplan後・root作成前のed03相当で行う。root作成後のparent実移動は再試行しない | 元観測不一致によるcreate拒否、callback Ok/Err、注入後ledger不変 |
| root / ed09・ed21 | root作成後・子/temp作成前に実差替えする。DirectoryCreated/BeforeTempCreate/次child前を使う | 元root handle継続、別通常rootを不採用、追加作成/書込み0 |
| 各子 / ed09 | 対象ごとに必要な祖先だけを作り、対象をopen子孫のない末端にする。active tempは**対象とは別の枝**へ置く。例：対象assetsなら書込みaudio-history/blob、対象audio-historyならassets/blob、対象audio-history/assetsならassets/blob | BeforeWrite/BeforeSync/BeforeRenameで各対象の実identity差替え、callback Ok/Errとも後続I/O/cleanup0。元と代替の両ledger保全 |
| 各子 / ed19 | 対象ごとに必要な祖先だけ作る。audio-history試験でaudio-history/assetsを先に作らない。対象自身のsentinelは書込handleを閉じる | with_checked_path callback Ok/Errとも実差替え検出、結果不採用、恒久失効 |
| Err後失効 / ed20 | root全体でなく、active tempの祖先でない空の追跡済み兄弟dirを全Before/After段階で差替える | callback Errでも後検査が失効を記録。処理停止後に元pathへ復帰してもrecheck/後続write拒否、注入後ledger保全 |
| 次child / ed21 | rootは子を作る前、子は必要な祖先のみを作って末端のまま実差替えする | create_childが全tracked directoryを確認し、別枝への新規作成も拒否する |

各fixtureは実rename成功、parked側=元identity、同path代替=別identity、必要内容一致を明示してから検査を評価する。ここでもrename不成立ならfixture failureであり、条件付きPASS/ignoreへ変えない。成功をまだ実測していない構成は設計候補として扱う。

## 4. open子孫ありの後段root/parent検査を別途証明する

実差替え時点を前へ移すだけでは、copy後のroot/parent検査が省略されても検出できない。そこで `external_destination_windows::i3_ed_adapter_tests` 内だけで、後段stateの観測対象pathを別の**実通常directory**へ一時差し替える。製品側のseam/APIは増やさず、private fieldへアクセスできる既存の同file子test moduleを使う。

```rust
// 以下はadapter内のcfg(test)専用helper。製品moduleへ置かない。
#[derive(Clone, Copy)]
enum ObservationSlot { Original(usize), BoundDirectory(usize) }
fn replace_observed_path(
    state: &mut CreatedState, slot: ObservationSlot, replacement: PathBuf,
) -> PathBuf;
```

全子を作成・fileをpublishした実CreatedStateを用意する。対象は `original.observations[index].path`（元親/root、元pathとresolved側の各観測）と `directories[index].path`（root/各子）を別fixtureで網羅する。helperはpathだけをmem::replaceし元pathを返す。**元の期待fingerprint/identity・全File handle・invalid flagは変更しない。** replacementには同type・必要内容一致・別identityを確認した実donor directoryを使う。実recheckはnative observe(donor)の結果を元identityと比較するため、検査結果のmockではない。

各slotで、差替え前recheck成功→test-memory上の対象path変更→実recheck Err→元pathを戻す→recheck/次write/次childが恒久拒否、全filesystem ledger不変を要求する。1個の便利なslotだけで全分岐の証拠にせず、対象slotの列挙と実行件数を記録する。独立した複数fixtureを使い、最初の失効が他slotの検査を隠さないようにする。

これは**後段でのroot/parent/子の比較分岐と失効の試験**であり、directoryをOS上で実移動した証拠ではない。上位が後段recheckを呼ぶことは§3の末端兄弟dirを使った実observer Ok/Err試験で検査する。この二つを接合し、open子孫ありroot/parentの実移動は「OSで阻止・差替え後の挙動は未観測」と報告する。OS5をcoordinator拒否へ数え直さない。

## 5. E-Sへの影響・承認境界

E-Dのcrate限定API、guard・handle寿命、marker最後、完了/未完了/不明の区別、既存v1の契約は不変である。E-Sの実fixtureもDirectoryCreatedでroot、copy後/BeforeFinalValidationではopen子孫のないassetsまたはaudio-history/assetsを用いる。root/parentが全closure構成後に実差替えできたとは報告しない。E-SからE-D stateへアクセスする試験公開口を作らず、後段root/parent比較は§4のE-D独立証拠と、E-Sが保持tokenの検査を呼ぶ証拠で接合する。

初回19 PASSをE-D受入へ流用せず、normal native rename・意味のある衝突・実差替え・後段比較分岐を独立作者が固定してから、変更影響分の再検証へ渡す。最大5file基準は維持し、本体/試験の変更候補は従来のstore.rs一本である。今回の作業は設計のみであり、試験期待値やgateの変更承認ではない。

未決は、native APIの現OS/FS上での成功対照、type別の衝突status、再構成fixtureの実成立である。権限や対応FS範囲の変更が必要になれば親へ戻す。元E05の「全closure後のroot実差替え」を物理移動そのものの必須実機証拠と解釈する場合、その項目は未達のまま残る。上記の分割証拠で検査要件を満たすかは限定独立Preと親/plannerの判断を要し、designerが基準を緩和して閉じない。全process攻撃の排除や電源断耐性へ保証を拡張しない。
