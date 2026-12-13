# I3-E：v2 出力の限定設計

2026-12-13。planner指定 `gpt-6-astra/high`。所有は本書だけであり、[design-i3.md](design-i3.md) §3/7、[design-i3-verify.md](design-i3-verify.md) の承認済みV契約、[spec.md](spec.md) AH-AC16を接合する。API/interface Skillを適用する。V3完了前の準備であり、Eの独立Pre・planner所有確定を省かない。本体/テスト・U/I7/Vの他者差分は変更していない。実行metadata・usage開始/終了counterは未取得である。

## 1. APIとsnapshotの所有

既存 `backup::export(root,dest,deck,progress)` はv1のまま残し、candidateまたはdiskに履歴がある場合の宛先作成前拒否・wire1出力・既存テストを維持する。新入口だけを追加する。

```rust
pub fn export_v2(
    storage: &Storage, dest: &Path, deck: &[Entry], candidate: &Progress,
) -> Result<ExportV2Report, String>;
pub struct ExportV2Report {
    pub omissions: BackupOmissions,
    pub output_bytes: u64,
}
```

本体は `src/backup/export_v2.rs`、backup.rsはmodule/re-exportだけを担う。Reportは公開完了後の値であり、output_bytesは重複排除済み出力fileの論理bytes合計（filesystem使用量ではない）。VのBackupOmissions等は再定義しない。Storageを借用するが再open/at・load/recoverを呼ばない。既存app.lockを維持したままexternal export exclusionを1回だけ取得する。

候補は呼出中の不変参照である。latest rootだけをstrict disk Progressから取得し、candidateのaudio_historyを必ずそのOptionで置換する。disk leafなしならNone、読取失敗/未知版/不正pendingは拒否でありNone化しない。candidateの古い/未commit rootを検証対象や出力rootにしない。candidateの非履歴fieldsと渡されたdeckは現v1 exportと同じく未保存分を含めて出力する。diskの非履歴fieldsでそれらを上書きせず、ai_callsやdraftの復元処理もここで実行しない。

固定したHistoryRootはV2のverify_backup_historyで全closureを検証する。読取budgetは既存100,000 nodes/個別capとu64::MAX totalを使い、2GiB quota超の既存保存物を読めなくしない。新規保存quotaの検査は不要であり、元hostへ書くbytesは0である。整合した保存済みrootと明示した未保存非履歴候補のsnapshotであって、全diskファイルを同時刻に複製する保証ではない。

非履歴candidateを含むruntime2 Progressを限度付きserializeし、wire2/必須history fieldをVのdecoderで確認する。deck 64,000,000、Progress 100,000,000、manifest 8,000,000 bytesとVの100,000件上限を維持する。decode用確認後のtyped cloneは保持し続けない。

## 2. omissions収集：read-onlyの最小抽出

E入口はruntimeを常に `RuntimeObservation::NotObserved {}` とする。未実装I6の件数を0にせず、callerが任意のObservedを渡す入口も今回作らない。Reportとmanifestの両方が同じ値を持つ。I6/Cで観測generation・採用失効を確定してから必要な入口を追加する。ここで自動取消し・停止済み判定・再始動を導入しない。

recoveryは現HistoryWriter::recoverの状態判定を共有する。現関数は32件ページ、mut Storageを保持するwriterに属すが、分類自体は読取だけである。Eでは偽writerやStorageを作らず、以下を `src/audio_history/store.rs` にcrate-privateで追加する。

```rust
pub(crate) struct RecoveryExportRecord {
    pub operation: OperationId,
    pub state: RecoveryState,
}
pub(crate) struct RecoveryExportSnapshot {
    pub complete: bool,
    pub records: Vec<RecoveryExportRecord>,
    pub diagnostics: Vec<HistoryError>,
}
impl HistoryWriter<'_> {
    pub(crate) fn recovery_for_export(
        storage: &Storage, expected: Option<&RootRef>,
        guard: &ExternalExportGuard,
    ) -> Result<RecoveryExportSnapshot, HistoryError>;
}
```

guardはexclusionの所持を型で要求するだけで、通常write権限への変換・ensure_writable・再取得をしない。source path/pendingは既存recovery::guardとstrict pending_checkedを使って確認する。開始/終了でProgressHistoryHeadのrootとexpectedの一致を要求する。不一致/読取不能/pendingはErrとしてexportを拒否し、別headへrebaseしない。

分類本体は `classify_with_reader(reader: &HistoryReader<'_>, intent: &RecoveryIntent, current: &CurrentHistory) -> Result<(RecoveryState, Vec<BlobRef>), HistoryError>` へprivate抽出し、既存classifyもこれに委譲する。既存checked_old_plan_with_reader、receipt検査、mutation::recovery_planを再利用する。I1公開recoverの32件ページ・診断順・custom head・失敗時state・read limitの意味を変更しない。

Eの全件scannerはrecovery::operationsで昇順ID列を1回取得し、上限100,000の範囲でread_intent＋共通分類を1件ずつ行う。request hashやmissing refsは1件の分類中だけ使い、export snapshotへ保持しない。正常列挙の不正名/不正intent/分類失敗は既存の診断とConflict/Damaged表現を保持する。列挙全体が途中で失敗した場合はcomplete=false、取得不能な値を補わず診断を保持する。列挙前に失敗してrecordsが空でも「0件」と断定せずPartialである。全件の列挙終了・基底root不変確認ができた場合だけcomplete=trueである。個別破損があっても列挙自体のCompleteとは区別する。

export_v2側でVのRecoveryObservation::Observedへ写像する。完全性bool→coverage、既存7状態/12診断codeを一対一で写し、itemsはID昇順・重複なし。manifest容量/件数超過は宛先作成前の拒否であり、勝手に診断を切詰めて成功させない。source root/work/recoveryへの修復・GC・intentの完了処理は0回である。AlreadyCommittedはcleanup残存の診断であり未収録Trial数にしない。

## 3. 外部宛先と容量の限定helper

現 `ExternalExportGuard` は通常write-block中も取得可能であり、同processの通常/history/material writerとは直列化する。poison・同thread再入は拒否する。この既存方針を維持し、成功してもwrite-blockを解除しない。宛先root全体・assets/history/work・early-trialの両保護root、alias、junction/symlink/reparse、既存directory拒否はstore.rsの既存Windows identity検査を共有する。

容量のために別のpath判定を作らず、`CheckedExternalDestination` の検査済み親identityを保持したまま空きを読む次の小口をstore.rsへ追加する。

```rust
pub(crate) struct NewExternalDirectory<'g> { /* private checked destination */ }
pub(crate) struct CreatedExternalDirectory<'g> {
    /* private: guard borrow, protected roots, original parent observations,
       created output root and created child directory identities + handles */
}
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

planは既存prepare_external_destinationのDirectory分岐を包む。createは同じchecked値を再検査して既存directory作成処理を共有し、**新規作成したrootのidentity/観測handleを取得・保持し、親の観測chainを再検査してから**CreatedExternalDirectoryを返す。PathBufだけを返して観測状態を失わない。元の親/root/子directoryのhandleとidentityは出力終了まで所有する。作成・観測の不一致はErrであり、同じpathを再解決して別directoryを作成結果へ採用しない。available_bytesはidentity再検査したresolved parentの利用可能bytesをWindowsの容量APIで取得する。取得不能を無限容量とせずErrとする。既存helper/公開APIの動作は変更しない。容量APIは新依存を追加せず既存Windows adapter内の限定FFIで実装する。API不在・非Windowsを成功へ偽装しない。

create_childは、保持済みroot/親/全子identityを再検査し、既に追跡している親の下だけに新規directoryを作って、そのidentity/handleを同じtokenへ追加する。relativeは通常componentだけ、絶対path・親遡及・リンク・未追跡の中間directoryを拒否する。recheckは現在そのpathにあるdirectoryを保持済みidentityと照合する。内容・path文字列・volumeだけの一致では代替できない。with_checked_pathは読取callbackの前後に同じrecheckを行い、後検査失敗なら読取結果を採用しない。V3/AssetStoreのpath読取にはこのwrapperを使い、元tokenを作り直さない。

file用既存helperは既存leafの置換を許すので、E用wrapperは**新規leaf限定**にする。呼出しはCreatedExternalDirectoryと追跡済み親内のrelative leafに束縛し、任意のroot/dest Pathを受け直さない。保持済み観測chainをtemp作成前・最終publish直前・publish後に再検査し、同じ外部path/identity/temp検査を共有する。通常fileが既にある場合も拒否する。tempはcreate_new→write→sync、最終publishはWindowsの置換しないrenameを使い、確認とrenameの間に現れたleafも上書きしない。identity不一致後は追加書込み・rename・path指定のtemp削除も行わず、残存物を保全する。既存atomic_writeのreplace契約を変更せず、必要なprivate publish modeを分ける。既存file・同名hardlink・リンクへ上書きしないことを独立試験する。これは新APIの限定であり、既存v1 exporterの公開挙動変更ではない。

出力見積は教材assetsを(id,kind)、履歴objectをhashで各一意に数え、deck/progress/manifest bytesを加算する。教材と履歴の別directoryに同bytesを置く場合は2file分であり、誤って物理出力を一度に数えない。全加算はchecked。`required_output_bytes`は論理file長合計である。新規leafのみを順次publishするため、書込み中のtempはそのfileの最終bytesと同じ一枠に数え、存在しない旧fileの二重容量を足さない。requiredとavailableを比較し、不足はdirectory作成前拒否、ちょうどは許可する。filesystem metadata/圧縮/予約を正確に予測したとは表示しない。容量が十分でもwrite/sync/renameの実失敗を必ず処理する。元履歴quotaを増減・予約しない。

## 4. 内容固定と出力順

private `ExportPlan` はdeck/progressの固定raw bytes、VのManifestV2、encoded manifest、source root参照、教材/履歴ref列、checked容量だけを持つ。全原音/result payload、復旧mutation、controllerを持たない。sourceのRootRef/omissionsを後から更新しない。

作成後はexport coordinatorがExportPlanとは別に `CreatedExternalDirectory<'g>` を所有し、すべての子作成・file書込・読戻し・内容検証・marker公開・最終再読が終わるまで保持する。pathだけへ変換してtokenを捨てる接合は禁止する。

1. external guard→strict pending/source ancestry→latest rootの捕捉と全closure検証→candidate差替え/serialize→教材assets inventory/全参照検査→recovery要約→manifest codec/全サイズ/容量見積、を完了する。v1のAssetStore::inventoryはdetached originalを含むので保持する。V3の参照列挙を共有し、candidateが参照する全assetのmanifest包含を確認する。この段階の拒否はdest未作成である。
2. 新規宛先plan/空き確認→createでCreatedExternalDirectoryを得る→必要なassets、audio-history、そのassetsを**同tokenのcreate_childで順に新規作成・観測登録**する。空historyに不要なdirectoryは作らない。リンクを辿るcreate_dir_allは追加しない。失敗時の出力directoryは自動削除しない。
3. 教材assetは1fileずつAssetStore::readでhash/length/形式検証し、そのbytesを新規file helperへ渡す。履歴objectはReadSessionの既存bytes検査を再利用するcrate-private `read_backup_object(source: &Path, reference: &BlobRef) -> Result<Vec<u8>, HistoryError>` をaudio_history/backup.rsへ追加し、個別12MiB上限・祖先安全・hash/lengthを通す。originalもこの段階では検証済みclosureのrefだけをコピーする。異なるfileをまとめて保持しない。
4. destへ書いた各fileを保持tokenのwith_checked_path内で同じAssetStore/履歴readerにより再読・照合してbufferを捨てる。元sourceを読み直して異なるbytesを送らず、読んだ検証済みbufferをコピーする。deck/progressも同tokenに束縛して固定raw bytesから新規publishし再読する。ref列のhash順と固定kind順によりcopy順を決定的にする。元objectをrename/moveしない。
5. **manifestがまだ無い状態で**、保持tokenのwith_checked_path内からdest内容をV3と同じ全検証bodyへ渡す。V3内部を `pub(super) fn verify_v2_content(path: &Path, manifest: &ManifestV2) -> Result<VerifiedV2Content, String>` に小さく共有し、公開verify_v2は従来どおり先にmarkerを読む。VerifiedV2ContentはprivateなV3のtyped deck/progress/historyをまとめた中間値である。Eはtokenの後検査も成功した値だけを確認後にdropする。marker不在を公開verify_v2で受理する例外を作らない。
6. コピーしたProgress/root/closureとmanifestが一致し、教材参照・全版/trash・omissions構造も健全であることを確認する。sourceのstrict pendingと最新root==捕捉rootを再確認し、保持tokenによる元親/root/全子directoryのidentity一致とmarker不存在を確認する。内容が一致する別通常directoryも拒否する。元rootが変わったら再baseせず未完了で停止する。candidate非履歴は固定snapshotなので元disk非履歴の再採用をしない。
7. 同tokenに束縛した `learning-backup.json` を最後に新規atomic publishする。markerの実rawをwith_checked_path内で安全・上限付き再読し、encoded manifestとexact一致、最後の保持identity再検査も成功してからReportを返す。file helperの返却Ok/Errだけで決めない。公開後にcopy/cleanup/元host保存をしない。

V3のhelper抽出はV3完了差分と照合して最小化する。V3本体を先回りして編集・別実装しない。rawfileの再読はV3のsafe bounded readerを共用する。宛先検証から返却後まで第三者が変更しない保証はなく、後日のrestoreはVの全検証を再実施する。

この是正は、観測済みdirectoryが後続境界で通常directoryへ差し替わったことを検出し、別物への継続書込みを拒否する範囲である。全process攻撃の排除、任意の並行変更を防ぐ排他、返却後の不変性まで保証を拡張しない。観測handleを保持するだけでpath再検査を省略しない。

## 5. メモリと障害の境界

限度付きserializerは上限に達した時点でwriteを拒否し、巨大なVecを生成してから長さだけを調べる実装にしない。candidateを保存正本へ適用せず、一時cloneはroot差替えとserialize後にdropする。clone前の候補serializeサイズも上限付き計数で検査できるが、それを保存値の最終検査の代用にしない。全metadataの型・rawの同時複製を避け、deck/progressの出力bufferはpublish後のhash/length照合に必要な値だけ残して解放する。

copy中のpayloadは最大1 object（既存12MiB cap）を基本とし、readback検証時も元bufferを解放してから読む。closureはrefsのみ、recoveryは1件ずつ分類する。全backupをVecへ読み込む、全reportをcollectする、V3結果と旧typed snapshotを重ねて保持する処理をしない。RSSの固定数値を未実測で保証しない。node/metadata上限に比例するメモリは残るため、最大root/manifestと複数大objectでピークを実測する。

| 障害点 | 結果 |
| --- | --- |
| snapshot/closure/manifest/path/容量の事前拒否 | 元hostとdest双方のledger不変、dest未作成 |
| directory/copy/metadata/pre-marker検証失敗 | 元host不変、manifestなしの未完了dir。copy済みfile/tempを保持し、自動消去・同dirへのmerge再試行をしない |
| 作成後の元親/root/子directoryのidentity不一致 | 差替え検出後の追加書込み・marker公開・cleanupを拒否。移動された元出力と差替え先の双方を保持し、同pathの内容一致でも再採用しない |
| marker publishのErrだが実markerが予定exact bytes | pre-marker検証済み内容、保持tokenの元identity一致、安全な再読が確認できれば成功。差替え先に同bytesがあっても成功にしない |
| markerが無いことを安全に確認 | 未完了Err。復元はmarker不在で拒否する |
| markerが第三bytes/読取不能/identity不明 | 出力結果不明としてErr。markerを削除・上書きせず「markerがない」とは言わない。後でverify_v2が成功するかを別確認する |

出力失敗は元hostのwrite-blockを新規設定/解除しない。元hostには変更を行っていないためである。既存write-block下でも健全な保存済みsnapshotを外部退避できる。pending/closure破損まで無視できるわけではない。現在の同期exportに新たな利用者取消しUIを作らない。強制終了がmarker前なら未完了、marker後はV再読で確認する。worker化/取消tokenはI6/Cへ残し、現在のguardは!Sendなので保持したまま別threadへ送らない。

## 6. 小単位・独立試験

| 単位 | 所有候補（各最大5本以内） | 必須証拠 |
| --- | --- | --- |
| E-R recovery読取抽出 | audio_history/store.rs（本体と独立作者の専用cfg(test)を逐次所有、1本） | 既存recoverとの7状態/12診断同値、33件以上・破損/不正名・列挙不足、Complete/Partial、request/payload非出力、expected head/pending、write-block下読取、全ledger不変、既存custom head/32件契約回帰 |
| E-D 外部I/O/容量 | store.rs（本体と独立作者の専用cfg(test)を逐次所有、1本） | root/alias/既存dest・link/hardlink・侵入leaf拒否、capacity不足/取得不能/checked overflow、identity変更、実write/sync/rename失敗、新規のみの原子publish、旧公開file置換契約不変、guard競合/再入/poison |
| E-S snapshot・copy・公開 | backup/export_v2.rs、backup.rsのmodule/re-export、backup/v2.rsの内容検証共有、audio_history/backup.rsのbounded object読取、tests/audio_history_export_v2.rs（5） | 下記E01–E08、V1–3/旧v1/closure/guard関連回帰。必要な6本目は親/plannerへ戻す |

E-RとE-DはE設計Pre後、E-SはV3/E-R/E-D Post後に逐次所有する。module共用箇所・Vの固定対象は同時編集しない。V3の共有body抽出が大きくなる場合はE-Sから別単位へ切り出す。

- E01：candidate stale/future rootを置換しlatest disk rootだけ出力。未保存の日本語draft/設定/教材はcandidateのまま。disk leafなし/unknown/pendingを区別。
- E02：全版/previous/trash/共有原音/失敗/不明/Running/Sendingの手製closure往復。source/各dest bytesの独立ledger、engine/POST 0。出力をV公開verify_v2で検証する。
- E03：v1のhistory付きcandidate/disk拒否が残る。v2は別入口で成功し、v1 wire1の既存oracleは変更しない。
- E04：NotObserved runtime、recovery各状態/33件超/Partial/診断保持と上限拒否。資格情報sentinel・mutation/request/payloadがmanifestに無い。
- E05：欠損/破損・source変更・dest事前混入・最終検査直前のobject/metadata差替えはmarker公開0。manifestが最後で、成功時のmarker bytesが予定値と一致。追加の独立fixtureでは、copy後に作成rootを別名へ移動し、同pathへ必要内容が完全一致・既存sentinelあり・markerなしの別通常directoryを置く。内容検証前とmarker直前の各境界で追加書込み/marker公開を拒否し、差替え操作直後のledgerを基準に元出力・差替え先双方のbytesを保全する。assets、audio-history、audio-history/assetsの各子directory差替え、作成後の追加child/file書込前、読戻し中の差替えも同じoracleで検査する。junctionだけの試験を通常directory差替えの代用にしない。
- E06：各copy/再読/metadata/markerの前後fault、実I/O拒否、marker atomic後Err、第三marker/読取不能を注入。source ledger常時不変、未完了/不明/完了の区別、既存dirへの再試行拒否。
- E07：容量/metadata/node数の境界、distinct hash/別directory重複計上、copyでpayloadを一件ずつ保持。最大fixtureの実測値と未計測範囲を記録。
- E08：external guardとnormal/history/material writerの非重複、同thread再入、write-blockでもexport成功後にnormal saveは依然拒否。隔離子processを使いreset APIを追加しない。

fault seamはprivate callback/既存cfg(test)観測の方式であり、公開fault APIを増やさない。実在target/caseを作成後に固定してfocused test→独立runner/Postへ進む。Windows全target test/release build等の既定gateは維持する。E成功はR/Pの復元完了・I6/Cの実観測/停止・AH-AC16全体の完了ではない。

親へのhandoffは本書の独立Pre、V3完成bodyとの照合、plannerによるE-R/D/Sの限定所有確定である。未決はWindows容量/no-replace publish helperの実装APIと実測、I6/C接合である。前者は既存adapter内の内部実装判断であり、新依存・権限・品質gate変更が必要なら親へ返す。文書段階ではruntime動作、電源断耐性、native UIを検証していない。
