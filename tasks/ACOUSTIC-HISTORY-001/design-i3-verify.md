# I3-V：v2 wire と読み取り検証

2026-12-13。指定 designer=`gpt-6-astra/high`、[planner割当](save-resume-plan.md) I3-V に従う。[design-i3.md](design-i3.md) は SHA-256 `9E678B401EC3C2A3F7335324B88FC870B46ED02BD7AB7B6421AEFD8A4011D1DD` のまま固定する。本書だけを所有し、U/I7・コード・テストを変更しない。API/interface Skill の読了済み指示を適用する。UI変更はなく、表示の既定要件は原設計§8を維持する。

入力は承認済み [spec.md](spec.md) AH-AC16、[design-i0.md](design-i0.md) §5、[design.md](design.md) §9、現 backup/closure/recovery 実装である。完成境界は V の内部契約を独立Preへ渡すこと。U単独PASSをVの承認に読み替えない。実行metadata・usage開始/終了counterは未取得である。

## 1. 確定する範囲

Vは外部backupを読んで形式・全参照を検証するだけである。writer、Storage作成、lock取得、移行、mkdir、publish、intent、削除、engine/通信、現在Progressの採用は行わない。拒否・成功の両方で source/既存host の file/dir ledger は不変である。OSのアクセス時刻変更はこの保証に含めない。

原設計の「prepareでv1/v2 dispatch」は最終接合の契約である。**V先行時は別 `verify_v2` 入口に限定する。** 現 `Prepared::restore` は通常material保存を使うため、そこへv2を渡すと取込historyを失う。R/P完成までは `prepare`/`Prepared::restore` はv1専用を維持し、v2を拒否する。既存 `export` と history付きcandidate/diskのv1 export拒否もそのままである。Eに別 `export_v2` を追加し、R/Pで初めて prepare のdispatchと専用restoreを接続する。単なる `Manifest.version != 1` 条件の緩和をしない。

## 2. v2 manifest wire

新 `src/backup/v2.rs` が wire・純codecを所有する。以下の型は `Serialize/Deserialize`、struct/内部tag enumは `deny_unknown_fields`、enum文字列は `snake_case`。型名・module配置は内部であり、以下のfield名と意味を固定する。

純codecは `pub(super) fn decode_v2_manifest(bytes: &[u8]) -> Result<ManifestV2, String>` と `pub(super) fn encode_v2_manifest(manifest: &ManifestV2) -> Result<Vec<u8>, String>` である。双方が同じprivate構造validateを呼び、encodeはpretty JSON生成後にも実bytes上限を検査する。ManifestV2とそのfieldsはbackup親moduleまでの可視性に限定する。公開omissions値型はClone/Debug/PartialEq/Eqも持つ。codec成功はfilesystem検証・復元権限を意味しない。

```rust
struct ManifestV2 {
    version: u32,                 // 必ず2
    deck_sha256: Sha256,
    progress_sha256: Sha256,
    assets: Vec<ManifestAssetRef>,
    history: HistorySection,
    omissions: BackupOmissions,
}
struct ManifestAssetRef { id: String, kind: AssetKind, bytes: u64 }
struct HistorySection {
    root: Option<RootRef>,        // 必須field、Noneだけnull
    objects: Vec<BlobRef>,
}
pub struct BackupOmissions {
    pub runtime: RuntimeObservation,
    pub recovery: RecoveryObservation,
}
// 各enumは #[serde(tag="status", rename_all="snake_case")]
pub enum RuntimeObservation {
    NotObserved {},
    Observed {
        unsaved_originals: u64,
        unsaved_results: u64,
        active_analysis: u64,
        active_advice: u64,
    },
}
pub enum RecoveryObservation {
    NotObserved {},
    Observed {
        coverage: RecoveryCoverage,
        items: Vec<RecoveryNotice>,
        diagnostics: Vec<RecoveryDiagnosticCode>,
    },
}
pub enum RecoveryCoverage { Complete, Partial }
pub struct RecoveryNotice {
    pub operation: OperationId,
    pub state: RecoveryNoticeState,
}
```

全fieldは必須、`serde(default)`は使用しない。Optionのfield欠落を受理しないため root に既存RecoveryIntentと同じ `deserialize_with="Option::deserialize"` を使う。NotObservedに件数/items等を付けた形は拒否する。`Observed` の0は実観測された0だけである。数値は非負整数u64であり小数・負値・overflowを拒否する。4件数は別カテゴリであり、合計を「異なる試行数」と表示しない。

V1 Pre P2への限定修正：両NotObservedはunit variantではなく、必ず上記の**空struct variant**とする。親から受領した独立レビューではserde 1.0.229のinternally tagged unit variantが余分fieldを読み捨てるため、enumのdeny_unknown_fieldsだけでは拒否契約を満たさなかった。正規wireは両方とも `{"status":"not_observed"}` であり、空struct化によってwireを変更しない。作者はRuntime/Recoveryそれぞれで、(1)正規raw→値→encode→decodeの往復、(2)件数/items/任意の余分fieldの拒否、(3)同値・異値の重複statusと重複した余分fieldの拒否を、手書きrawを使い独立に固定する。Value経由で重複を消さない。Observed側の既存必須/余分/重複field検査も維持する。

RecoveryNoticeStateは既存RecoveryStateの7値と一対一の wire enumである：`already_committed, original_missing, association_ready, payload_missing, published_uncommitted, conflict, damaged`。元enumへserdeを追加しない。RecoveryDiagnosticCodeは現HistoryErrorKindの12値と一対一の固定enumである：`invalid_document, unsupported_version, missing_object, damaged_object, relationship_mismatch, limit_exceeded, unsafe_path, io, conflict, busy, pending_material, quota_exceeded`。未知variantを自由文字列へ落とさない。診断の順序・重複は元列挙のまま保持する。OSエラー文、path、参照本文、Qwen raw応答等をfieldへ入れない。

itemsはOperationId昇順・重複なし、各IDをvalidateする。items/diagnosticsは各100,000件以下で、manifest全体の8,000,000 bytesをさらに満たす。Completeは「全候補名の列挙が終わり、基底rootの変化もなかった」という観測範囲を示す。各候補が健全・未保存・復元可能であるという意味ではない。Completeにも個別診断を保持できる。Partialは列挙上限/中断/ページ未取得/基底変化等によって全範囲を観測できていない。NotObservedは列挙そのものをしていない。AlreadyCommittedは後片付け待ちの診断であり、その試行を「backup未収録」と数えない。

**運ばないもの**：recovery request hash、mutation_json、planned_root/objects、payload refs、原音/report bytes、resume token、path、資格情報、任意自由文。OperationId＋stateは表示用記録であり、受信hostのrecovery APIへ投入しない。未知状態を未実行へ変換せず、保存済みRunning/Sendingの本体はclosure内に元bytesで残す。

**codec検査**：先にraw長を検査し、元rawへ直接 `serde_json::from_slice::<ManifestV2>` を行う。Valueへのparse→再serializeは重複fieldを隠すので行わない。manifestの構造field重複、unknown field/version、trailing JSONを拒否する。Sha256/RootRef/BlobRefのserdeは構造decodeだけなので各validateを別途呼ぶ。history.objectsはhash昇順・重複なし（同hash異lengthも拒否）、100,000件以下、Noneなら空、Someならroot自身を含む。root以外の全参照の意味的閉包一致はV3が検証する。

ManifestAssetRefは既存AssetRefと同じ3fieldに限定する専用wireである。AssetRef自体はunknown fieldを拒否しないためそのままwireに使わない。変換後に既存AssetRef::validateを再利用する。assetsは100,000件以下、(id,kind)重複を同bytesでも拒否し、同idでもkindが違う既存ファイルは区別する。配列順は要求せずexport側で安定整列する。既存v1 codec/意味をこの新規厳密性で変更しない。

## 3. omissionsの観測境界

Vは外部作成者が記録した診断を構造検査して保持する。実際に当時何件あったかを受信時に証明できるわけではなく、現在hostの状態として表示しない。history.root=Noneでrecovery候補やunsaved_originals>0があっても矛盾ではない。omissionsからroot/trial/resultを生成しない。

現 `HistoryWriter::recover` は32件/ページ、diagnostics、next_afterを返す。1ページのnext_after=Noneだけでroot変更やdiagnosticを無視して完全性を断定しない。Eの収集adapterは既存read-only分類本体を共有し、external export exclusion下の固定rootへ全ページを束縛する。偽Storage/再openやmutable writer生成のための迂回を使わない。全ページ・entry上限・診断・head再確認を扱えない時はPartial/NotObservedを使う。この収集helperの正確な抽出はE所有の設計であり、Vの読取/純codecに不要である。

I6の揮発controllerが未実装ならRuntimeObservation::NotObservedしか作れない。「処理中0、未保存0」と仮定しない。wire codec、V3の検証、合成fixtureのObservedは内部で先行可能である。実製品の全未収録範囲表示と停止確認はI6/C未完了として残す。新しい自動取消し・破棄・原音/report持運びの保証は追加しない。

## 4. 検証済みsnapshotの最小共有

`src/audio_history/closure.rs` の既存verify loopを一つに保ち、次を追加する。

```rust
pub(super) fn verify_snapshot(
    reader: &HistoryReader<'_>, root: &RootRef,
) -> Result<(HistoryRoot, VerifiedClosure), HistoryError>;
```

1つのReadSessionでroot→trial→previous→全run/result/reflection/原音を読み、末尾で同じroot文書とclosureを返す。既存 `verify` はこの関数を呼びtupleのclosureだけを返す互換wrapperとする。新しいvalidator/別traversalを作らず、hash・長さ・各cap・node/total budget・関係検査・非再帰previous traversalを維持する。I7が先にclosureを変更した場合は最新の共通bodyへ接合し、既存変更を戻さない。

Uの `audio_history/backup.rs` に次のcrate-private入口だけを追加する。

```rust
pub(crate) struct VerifiedHistorySnapshot { /* private fields */ }
pub(crate) fn verify_backup_history(
    source: &Path, root: Option<&RootRef>, limits: HistoryLimits,
) -> Result<VerifiedHistorySnapshot, HistoryError>;
// getters: reference()->Option<&RootRef>, document()->Option<&HistoryRoot>,
//          closure()->&VerifiedClosure
```

内部fieldsはreference/document/closureである。Noneは空snapshot、SomeはHistoryReader::for_root＋verify_snapshotからのみ生成する。SnapshotにDeserialize・公開field・writer権限を与えない。Noneでsource directoryが不存在でもこのhelper単体は空を返し得るが、V3は先にbackupルートとmanifestを必ず検証する。limitsは既存HistoryReaderの検査を通す。V3はmax_nodes=100,000、max_total_bytes=検査済みmanifest objectsのchecked bytes合計（空は1）を渡す。個別object capと件数capは維持し、一度に全payloadを保持しない。既存HistoryReader::for_rootは2GiBより大きい読取budgetを許す。2GiB quotaを既存backupの読取上限へ転用せず、適用先quotaはPが別に判定する。test-only縮小limitは境界試験に用いる。

## 5. V3のopaque読取API

```rust
pub fn verify_v2(path: PathBuf) -> Result<VerifiedBackupV2, String>;
pub struct VerifiedBackupV2 { /* private fields, Deserialize/restoreなし */ }
impl VerifiedBackupV2 {
    pub fn deck(&self) -> &[Entry];
    pub fn progress(&self) -> &Progress;
    pub fn history_root(&self) -> Option<&RootRef>;
    pub fn history_closure(&self) -> &VerifiedClosure;
    pub fn omissions(&self) -> &BackupOmissions;
    pub fn media_count(&self) -> usize;
}
```

`backup.rs`から上記をre-exportする。型本体はbackup/v2.rsに置く。privateにsource path、manifest/deck/progressのexact bytesまたは後続再照合用digest、typed deck/progress、検証済みhistory、assets、omissionsを保持する。公開getterからfieldを変更できない。後続Pは再検証を必須とし、過去のVerifiedを書込能力と解釈しない。

検証順は以下である。

1. sourceの絶対path祖先→root→manifest leafのdirectory/file型、symlink/reparseを検査しbounded readする。source不存在・manifestなし・open/read中の消失・不明状態は拒否し、作成しない。安全検査は新v2限定のprivate helperに集約する。`AssetStore::read`はrootより上の祖先を検査しないため、それだけで安全としない。
2. §2 codec→固定名custom.tsv/progress.jsonの安全検査と64,000,000/100,000,000 bytes bounded read→exact hash一致→既存model::parse_deckと `store::decode_progress_for_material` でstrict版dispatch/validateを共有する。v2 manifestはProgress **wire2** を要求する。runtime正規化後のversionだけでwire1を通さない。progress.audio_historyとmanifest rootのOption完全一致を要求する。
3. 宣言assetsをAssetStore::readで全検証する。全教材attachment参照がmanifest.assetsへ同id/kind/bytesで含まれることも検査する。現在のverify_referencesは「ファイルが読めるか」だけでmanifest包含を保証しないため、backup.rsの同じ参照列挙をprivate helperへ抽出して既存関数とv2検査が共有する。参照外だが宣言されたdetached originalsは許可する。復元対象でない未宣言の余分なdirectory/fileを読み込まない。
4. §4のsnapshotを得て、history.objectsと実closure.objectsのhash/length集合・昇順列を完全照合する。不足・余剰・重複・同hash異lengthは拒否する。plain JSONの整合だけでは成功しない。trash/全版/原音を含む実closure bytesを検証する。
5. manifest/deck/progressのrawを同じ安全/上限検査で再読し、捕捉値と完全一致を確認して返す。変化は拒否する。外部writerを排他していないため返却後も不変とは主張せず、P/Eで使用直前再検証する。

この入口はexportを呼ばない、sourceへapp.lockを作らない、HistoryWriter/recover/resume/commitを呼ばない。既存String error境界へ固定分類の文言を返し、untrusted JSON/原音/助言全文を埋込まない。公開error文の細部を新契約にせず、private testsは段階と既存HistoryErrorKindを検査できるseamを使う。

## 6. 小単位・試験handoff

| 単位 | 本体/独立作者の所有（最大5本以内） | 独立oracle |
| --- | --- | --- |
| V1 pure wire | src/backup/v2.rs、src/backup.rsのmodule宣言（2本、作者はv2.rs専用cfg(test)を先に所有） | 手書きrawの必須/null/unknown/duplicate field、版、各enum、uint境界、ID/hash/参照cap、sort/重複、8MB/件数境界、NotObserved≠Observed0、両NotObserved空structの正規往復・余分/重複field拒否、payload/path/secret等の未知field拒否 |
| V2 closure snapshot | src/audio_history/closure.rs、src/audio_history/backup.rs、同2本の独立専用cfg(test)（2本） | 手製全版/trash/共有原音/失敗/不明closure、返るrootと既存verifyの一致、previous/result欠損/関係不正/hash/bytes/cap、None/厳密limit、成功/拒否ledger不変。U/I7後に逐次所有 |
| V3 v2検証入口 | src/backup/v2.rs、src/backup.rs、tests/audio_history_backup_v2.rs（3本） | 最小空/全版bundle、manifest/Progress root違い、wire1混入、assets未宣言参照・detached正例、closure不足/余剰、本文改変・未知版、source root/祖先/leaf reparse/型不正・実read拒否、各上限、途中snapshot変更、engine/通信0、source/host ledger不変 |

V1はcontroller/U/I7を待たず内部実装可能、V2はU/I7の共有file所有返却後、V3はV1/V2後である。V1/V2のcrate-private署名は本体file内の専用testで検証し、作者→実装者を逐次移譲する。testのためだけの公開書込口/新traitは作らない。V3のpublic入口を使うintegration testは独立した一時root・手書きmanifest/bytesを使用する。export実装をfixture/oracleにしない。新API不在compile失敗を行動REDにせず、最小stub後の実在case失敗を固定する。

必須回帰は既存 tests/audio_history_backup.rs と backup.rs のv1 export/prepare/restore、closure既存test、U/I7の変更影響分である。v1拒否期待値をv2成功へ置換しない。private codec testsは `cargo test --locked --lib backup::v2::`、新integrationは `cargo test --locked --test audio_history_backup_v2` をtarget/case実在後に固定する。format/diffを実施し、既定全体gateは維持する。

未決はEの収集snapshot/readonly recovery helperとexport_v2実装、R/Pの専用restore、I6/Cの実観測/停止/UIである。Vのwire・検証本体に残る外部仕様判断はない。V成功からAH-AC16全体や復元可能な製品提供を主張しない。本書は文書検査のみでありruntime未実行、親へ独立Preとplannerの限定所有確定を引き継ぐ。
