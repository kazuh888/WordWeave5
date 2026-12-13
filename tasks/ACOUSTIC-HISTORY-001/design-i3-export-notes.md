# I3-E-S 読取入口の配置補足

2026-12-13。designer指定 `gpt-6-astra/high`。所有は本書だけであり、[E設計](design-i3-export.md) の読取契約とE01–08を変えず、[再開計画](save-resume-plan.md) E-Sの6file問題を解消する。API/interface Skillを適用する。V3基準は `f7efe4e`、今回読取時のHEADは `8e9d6d4a7c84335efe66e4399683082af451b5c1` である。本体・テスト・既存文書は変更していない。実行試験なし、実行metadata/usage counterは未取得である。

**案Aを採用する。** `src/audio_history.rs` のHistoryReader実装直後に、当初どおりのcrate限定free functionを直接置く。private backup moduleからの追加re-exportは不要となる。案Bは既存snapshot/union型へ単一object読取という別責務を付けるため採らない。

```rust
pub(crate) fn read_backup_object(
    source: &std::path::Path, reference: &BlobRef,
) -> Result<Vec<u8>, HistoryError>;
```

sourceはhostまたはbackupのrootであり、audio-history/assetsそのものではない。処理は次の共有呼出しだけとする。

1. `HistoryReader::for_root(source, HistoryLimits { max_nodes: 1, max_total_bytes: closure::DOCUMENT_CAP })` を生成する。Storageを取得・作成せず、gateも取得しない。
2. `ReadSession::new(&reader).bytes(reference, closure::DOCUMENT_CAP)` を呼び、その結果を返す。DOCUMENT_CAPは既存12MiBである。

これにより既存順序のref/cap検査→source祖先/history/assets/leaf型・link検査→長さ照合→AssetStoreのbounded read・形式/hash/長さ照合とerror変換をそのまま使う。検査を複製・並べ替えない。公開read_originalの6MiB上限を緩和して代用しない。copy前に全closureをV2で検証する前提は別に維持するため、root8MiB/Trial256KiB/原音6MiB/report2MiB等の役割別検査も失われない。単一objectが読めることをclosure完了・保存権限と解釈しない。

E-Sの所有は以下の**計5file**へ差し替える。旧候補のaudio_history/backup.rsを追加で編集しない。

| 本体/作者 | 限定所有 |
| --- | --- |
| 本体 | `src/backup/export_v2.rs`：既定export coordinator |
| 本体 | `src/backup.rs`：既定module/re-export |
| 本体 | `src/backup/v2.rs`：共有内容検証の利用、`read_v2_file`/`recheck_v2_file`だけの必要なpub(super)化 |
| 本体 | `src/audio_history.rs`：上記read_backup_objectだけ |
| 独立作者 | `tests/audio_history_export_v2.rs`：既定E01–08。必要な単一object helper直接試験はaudio_history.rsの専用cfg(test)を逐次所有 |

V3の `verify_v2_content` は既にpub(super)であり本体再抽出は不要である。metadata読取は同じsafe bounded readerを共有し、既存deck/progress/manifest上限とexact再読を維持する。最大metadata上限を超える値を新callerから渡さない。marker必須の公開verify_v2、shared observer、内容検証body、AssetRef::filenameの既存pub(crate)可視性は変更しない。

宛先読戻しは引き続きCreatedExternalDirectory::with_checked_pathへ束縛する。source/targetのobject読取をこのhelperへ接合しても、元directory identity保持・差替え拒否・marker最後・書込結果不明判定を省略しない。E-Rのsrc/audio_history/store.rs内分類共有、E-Dのsrc/store.rs、U/V2/I7の既存公開APIとprivate field、E01–08・既定gateは無変更である。

親/plannerがこの所有差替えを確定し、限定Preで配置・可視性・12MiB単一object委譲を確認した後にE-Sへ渡す。E-Rは別fileであり、この配置訂正による新たな阻止はない。

## E-R：列挙失敗と終了時変化の決定的seam

`src/audio_history/store.rs` 内だけに次のprivate free functionを置き、既定associated入口 `HistoryWriter::recovery_for_export` は **必ず** `recovery::operations` と `|_| {}` を渡す。同じ実処理を共有し、公開recover・既存上限・recovery.rsを変更しない。

```rust
fn recovery_for_export_with<O, F>(
    storage: &Storage, expected: Option<&RootRef>,
    guard: &ExternalExportGuard, enumerate: O, before_final_check: F,
) -> Result<RecoveryExportSnapshot, HistoryError>
where
    O: FnOnce(&Storage)
        -> Result<(Vec<OperationId>, Vec<HistoryError>), HistoryError>,
    F: FnOnce(&Storage);
```

挿入位置は、開始時の実path/pending/head/closure検査後にenumerateを1回、得たIDの実intent読取・共通分類後にbefore_final_checkを1回、続いて終了時の実strict pending確認→実head再読/expected一致である。enumerateがErrでもPartial候補を作ってからbefore_final_checkと終了時実検査へ進む。入口検査が失敗した場合は双方0回である。最終読取/比較やclassificationの返却値を注入で置換しない。FnOnce callbackのfixture書込み失敗は試験失敗であり、期待する拒否へ数えない。

現operationsは途中失敗時にprefixを返さない。したがって列挙Errのoracleは `complete=false, records=[], diagnostics=[元error]` である。終了検査も通ればこのPartialを返す。既知IDを推測して補わず、空recordsを全件0と扱わない。列挙Okの個別diagnosticsはCompleteと両立し、個別intent/classify失敗の既存Conflict/Damagedと区別する。

独立作者は同file専用cfg(test)で以下を固定する。

- 実小fixture＋実列挙の正例と、enumerateがIo/LimitExceededを返す各例。呼出し1回、Partial値、元error保持、終了observer1回、全ledger不変を確認する。これはoperationsのエラー返却を消費する境界の試験であり、実OSが何件目で列挙失敗したか、100,001fileの実上限到達、実権限拒否を観測した証拠ではない。
- 無注入の終了正例、before_final_checkで別の健全rootを指すProgressへ同期変更する例、pendingを同期作成する例を分ける。head変更はConflict、pending出現はPendingMaterialを返す。列挙Ok/Errの両経路で終了検査が実行され、Partialが最終不整合を隠さないことを確認する。
- hook内で注入直後ledgerを捕捉し、返却後と一致させる。注入自身の変更をread-only処理の副作用に数えず、修復・rollback・write-block変更0を確認する。新thread/sleep/権限操作・大規模実fileは不要である。

7状態は既存共通分類を実intent/receipt fixtureで検証し、このenumerate seamから捏造しない。12診断種別を単一のIo等へ丸めない。全12kindの透過性を合成Errで検査する場合も、型の保持試験と実列挙での到達可能性は別記する。公開recoverの32件ページや元の失敗時状態をこのE-R seamへ接ぎ替えない。通常経路の実列挙呼出しと共通bodyは差分レビューで確認する。追加所有はなく、seamの限定Preと作者→最小接合→独立REDを経て実装へ渡す。
