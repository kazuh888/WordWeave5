# I3-V 限定接合メモ

2026-12-13。designer指定 `gpt-6-astra/high`。所有は本書だけである。[再開計画](save-resume-plan.md) のV2可視性/V3 seamを、固定済み [V設計](design-i3-verify.md) §2/4–6、[E設計](design-i3-export.md) §4へ接合する。API/interface Skillを適用する。既存設計・期待値・V1作成中stubを変更しない。実行試験は行っていない。実行metadata・usage counterは未取得である。

## 1. V2からV3への可視性

plannerの3file割当どおり、audio_history.rsへ以下だけを追加する。

```rust
pub(crate) use backup::{verify_backup_history, VerifiedHistorySnapshot};
```

audio_history/backup.rsの型/入口はV設計どおりpub(crate)、fields/constructorはprivateとし、getterは次で固定する。

```rust
impl VerifiedHistorySnapshot {
    pub(crate) fn reference(&self) -> Option<&RootRef>;
    pub(crate) fn document(&self) -> Option<&HistoryRoot>;
    pub(crate) fn closure(&self) -> &VerifiedClosure;
}
```

V3は `crate::audio_history::{verify_backup_history, VerifiedHistorySnapshot}` から参照する。private moduleの公開やintegration test向けpub化は不要である。Uの公開re-exportとI7の変更は維持する。V2専用cfg(test)は定義module内で検証し、V3のcrate内利用のコンパイルを接合証拠にする。

## 2. V3の同期差替えseamとE共有body

以下をすべてsrc/backup/v2.rsに置く。新trait/global hook/test専用validatorは作らない。

```rust
pub fn verify_v2(path: PathBuf) -> Result<VerifiedBackupV2, String>;
fn verify_v2_with_observer<F>(
    path: PathBuf, before_recheck: F,
) -> Result<VerifiedBackupV2, String>
where F: FnOnce(&Path);

pub(super) struct VerifiedV2Content { /* private verified typed content */ }
pub(super) fn verify_v2_content(
    path: &Path, manifest: &ManifestV2,
) -> Result<VerifiedV2Content, String>;
fn verify_v2_content_with_recheck<F>(
    path: &Path, manifest: &ManifestV2, before_metadata_recheck: F,
) -> Result<VerifiedV2Content, String>
where F: FnOnce() -> Result<(), String>;
```

呼出し順を次に固定する。

1. 公開verify_v2は `verify_v2_with_observer(path, |_| {})` に委譲する。
2. with_observerはmanifestを安全・上限付きで読み、exact rawを保持して既存codecで検証する。次にwith_recheckへ同じmanifestを渡す。
3. with_recheckが唯一の内容検証bodyである。deck/progress raw捕捉→hash/strict decode→全教材assetと包含→全history closure/集合一致まで既存順序で検査する。raw捕捉値は最後の照合まで保持する。
4. 全検査成功後、**最初の最終raw再読の直前に一度だけ**before_metadata_recheckを呼ぶ。with_observerが渡すclosureは、まず `before_recheck(path)`、続いてmanifestの安全・上限付き再読と元rawのexact照合を行う。
5. callback成功後、同じbodyがdeck→progressの安全・上限付き再読と捕捉rawのexact照合を実施し、成功時だけVerifiedV2Contentを返す。V3外側がopaque VerifiedBackupV2を構築する。再読不能・差替えはErrであり、再decodeした新snapshotへ切替えない。
6. E用verify_v2_contentは `verify_v2_content_with_recheck(path, manifest, || Ok(()))` に委譲する。Eには完成markerがまだないためmanifestの再読を行わないが、metadata再読・全内容検証を省略しない。E callerのCreatedExternalDirectory::with_checked_pathが、この呼出し前後とmarker公開を元identityへ束縛する。公開verify_v2のmarker必須条件は維持する。

既存V3の最終raw再読をこのbodyへ配置するのであり、同じdeck/progressを外側でもさらに再読する必要はない。callbackに検証済み値の差替え権限を与えない。productionは試験observerを必ずno-opとし、private genericを本体と試験で共有する。

**V3作者の先行範囲。** v2.rs末尾の独立 `#[cfg(test)] mod verification_snapshot_tests` からwith_observerを直接呼べる。manifest/deck/progressをそれぞれ変える3caseと無差替え正例を分ける。各fixtureは最初の全内容検証を通る手製bundle、observer内で対象rawを同期変更し、直後の全ledgerを保存する。戻りがErrであること、observer実行がちょうど1回であること、戻り後ledgerが注入直後と同じであることを検査する。意味的に同じJSONへの空白変更もexact比較の正例となる。metadataの新しいhashをmanifestへ追従更新して旧snapshot照合を回避しない。

fixture準備失敗/observer未到達を拒否成功と数えない。初期破損の別caseではobserver0回が期待である。実装者がAPI/seamの最小接合を用意するまでは未コンパイル/未実行であり、行動REDではない。thread/sleepや公開fault口は不要である。seam内の注入自身の書込みをvalidatorの副作用と混同しない。

## 3. V1のJSON表現：名前付きobjectと文字列

V設計§2の「必須field」「固定snake_case文字列」はJSON wireの形も含む。ManifestV2やHistorySection等のstructを位置配列で渡すこと、RecoveryCoverage等を `{"complete":null}` のようなunit-enum objectで渡すことはこの契約に含まれない。serde派生が別表現を受理する場合でもcodecは拒否する。これは未知field拒否と同じ境界の具体化であり、新しい利用者動作ではない。ただし、既存Preが派生serdeだけを前提としていた範囲は独立再確認を要する。

最小対処はv2.rs内のprivate object-only/string-only deserialize wrapperである。DTOのfield型・公開codec署名・encode wireは変更しない。

- 最上位decodeは `ObjectOnly<ManifestV2>` をrawから直接deserializeし、内部値へ戻す。ObjectOnlyは `deserialize_map` のvisitorでvisit_mapだけを実装し、MapAccessDeserializerへ委譲する。Valueへのparse/再serializeを挟まず、元の重複fieldはderiveのmap処理で拒否する。
- ネストしたstructはfieldのdeserialize_withで同じmap-only helperを使用する。配列fieldは各要素をObjectOnlyで読む小さなseq visitorを使う。対象はassetsのManifestAssetRef、history、omissions、runtime/recovery observation、RecoveryNotice、history.objectsのBlobRefである。history.rootはnullまたはObjectOnly<RootRef>だけを読む専用helperとし、deserialize_withにより欠落拒否も維持する。RootRefの透明表現を位置配列の抜け道にしない。
- unit-enumは最初にStringとして読み、既存enum decoderへ渡すstring-only helperを使う。対象はAssetKind、RecoveryCoverage、RecoveryNoticeState、RecoveryDiagnosticCode（diagnostics配列の各要素）である。runtime/recoveryのstatusはinternally tagged object内の必須文字列であり、両NotObservedは空struct variantを維持する。ID/hashは既存の文字列型検証を維持する。
- encodeはtyped値から既定の名前付きobject/文字列を出す。内部testsが構造上decode可能な不正DTOを直接作る既存seamは、codecのsemantic validateを検査するために維持する。直接serde decodeを新たな外部読取APIにはしない。

作者は既存期待値を変えず、最上位/各nested struct/BlobRef/RootRefの位置配列、各unit-enumのobject表現、正規形の往復、既存の重複field拒否を追加rawケースで固定する。位置配列のfixtureは正規field順・正規値で構成し、別のsemanticエラーを拒否根拠にしない。V1のstub作成中に本体/既存cfg(test)を変更せず、親が独立Preと所有返却後に追加作者→実装へ渡す。共有DTO crateや旧v1 codecを厳格化する変更は含めない。

## 4. 次のgate

可視性補足はplanner指定の再確認、V3 body配置/observerとV1表現制限は独立設計Preの限定再確認を受ける。モデル/所有上限/既存期待値/品質gateは変更しない。V1の実serde受理挙動・V3同期差替えは本担当で未実行であり、作者の独立raw試験と後続runnerの証拠で確定する。
