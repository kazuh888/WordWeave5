# I3-R：履歴union専用intentと復旧

2026-12-13。planner指定designer=`gpt-6-astra/high`。基準は `4c9265919bff17935d153cb45be3663af9d6fc54`、U/V1/V2の独立Post完了を親から受領した。所有は本書だけである。AGENTS、開発体制、API/interface Skillの既読指示を適用する。実行metadata・usage開始/終了counterは未取得である。

入力は [再開計画](save-resume-plan.md) I3、[I3設計](design-i3.md) §5–7、[I2設計](design-i2.md) §5、[V設計](design-i3-verify.md) §4と[接合メモ](design-i3-verify-notes.md)、承認済み [spec.md](spec.md) AH-AC15/16である。これはRの準備設計であり、V3完了前の実装許可ではない。V3/E/P/UIの未完成APIを参照せず、既存文書・本体・テストを変更しない。

## 1. 責任と既存根拠

Rの責任は、**既にローカルへ不変publishされ全件存在する**base/incoming/nextから許可されたunionだけを検証し、deckとProgressを同じpendingで確定・復旧することである。backup読取、差分確認、容量算出、原音copy、メモリdraft退避、ai_calls最大値、実行controller停止はP/E/Cの責任であり実装しない。R成功をそれらの完了証拠にしない。

現commit.rsは同じProgressWriteGuard、strict read_recovery_bytes、material_metadata_matches、RecoverySnapshot、preserve_v1_before_v2_under_guard、8/12個の既存checkpointと共通write-blockを持つ。旧intentは4fieldの旧新exact文字列を保持し、replay前にold_root==new_rootを要求する。通常save_progressはcandidateのhistoryを最新disk rootへ置換して保存し、保存済みProgressを返す。この発行形・継承・旧wire1 exact replayを維持する。

現Uの `plan_history_union` とV2の `verify_backup_history`/private snapshot gettersはcrate内で利用可能である。純計画/VerifiedSnapshot自体をwrite権限にせず、Rのgate下で実ローカルclosureから再取得する。I1のPublishedHistoryやoperation receiptをrestore権限へ流用しない。

## 2. crate-private入口とtoken

新 `src/commit/history_restore.rs` をprivate submoduleとする。commit.rsから以下の3項目だけをpub(crate) re-exportする。新しい公開書込口はない。

```rust
pub(crate) struct RestoreBase<'s, 'g> {
    // private: storage: &'s Storage, guard: &'g ProgressWriteGuard,
    // old_deck/old_progress: Option<String> (exact), root: Option<RootRef>
}
pub(crate) fn capture_restore_base_under_guard<'s, 'g>(
    storage: &'s Storage, guard: &'g ProgressWriteGuard,
) -> Result<RestoreBase<'s, 'g>, String>;
pub(crate) fn save_history_restore_under_guard(
    base: &RestoreBase<'_, '_>, deck: &str, candidate: &Progress,
    incoming: Option<&RootRef>,
) -> Result<Progress, String>;
impl RestoreBase<'_, '_> {
    pub(crate) fn history_root(&self) -> Option<&RootRef>;
}
```

RestoreBaseにDeserialize、Clone、公開field、任意path/bytes constructorを付けない。tokenはStorageと同じguardのborrowを保持し、別host/別guardへ持ち運べない。captureはensure_writable→strict pending無し→旧deck/progress bounded read/UTF-8確認→旧Progress strict decode→old root全closure検証を行う読み取りだけの処理である。missingは検証済み親配下のleaf欠損だけであり、unknown/corrupt/read errorをNoneへ落とさない。

candidate.audio_historyが予定nextである。重複したnext引数は不要である。saveは候補rootを上書きせず、後述の再計算と完全一致を要求する。非履歴fieldsの編集・mergeもしない。Pが完成candidateを渡す契約であり、その値が正しいUI確認に由来するかをRだけで証明したとはしない。capture後のP stagingが旧metadataを変更した場合もCASで拒否する。

guardはcallerが1回取得し、capture→staging→saveの区間に保持する想定である。R内部で再取得・解除・async送出しない。token/guardは!Sendの既存境界に従う。通常/history/material writerの競合は同じgateで排除し、再入/poison/write-blockは既存拒否を使う。captureはpendingをrecoverしない。既存pendingを見つけたcallerは新restoreを発行せず、既存recover経路へ戻る。

## 3. strict専用wireと旧版dispatch

pending pathは既存 `pending-material-commit.json` のままである。新 wire は次の形に固定する。

```text
{
  "version": 2,
  "kind": "history_restore",
  "transaction": {
    "old_deck": string | null,
    "old_progress": string | null,
    "deck": string,
    "progress": string
  },
  "history": {
    "base": RootRef | null,
    "incoming": RootRef | null,
    "next": RootRef | null
  }
}
```

全field必須、Optionも欠落不可である。新 envelope/transaction/history/RootRefは名前付きobjectだけ、kindは上記文字列だけ、versionは整数2だけである。位置配列、unit-enum object、unknown/duplicate field、未知版/kind、trailing JSON、旧4fieldと新envelopeの混成を拒否する。旧appのIntent readerはトップレベルdeck/progress欠落でこの新形を拒否する。旧readerが無視できるfieldを旧4fieldへ追加した形にはしない。

新専用wireはprivateなstrict DTOから共通 `Intent` と `RestoreProof { base, incoming, next }` へ変換する。Intentの既存Serialize/Deserializeに新fieldを足さず、旧発行bytesを変えない。private dispatch結果は次を使う。

```rust
// history_restore.rs内。pub(super)でcommit親だけへ見せる。
pub(super) enum DecodedPending {
    Material(Intent),
    HistoryRestore { transaction: Intent, proof: RestoreProof },
}
pub(super) fn decode_pending(bytes: &[u8]) -> Result<DecodedPending, String>;
// DecodedPendingのtransaction()/restore_proof()は共有body用の借用getter。
```

decode_pendingはbounded rawのトップレベル形を区別する。objectはkeyをmap visitorで観測し、`version/kind/transaction/history`の**いずれかが存在したら専用候補**とする。厳格decode不合格を旧版へfallbackしない。旧deck/progress等も併存すれば混成拒否である。arrayは次段落の旧Intent decoderだけへ渡し、専用envelope decoderへ渡さない。Valueを経て重複fieldを消さず、rawからdecodeする。キー走査はIgnoredAny等で値を捨て、大きいJSON文字列の別コピーを保持しない。

旧無印は既存4field objectに加え、従来Intent decoderが受理する `[old_deck, old_progress, deck, progress]` の位置配列をそのまま読む。arrayの長さ/各型の検査は従来decoderに委ね、成功した値は必ずMaterial分岐の旧root同一検査へ進める。旧Optionの欠落/null受理と、予約key以外の未知fieldに対する既存readerの扱いも維持する。新wire用strict DTOを旧版に流用して受理範囲を狭めない。新envelopeの位置配列を専用権限として受理することはなく、配列により旧Progress無し→Some、A→None/別Bを許さない。予約keyを含むobjectの専用strict/mixed拒否は引き続き必須である。

early-trialの `check_early_trial_recovery` は同じdispatchを使い、HistoryRestoreをrootが全Noneでも明示拒否する。feature=early-trialの共通recoverおよび新save入口も専用kindを拒否し、公開recoverからpreflightを迂回できないようにする。旧非履歴intentのearly-trial動作は維持する。

## 4. unionの権限検証と上限

共通検証を新module内の `pub(super) fn validate_restore_authority(root: &Path, transaction: &Intent, proof: &RestoreProof) -> Result<(), HistoryError>` に置く。save/replayの両方が使う。

1. 旧Progressは既存decode_progress_for_materialでstrictに読み、存在しない場合だけbase=Noneとする。newは必ずwire2で構造validateを通す。proof.base==旧root、proof.next==新rootのOption完全一致を要求する。
2. base/incoming/nextの全closureを **当該ローカルrootだけ** からV2で検証する。同一RootRefはこの一検証内で再利用可能だが、別時点の検証成功を持ち回らない。各100,000 nodes、root8MiB/Trial256KiB/各既存capを維持し、totalは既存retained読取方針どおりu64::MAXとする。quotaや外部backup pathはここで使わない。
3. Uへbase/incomingの検証済みdocumentを渡す。KeepCurrentなら期待nextはbaseの元参照、UseIncomingならincomingの元参照である。Mergedだけを `serde_json::to_vec` で生成し、既存SHA256/BlobRefによってexact bytesの参照を得る。計算したOptionがproof.nextと完全一致することを要求する。V2による実next hash/length/closure確認と合わせ、自己整合するだけの別nextは拒否する。元rootを正規化再serializeして参照を変えない。
4. 同TrialId内容衝突、receipt衝突、sequence/revision overflow、root上限はUの既存errorを保持する。trash/Running/Sending/失敗/不明も原bytesのままであり、この検証から実行権限を生成しない。

旧新deck各64,000,000、旧新Progress各100,000,000、pending **新envelope全体の実escaped bytesで350,000,000** の上限を維持する。new deckは既存model::parse_deck、旧deckは従来のexact rollback用bytesとして保持する。大きい文字列のescape後上限は必ずmigration/pending前に確認する。限度付きserializerを用い、無制限Vecを作ってから超過判定しない。新proofは参照だけでpayloadをinlineしない。上限ちょうどは許可、1byte超は事前拒否である。

## 5. 発行CASと共有replay

新saveの順序は以下である。

1. token.guard.ensure_writable、strict pending無し、現deck/progressがtoken旧exact bytesであることを検査する。rootが同じでも非履歴bytes差はCAS失敗である。captureし直して黙って続行しない。
2. candidate/deck/union権限/全closure/旧新とescaped envelope上限を検査する。失敗はmetadata/pending/backup/temp不変である。Rは欠けたobjectを再生成しない。
3. 旧wire1なら既存M helperで元exact bytesを退避する。BeforeMaterialIntentを既存faultに渡す。その後pending無し・旧exact不変・ensure_writable・専用権限/closureを再確認する。この時点の拒否は未publishでありnew write-blockにしない。先行した確認済みM退避は残り得る。
4. 専用envelopeをatomic publishする。AfterMaterialIntentはpublishのOk/Errに関係なく既存順序で呼び、そのResultを保持する。実再読がpending exact＋両旧なら発行済み、pending無し＋両旧なら未保存Err/no new block、それ以外/再読不能は共通write-blockである。発行済みの場合はAfter faultのOk/Errを返す前に専用権限/closureも再検証する。ここで不能ならunknown/write-blockである。closure有効でAfter faultだけがErrなら発行済みpendingを残し既知の未完了として止める。
5. 同guardで既存共通recoverを呼ぶ。成功後にpending無し・両metadata new exact・専用権限/next closureを確認し、実new bytesをdecodeしたProgressを返す。missing-pending no-opだけではこのsaveの成功証拠にしない。

共通recoverは `recover_with_io_under_guard` のdecode/履歴権限preflightだけを分岐する。DecodedPendingが保持するIntentへのborrowを、従来のRecoverySnapshotと同一書込loopへ渡す。snapshot.pendingはenvelopeを含む元rawであり、archiveへも再serializeせず同じbytesを移す。restore専用の第二replay loopを作らない。

全事前検査はM/archive作成前に完了する：上限・new deck・旧新Progress・専用union/全closureまたは旧normal root同一性、各現在metadataがold/newのいずれか、pending exact、archive先型/安全性。どれか不合格なら元ledgerを保持し、初回事前拒否だけでprocess write-blockへ昇格させない。既存旧版wire1のreplayはexact文字列のままである。

共通loopの順序はM→deck→Progress→両new確認→pending archive→archive/pending/両new再読である。専用分岐では、BeforeMaterialProgressでpointerを書込む直前、BeforeMaterialFinishでarchive準備に進む直前、AfterMaterialFinishの結果判定前にvalidate_restore_authorityを呼ぶ。ただし、既存 `RecoverySnapshot::checkpoint(...)?` の**後ろにだけ**追加してはならない。checkpointはfault Errで早期returnするためである。

専用分岐のcheckpoint処理は、(1)faultを既定どおり1回呼んでResultを保持、(2)旧新metadata/pending exactを再読、(3)上記指定点**またはfaultがErrの場合**に専用権限/closureを検証、(4)その後で保持faultを反映する順序とする。metadata/pending不明またはclosure不能はunknown/write-blockを優先し、closure有効でfaultだけがErrなら既知の未完了にする。旧normalは元checkpointの意味・順序を維持する。M helperのResultも保持して再読・専用検証を通してからErrを返し、M faultの早期returnから検証を飛ばさない。archive後はAfterMaterialFinishがErrでも同じ成功/不明判定を必ず通す。

同じ原則をreplay事前検査通過後の書込/後処理の異常出口へ適用する。callbackのOk/Errや対象がoldのままであることから既知の未完了を返す前に、専用権限/closureが有効なままであることを確認する。既存metadata/pending再読で既にunknownならそのblock判定を維持する。これによりeffect区間のfaultがobjectを壊してErrを返した場合も、単なる未完了として検査を取りこぼさない。faultの順序・回数は増やさず、旧normalに追加closure再走査を入れない。検証不能時のroot rollback・object修復は行わず、別時点の検証結果を再利用しない。

## 6. 結果不明と再試行

| 観測 | Rの結果 |
| --- | --- |
| 現在metadataが各old/new、pending exact、前提closure有効 | 既知の状態。old/old、new/old、old/new、new/newから同じintentを完了可能。old==newは既存どおりnew優先 |
| 書込callbackがOkでも対象がoldのまま | 未完了Err。pending保持、new blockなし。成功偽装しない |
| 書込callbackがErrでも対象がnew exact | 状態照合を通れば次へ進む。戻り値だけでrollbackしない |
| effect前のCAS不一致/不正wire/union衝突/closure欠損 | 拒否。pendingやobjectを修正せず、別baseへrebaseしない |
| effect後の第三metadata、pending改変/不明消失、再読不能、専用権限/closure不明 | 共通write-block、要回復。許されない欠損を旧Noneとみなさない |
| 両new・pending無し・archive元raw一致・closure有効 | 完了。rename後Err/AfterMaterialFinish faultも実確認が成功なら成功 |
| 両new・pending exact残存、archive無しまたは元raw一致 | 後処理待ちErr。pendingにより他writer拒否を維持。偽pendingを再構成しない |

同じpendingの再起動replayは元base/incoming/nextで再計算し、その時点の新headから再unionしない。archive完了後の同一backup再操作はPが新previewを作る別要求であり、Rが過去archiveを検索して新tokenへ権限を与えることはない。Uにより履歴no-opになっても教材復元は別に実行し得る。新しいrestore receipt/OperationIdをI1 rootへ追加しない。

Rは同期であり、新cancel token、background再試行、engine起動、Qwen/Codex送信を持たない。pending中の他writerは共通guard/pendingで拒否する。ただし実行中workerの停止・古い結果の採用失効は別のcontroller責任である。Rが保存済みRunning/Sendingを読むだけで実際のworkerが停止済みと推測しない。P/Cがその前提を満たすまでUIから接続しない。

## 7. 独立試験seamと段階

新moduleの専用cfg(test)を作者が先行所有する。private入口は以下であり、crate-private wrapperはDEFAULT_LIMITS/NoProgressFaults/atomic_writeを渡す。同じ本体へ委譲し、fixture特判や検証値の差替え口は作らない。

```rust
fn capture_restore_base_with_limits<'s, 'g>(
    storage: &'s Storage, guard: &'g ProgressWriteGuard, limits: Limits,
) -> Result<RestoreBase<'s, 'g>, String>;
fn save_history_restore_with_publisher<P>(
    base: &RestoreBase<'_, '_>, deck: &str, candidate: &Progress,
    incoming: Option<&RootRef>, limits: Limits,
    faults: &dyn ProgressFaults, publish_intent: P,
) -> Result<Progress, String>
where P: FnOnce(&Path, &[u8]) -> Result<(), String>;
```

replayは既存 `recover_with_io_under_guard<W,A>` を新module内testsから使う。WはFnMut(&Path,&[u8])->Result<(),String>、AはFnOnce(&Path,&Path)->io::Result<()>のままであり、実atomic→Err/no-write→Ok/第三bytes、archiveの後Errを注入する。既存ProgressFaults/Checkpointの12 variantを追加・削除しない（通常materialの使用は移行あり12回、なし8回という既存観測を維持する）。公開fault API/global可変hook/reset APIは増やさない。

| 単位案 | 所有候補（最大5file以内） | 独立受入 |
| --- | --- | --- |
| R1 wire/権限検証 | commit/history_restore.rs、commit.rsのmodule宣言（2本、作者は新module専用cfg(test)） | 手製rawのstrict新wire/混成/旧reader拒否、U/V2からの正しい採用・merge/no-op、偽next/receipt/closure・上限。読取ledger不変 |
| R2 shared replay接合 | commit.rs、commit/history_restore.rs、tests/audio_history_restore_intent.rs（3本） | 正常/専用dispatch、4旧新状態、Mと各fault、archive/unknown、early-trial専用拒否、旧normalの根変更禁止と既存oracle維持 |
| R3 token/CAS発行 | commit/history_restore.rs、commit.rsのcrate-private再公開（2本、作者は新module専用cfg(test)） | 同guard/Storage束縛、stale root/非履歴bytes/None、pending競合、発行結果不明、実保存Progress返却、再入/poison/block/並行writer |

この表はplanner精緻化候補でありdispatch承認ではない。R1–3ともV3本体/backup.rs/store.rs/audio_history本体を変更する必要は現時点でない。依存の版照合は固定済みU/V2のpub(crate) APIだけで足りる。新しいhelperが必要になった場合は5fileを増やす前に親へ返す。integration testは公開recoverへ手製pendingを置く試験であり、新saveを公開する理由にしない。

作者の必須ケースは、same-ID内容/receipt衝突で全拒否、base/incoming/nextの全差替え、nextが自己整合していてもunion不一致、trash/全版/共有原音保全、missing旧ProgressからUseIncoming、全None専用、既存None維持、非正規rawのKeepCurrent/UseIncoming保持、Mergedのexact serialize参照、escaped cap境界、旧new wire1のexact replay、早期試用の全None専用拒否である。旧位置配列は正常復旧・archive元raw一致の正例、旧root変更の拒否、型/長さ不正の従来拒否を独立rawで固定する。新envelope位置配列は拒否し、予約keyを含む混成objectも引き続き拒否する。既存期待値を書き換えて互換性喪失を許容しない。

R2のclosure破損注入は、各指定点で **破損後Ok / 同じ破損後Err / 無破損Err / 無破損Ok** を分ける。BeforeMaterialProgress、BeforeMaterialFinish、AfterMaterialFinishに加え、早期returnを起こすAfterDeck等、M失敗、AfterMaterialIntentの発行済み経路、書込/後処理の異常出口を含める。注入到達・faultの呼出回数・実際のobject破損・metadata/pending/archive状態を先に記録し、破損Ok/Errはeffect後unknown＋全writer block、無破損Errは既存未完了またはfinish実確認成功、無破損Okは正常を確認する。検出後の追加metadata/object/pending書込み・rollbackなしと、pointer前・archive前の停止位置を照合する。M内部で検出前に作成した退避や既に実行したarchiveは段階ごとのledger差として保持し、注入時から全file不変とは偽らない。pending第三bytes、migration前後のledger差、archive後Errも別caseとする。

書込/unknown試験は既存隔離子processを使い、real data/credentialsを参照しない。元host全file/dir ledgerと各object exact bytesを固定し、注入自身の変更を保存処理の副作用と区別する。失敗API不在compileを行動REDにせず、作者→最小stub→独立RED→本体→runner/Postを守る。実在target/case固定後に `cargo test --locked --test audio_history_restore_intent` と新module lib test、既存material recovery/save・gate・early-trial回帰を選ぶ。Windows全target/release等の全体gateは維持する。

## 8. 残余とhandoff

独立Preで特に確認する点は新/旧wire dispatchの混成拒否と旧位置配列を含む互換、4state replayの共有、fault Errを早期伝播する前の専用closure再確認、early-trialのpublic recover迂回拒否、内部tokenと公開書込口の分離である。新envelopeの位置配列拒否を旧Intent配列の拒否へ拡張しない。

Rはcallerの利用者差分確認・容量・memory退避・controller停止を証明しない。この接合はP/C未決として残す。E/V3の未完成API、復元UI、電源断耐性、native/実APIは本書の対象外である。親への次handoffは本書の限定設計Preとplannerの段階所有確定であり、設計完成だけでV3後のR着手を承認しない。文書確認だけを行い、runtime試験は未実行である。
