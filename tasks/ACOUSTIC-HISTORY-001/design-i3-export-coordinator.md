# I3-E-S：coordinatorの限定試験接合

2026-12-13。designer指定 `gpt-6-astra/high`。承認済みAH-AC16、[E設計](design-i3-export.md) E01–08、[配置追補](design-i3-export-notes.md)、[E-D詳細](design-i3-export-directory.md) に従う。API/interface Skillを適用し、所有は本書だけである。E-Rは独立検証前、E-Dは設計Pre済・本体前なので、両者の完成を前提としない。V3現物のpub(super) verify_v2_content、厳格manifest codec、private bounded metadata readerを照合した。本体/試験は未変更・未実行、runtime metadata/usage counterは未取得である。

## 1. 所有と最小入口

以下はすべて `src/backup/export_v2.rs` のprivateである。末尾に専用 `#[cfg(test)] mod coordinator_tests` を置き、独立作者が本体作者と逐次所有する。既定E-Sの5file内であり、integration testは公開入口のE01–04・正常往復を保つ。E-R/Dのprivate observerを公開/re-exportしない。

```rust
fn export_v2_with<R, C, M, O>(
    storage: &Storage, dest: &Path, deck: &[Entry], candidate: &Progress,
    map_recovery: R, map_capacity: C, map_marker_success: M, observe: &mut O,
) -> Result<ExportV2Report, String>
where
    R: FnOnce(RecoveryObservation) -> RecoveryObservation,
    C: FnOnce(u64) -> Result<u64, String>,
    M: FnOnce(()) -> Result<(), String>,
    O: for<'a> FnMut(ExportEvent<'a>) -> Result<(), String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExportPhase {
    GuardHeld, SnapshotReady, DirectoryCreated,
    BeforeChild, AfterChild, BeforeSourceRead, AfterSourceRead,
    BeforeFilePublish, AfterFilePublish, BeforeReadback, AfterReadback,
    BeforeFinalValidation, AfterMarkerPublish,
}
enum ExportEvent<'a> {
    Checkpoint { phase: ExportPhase, relative: Option<&'a Path> },
    PayloadHeld { relative: &'a Path, len: usize, capacity: usize },
    PayloadReleased { relative: &'a Path },
}
fn checked_output_bytes(lengths: impl IntoIterator<Item = u64>) -> Result<u64, String>;
fn publish_marker_with<M>(
    output: &CreatedExternalDirectory<'_>, bytes: &[u8], map_success: M,
) -> Result<(), String>
where M: FnOnce(()) -> Result<(), String>;
```

公開export_v2は `map_recovery=|value| value`、`map_capacity=Ok`、`map_marker_success=Ok`、no-op observerを渡すだけである。guard取得・source検査・serialize・closure検証・E-D書込み・V3検証・最終照合は同じbodyを通る。eventはpath/長さだけを借用し、bytes・token・guard・writerを外へ渡さない。source/destは試験closureが自分の隔離fixtureから捕捉する。公開constructor・任意snapshot/容量を指定する製品APIは追加しない。

Rは実 `HistoryWriter::recovery_for_export` の成功値を既定の7状態/12診断でRecoveryObservationへ写像した**後**に一度だけ呼ぶ。実E-Rの開始/終了head/pending検査を飛ばさない。結果は通常どおりVのmanifest構造・件数・byte上限検査へ流す。実E-RがErrならRは0回で拒否する。合成Partialはcoordinatorの転送・公開・再読の試験であり、実operationsの列挙失敗の証拠はE-Rに残す。

Cも実 `NewExternalDirectory::available_bytes` 成功値の**後**に一度だけ呼ぶ。実E-Dのpath/identity/容量照会は常に行う。Cの0/小値/Errはcoordinatorの不足・取得失敗分岐を決定的に検査するためであり、OSの実空き不足/照会失敗を観測したとは記録しない。実照会ErrならCは0回で拒否する。requiredのchecked加算が成功してから比較し、required > availableまたはErrはcreate前拒否、等値は許可する。create時のE-D再検査を省略しない。

publish_marker_withは同file内のprivate呼出し境界である。本体は実 `write_new_external_file_under_guard(output, Path::new("learning-backup.json"), bytes)` を必ず一度呼び、そのResultへ `.and_then(map_success)` を適用して返す。実処理をclosureへ置換しない。実Okの後だけMが一度呼ばれ、実ErrはMを呼ばず元Errを保持するため、実Err→Okの注入はできない。通常のM=OkはResultの恒等変換となる。coordinatorはこのhelperの**返却Resultをそのまま保存**し、呼出し末尾の `?` やErr時returnを置かず、AfterMarkerPublishと実照合へ合流する。helper内の実呼出し→and_then→返却も一つの明示した経路としてレビューする。

## 2. eventと事後照合の順序

1. external guard取得→GuardHeld→実strict pending/source/head/closure確認→実E-R/写像/R→固定候補の限度付きserialize・教材inventory・manifest/必要容量計算→SnapshotReadyとする。SnapshotReady後にsource headを再照合してから宛先plan/実容量/C/createへ進む。事前Errではdest未作成である。
2. create成功後DirectoryCreatedを通知する。子はBeforeChild→実create_child→AfterChild→実token.recheckとする。callback Errでも既に取得したtokenの後検査を実施してから停止する。
3. 1 fileごとにBeforeSourceRead→実上限/形式/hash読取→PayloadHeld→AfterSourceRead→BeforeFilePublish→実E-D新規publish→AfterFilePublishとする。metadataもBefore/AfterFilePublishで識別できるrelativeを渡す。observerが成功してもE-Dの検査を代替しない。実処理のErrとobserver Errは保存し、token後検査を実行してから拒否する。途中Errでも所有済みpayloadを実際にdropしてPayloadReleasedを通知してから停止し、後続file/markerへ進まない。panic/強制終了時のevent完全性は保証しない。
4. 成功したcopy bufferを実際にdropしてPayloadReleasedを通知する。その後 `output.with_checked_path` 内でBeforeReadback→実bounded再読/照合→AfterReadbackを実行する。read/observerがErrでもwith_checked_pathの後検査へ必ず進む。再読bufferも実所有期間だけPayloadHeld/Releasedで通知する。これによりread中の通常directory差替えも元tokenで拒否する。
5. 全file後、**BeforeFinalValidationを最後の公開前observer** とする。その後、元token.with_checked_path内でV3の実verify_v2_content→source strict pending/head==捕捉root→元token再検査→marker不存在確認を通し、検証結果をdropしてmarkerを実publishする。この検証とmarker syscallの間に試験用mutation callbackを増やさない。file内容破損はこのeventより前のfixture変更で検査する。E-D内の最終identity検査/no-replaceは維持する。
6. 実marker公開→Mによる結果変換→publish_marker_with返却Resultの保存と進み、**Ok/ErrいずれでもAfterMarkerPublishを一度呼び、callback Errでも実marker照合を行う**。元token.with_checked_pathでmarkerのsymlink_metadataを調べ、通常fileならV3 safe bounded readerで予定bytesとexact比較する。安全なNotFoundだけを「未完了」、第三bytes/通常file以外/読取不能/identity不明は「結果不明」とする。NotFound時も全親のtoken後検査が必要である。実markerがexactで元identityも一致すればhelper/observer Errがあっても既定契約どおり成功となる。最終照合の後にmutation observerを置かない。

Before系callbackのErrは通常処理の失敗であり、成功Reportへ読み替えない。例外は、effectが生じ得るmarker publish以後の照合である。callback自身のfixture操作が失敗した場合は試験を失敗させ、想定拒否へ数えない。source/destへの注入直後ledgerを基準として、その後のcoordinatorによる追加変更/cleanupの有無を比較する。

## 3. 独立oracleと観測限界

| AC/E | 専用cfg(test)の決定的fixtureとoracle |
| --- | --- |
| E04 Partial | 実E-R成功後のRでObserved/Partial・空items・各診断を合成。Reportと実marker、公開verify_v2再読が同値、runtimeはNotObserved。Complete/個別診断を混同しない。実列挙の不足・7状態の分類正しさはE-Rの独立証拠と分ける |
| E05 | DirectoryCreated、BeforeChild/BeforeFilePublish、BeforeReadback/AfterReadback、BeforeFinalValidationで元root/各子をrenameし、同内容＋sentinel＋markerなしの別通常dirを同pathへ配置する。注入後は追加write/marker/cleanup0、両者のbytes保全。BeforeFinalValidationでobject/metadata破損、sourceの健全別root/pendingを注入し、marker公開0を確認する |
| E06 helper結果Err | Mで実公開成功を確認して一度だけErrを返し、observerはOkとする。呼出し順を「実marker存在・公開verify_v2成功→MのErr→AfterMarkerPublish到達1回→coordinatorのexact照合成功/Report Ok」として独立確認する。source ledger不変、最終marker bytes一致も確認する。このoracleはpublish_marker_with呼出しへの誤った `?` / Err早期returnで失敗する。実E-Dのsyscall Errを発生させたという証拠ではない |
| E06 observer単独Err・他障害 | 上記とは別fixtureでM=Ok、AfterMarkerPublishだけErr→exact再読で成功とする。各pre-marker eventのErr、実既存leaf侵入によるE-D拒否、copy済みdirへの再試行拒否も維持する。AfterMarkerPublishでmarker除去→安全な不存在で未完了Err、第三bytes/directory化→結果不明Err、root差替え→結果不明Errを検査する。markerを削除/上書きして修復しない。observer単独Errをhelper結果Errの証拠へ代用しない |
| E07 容量/上限 | Cで不足/等値/Err、checked_output_bytesへ空列・u64::MAX・[u64::MAX,1]を直接与える。small fixtureで同一ref重複排除と別directoryの同bytes二重計上を実output_bytes/全file長合計で確認する。manifest/node上限は実codec/closureの固定値を通し、budget注入で検査を緩和しない |
| E07 memory | 複数大objectでPayloadHeld/Releasedのlive個数がcopy/re読を跨いで最大1、順序/byte長/capacityを観測。全payloadをcollectしていないことを所有scopeのレビューと併せて確認する。これはcoordinatorが所有するpayload Vecだけの証拠である |
| E08 | GuardHeldで同threadの実acquire_progress_write/acquire_external_exportがReentrantとなることを確認し、同じguard保持が最終照合まで続くことをレビューする。既存の隔離process方式でblock設定→export成功→通常save依然WriteBlocked、poison→export拒否を検査する。reset APIは追加しない |

同processのwriter非重複の基礎はE-Dの実common gate試験と接合する。E-Sで複数threadの順序を観測する場合はchannel/barrierと取得/解放eventを使い、sleepや「短時間受信なし」をmutex競合の証明にしない。実normal/history/material writerがgateを通る既存証拠と、coordinatorが全区間guardを保持する証拠を区別して報告する。

Payload eventはV3内部のtyped/raw、AssetStore内部、一時clone、allocator/RSSを測定しない。V3/各readerが一時的に持つbufferも含むprocessピークは最大metadata/closureと複数大objectの別実測で報告し、未計測なら未計測とする。event数から固定RSS上限・メモリ削減を推定しない。serializerのbyte上限は別のbounded writer試験であり、Payload eventの代用にしない。

## 4. V3との接合・未確定

V3現物のencode_v2_manifestはvalidate→to_vec_pretty→長さ検査である。E-Sは同じpretty serializerを**割当てない限度付きcounting writerへ先に通し**、8,000,000 bytes以内と確認後に既存encoderを呼ぶ。固定manifestを途中変更しない。これにより巨大Vec生成後だけの拒否を避け、V1のwire/validatorを変更しない。deck/Progressも既定の64,000,000/100,000,000上限をallocation前・途中で守り、u64加算overflowとUTF-8 byte数を専用private helperで検査する。

既定配置どおりread_v2_file/recheck_v2_fileの必要なpub(super)化、audio_history.rsのread_backup_objectを使う。verify_v2_contentは既にpub(super)であり再抽出不要である。V3のprivate observerを追加公開せず、V3自身の検証途中差替えは既存独立試験に任せる。marker absentの判定だけは上記のtoken＋symlink_metadataで行い、String errorの文面からNotFoundを推測しない。

E-R/D本体完成後に、型/可視性、with_checked_pathのErr時後検査、marker Err後に同tokenで照合できること、capacity helperの実挙動を照合する。差異があれば作者着手前に戻す。今回のprivate関数/専用cfg(test)以外のAPI・所有追加は不要という設計案であり、既定5file・検証基準の変更権限は含まない。独立Pre→E-R/D Post後の照合→独立作者へ渡す。本書だけでE-S実装や試験着手を承認したことにはならない。
