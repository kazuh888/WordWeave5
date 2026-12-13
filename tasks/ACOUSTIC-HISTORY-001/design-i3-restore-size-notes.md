# I3-P-M：完成R3とのサイズ確認接合

2026-12-14。planner指定 designer `gpt-6-astra/high`、API/interface Skill適用。親からR3最終Post・所有返却・HEAD `0654d56` を受領した。[P設計§2](design-i3-restore-prepare.md) と [I3-P限定計画](save-resume-plan.md) の補足だけである。AH-AC15/16の保存前サイズ・CASを対象とし、新外部契約を追加しない。所有は本書のみ。本体・試験・他文書の変更、実行、git書込は行っていない。usage counterは未取得である。

## 1. 実体照合と限定署名

完成R3には `RestoreBase::recheck_before_publication(Limits)`、`serialize_restore_progress(&Progress,u64)`、借用 `RestoreTransactionRef`、`encode_restore_pending_ref` がある。構造検査は `validate_restore_authority_ref` 前半、全closure/union検査は同後半にある。P-Mはこの境界で分ける。既存P設計の `RestoreMetadataStamp` / `RestoreMetadataSizes`、crate入口、borrowだけの `deck_text()` の署名を維持する。追加所有は不要で、本体は `src/commit/history_restore.rs` と `src/commit.rs` の再公開だけ、独立作者は前者末尾の専用cfg(test)である。

```rust
// history_restore.rs private。crate入口はDEFAULT_LIMITSで必ずこの本体へ委譲。
fn check_history_restore_sizes_with_limits(
    base: &RestoreBase<'_, '_>, deck: &str, candidate: &Progress,
    incoming: Option<&RootRef>, limits: Limits,
) -> Result<RestoreMetadataSizes, String>;

// 既存authority前半を抽出。返値は旧Progressの元wire版（不在はNone）。
fn validate_restore_metadata_ref(
    transaction: RestoreTransactionRef<'_>, proof: &RestoreProof,
) -> Result<Option<u32>, HistoryError>;

// 既存compact formatterを共有。返値は実際に受理したUTF-8 byte数。
fn write_restore_pending_ref<W: io::Write>(
    writer: &mut W, transaction: RestoreTransactionRef<'_>,
    proof: &RestoreProof, limits: Limits,
) -> Result<u64, String>;
```

`Limits` は既存privateのまま。作者は同moduleの小cap入口と既存capture/saveのprivate seamを使う。外部試験用writer・任意path・可変製品上限は公開しない。`RestoreBase` のprivate fields、thread-bound、Storage/guard borrowの寿命は不変であり、sizes/stampからbaseや保存権限を作れない。

## 2. 読取順・候補の許可範囲

サイズ入口は (1) `base.recheck_before_publication(limits)`、(2) 既存 `serialize_restore_progress(candidate, limits.progress)`、(3) baseの旧exact文字列と新deck/生成progressを借用するtransaction、およびbase.root/incoming/candidate.audio_historyをそのまま持つproof、(4) `check_transaction_limits`、(5) metadata共有検査、(6) shared formatterをcounting出力、(7) stamp/結果、の順とする。guard失効・pending有・旧bytesの変化/読取失敗はErrである。書込・M退避・復旧・engine・送信を呼ばない。同期処理であり、guard/tokenを非同期待機へ移さない。

metadata共有検査は現authorityと同じ順で新deckをparseし、新progressを `decode_progress_for_material` で読み、元wire=2を要求する。旧progressは同decoderで元wireとrootを取り、旧root=proof.base、新root=proof.nextを検査し、base/incoming/nextの各 `RootRef::validate` を行う。serializerのversion検査だけでは構造検査にならないため、このdecoderを省かない。authority本体は共有検査後、既存の全closure検証と正確なunion照合へ進む。既存R1の純粋encoderへdeck/Progressの構造検査を新たに課さない。

候補は **version=2、既存strict Progress読取を通る構造、audio_historyはNoneまたは値が妥当なRootRef** である。incomingもNoneまたは値が妥当なRootRefでよい。未stageのincoming/next、baseと異なるnextでもサイズ確認は可能であり、これらのobjectをtargetで読まない。None/Someの組合せからunionの正当性を推定せず、incoming=Noneならnext=base等の保存条件もこのサイズ関数の証明対象にしない。sourceの真偽・union/closure・上書き可否はP-H/P-Aと最終R3 saveの責任である。captureが元rootを検証した事実を、サイズ確認時点の再検証へ読み替えない。save/replayのauthority検査・early-trial拒否・M/intent/復旧順は維持する。

## 3. bytes・上限・メモリ

`write_restore_pending_ref` は既存のraw transaction上限と各RootRef値検査を保ち、同じ `RestoreEnvelopeRef` を `serde_json::to_writer` へ一度渡す。内部のbounded counting adapterはchecked加算で `limits.intent` を超えるchunkを下流へ渡す前に拒否し、成功時だけbyte数を増やす。Vec encoder側は既存 `LimitedWriter` のfallible reserveを保ってこのformatterを呼び、計数側は `io::sink()` を渡す。`encode_restore_pending(&Intent,&RestoreProof,Limits)` と既存 `encode_restore_pending_ref` の署名・出力順・compact bytesは不変である。escape量の別式、`Value` 経由の並べ替え、350MB envelopeの計数用Vecを追加しない。

ProgressはR3既存のbounded `serde_json::to_writer_pretty` から得た **同じString** を構造検査・stamp・envelope計数に使う。旧Stringはborrowし複製しない。新Progressの一時String、decoderの一時構造、TSV parse分は既存上限内で必要になり、「定数メモリ」とは主張しない。stampは既存 `assets::sha256` → `Sha256::parse` とexact UTF-8長で作り、失敗はString Errへ返す。旧deck不在はNone、存在する空deckはSome(hash(empty),0)として区別する。旧progressの空文字はcapture/decoderで不正となる。

上限は旧新deck 64,000,000、旧新progress 100,000,000、escaped intent 350,000,000 bytesのまま。ちょうどを許可する。`migration_upper_bytes` は共有metadata検査が返す旧wire=1なら旧exact progress長、それ以外/不在なら0であり、退避先を調べず安全側上限とする。sizes成功後もR3は保存直前のCAS/authorityを行い、sizes自体をintent発行許可に使わない。

## 4. 独立Pre・作者へのoracle

- 正当な未stage incoming/nextのサイズ確認成功とtree不変を確認し、同入力のR3 saveはMissingObject/union不一致等で副作用前に拒否することを分ける。履歴不在・保持・incoming採用・mergeの実保存可能fixtureは別に用意する。
- 既存R3 private save seamとAfterMaterialIntent faultで **実際に発行されたpending** を残し、その長さ・decodeした4metadataのexact bytesから独立算出したstampをsizesと比較する。formatter同士だけの比較にしない。R1/R2/R3既存oracleは変更しない。
- 小capを個別に変え、旧新各raw fieldとescaped全体のちょうど/1超を検査する。他capは十分大きくして対象まで到達させる。日本語・quote・backslash・改行・制御文字を含め、raw内でもescaped超過を拒否する。Vecとcountの上限意味も一致させる。
- valid base取得後の旧deck/progress変更、pending出現、guard失効、version!=2、不正Progress構造、不正RootRefをそれぞれ拒否する。元bytes・ledger・pending・M退避・guard状態は呼出し前後で不変とする（既存の失効状態を解除しない）。
- 旧wire1/2/不在のmigration上限、Noneと空旧deck、`deck_text()`のborrow、サイズ確認だけでは書込権限が生じないことを確認する。実行時間/allocator全量の保証はこの小cap試験から推定しない。

結論は2fileのP-Mで接合可能である。上記private抽出と候補許可範囲を限定Preへ渡し、合格後に独立作者→実装者へ逐次移譲する。P-I/H/V/A・C/I6の残余gateを解除するものではない。
