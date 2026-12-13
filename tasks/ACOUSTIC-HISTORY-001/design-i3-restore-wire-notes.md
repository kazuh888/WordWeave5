# I3-R1：encoder署名とwire境界の補足

2026-12-13。designer指定 `gpt-6-astra/high`。API/interface Skillを適用する。[R設計](design-i3-restore-intent.md) §3/4/7と[限定計画](save-resume-plan.md) R1–3を現commit.rs、U/V2、practice-historyのRootRefへ照合した。所有は本書だけ、実装/試験実行なし。実行metadata/usage counterは未取得である。

R1の `src/commit/history_restore.rs` に次の定義を補足する。IntentとLimitsは親commit.rsの既存private型を `super` から使う。公開型へ移さず、既存field/serde/DEFAULT_LIMITSを変更しない。

```rust
pub(super) struct RestoreProof {
    base: Option<RootRef>,
    incoming: Option<RootRef>,
    next: Option<RootRef>,
}
fn encode_restore_pending(
    transaction: &Intent, proof: &RestoreProof, limits: Limits,
) -> Result<Vec<u8>, String>;

// 既定DecodedPendingの借用getterを具体化する。
impl DecodedPending {
    pub(super) fn transaction(&self) -> &Intent;
    pub(super) fn restore_proof(&self) -> Option<&RestoreProof>;
}
```

RestoreProofのfieldはmodule内privateであり、専用strict DTOの検査後に構築する。これは参照3個を保持するデータであり、write権限・利用者承認・保存済みclosureの証明ではない。Deserializeを直接deriveして新wire decoderに代用しない。親はgetter経由でtransaction/proofを借用し、既定validate_restore_authorityへ渡せる。子cfg(test)はprivate encoderを直接呼べるため、試験公開口・追加re-exportは不要である。

encoderは旧新deck各 `limits.deck`、旧新Progress各 `limits.progress` をUTF-8実byte長で検査し、proofのSomeをRootRef::validateで確認する。その後、version=2/kind=history_restoreを固定したprivate借用Serialize DTOから**compact JSON**を限度付きwriterへ直接出力する。transactionのStringやRootRefをcloneせず、元文字列の空白・改行・旧wire1を変更しない。top/transaction/historyの全fieldを出し、Noneもnullとして必ず出す。参照payloadは含めない。

writerは各writeの受入前にchecked加算し、`limits.intent` を超えるchunkをVecへ追加しない。capはbrace/key/quote/null/UTF-8/escapeを含む**最終envelope全体**に掛け、ちょうどを許可する。入力長の単純合計・serialize後だけの判定・途中切詰め成功は不可である。上限/overflow/serialization失敗はStringのErrとし、途中Vecは返さない。encoderはfilesystem・guard・M退避・publishを呼ばず、どのErrでもledger不変である。error文言自体を新しい外部契約にはしない。

責務は以下に限る。型が構築できたことやencode/decode成功をauthority成功へ読み替えない。

| 境界 | 担当 |
| --- | --- |
| R1 decode_pending | rawの旧/専用dispatch、新専用の必須key・名前付きobject・duplicate/unknown/mixed/trailing拒否、RootRefの構造と値の検査。filesystemを読まない。Limits引数は追加しない |
| R1 encode_restore_pending | 上記のfield長とescaped全体上限、参照値、正規の新envelope出力。new deckの意味・old/new Progressの根一致・unionを保証しない |
| R1 validate_restore_authority | 既定署名のまま、new deckのparse、旧新Progressのstrict decode/new wire2、base/next一致、実ローカルbase/incoming/next全closureとU再計算。型だけのproofを権限にしない。ノード/役割別capとretained total=u64::MAXを維持 |
| R2 replay | 現行read_recovery_bytesの `limits.intent` でrawを読む。decode後、借用Intentの旧新各fieldへ現行limits.deck/progressを適用してから、Materialは旧root同一検査、専用はauthority検証へ進む。M/archive/effect前に完了する。decode単独を容量検査にしない |
| R3 発行 | candidate/deck・authority・各field検査とencoder成功をM/pending前に完了する。既定DEFAULT_LIMITS=64,000,000/100,000,000/350,000,000。small Limitsは同bodyの独立試験用であり本番上限を変更しない |

RootRef現物はserde-transparentなBlobRefで、BlobRefのdeny_unknown_fieldsだけでは位置配列を排除できない。またSha256のDeserializeとRootRef::newは値validateの代用ではない。専用DTOではSomeのRootRefを `{ "sha256": string, "bytes": u64整数 }` のobjectだけとして読む。内側の必須/重複/未知keyも検査し、RootRef::validateの小文字64桁hash・1..=8MiBを通す。base/incoming/nextのnullは許可するが欠落は拒否する。shared RootRef DTOや旧Intentの受理範囲を変更しない。

独立作者は手製rawでRootRef/transaction/history/envelopeの配列表現・欠落・重複・未知fieldを拒否し、RootRef値不正も確認する。escaped上限は同じIntent/proofへのencoder直呼出しで、引用符・backslash・改行/control・日本語を含む手計数可能なfixtureを使い、実出力長ちょうど成功/1小さいcapでErr、旧新各field長の境界を別に検査する。成功bytesは独立raw期待値とdecode結果で確認し、encoder出力だけから期待値を作らない。encoderへの入力borrowとsource ledgerの不変も確認する。

旧無印object/4要素位置配列は従来Intent decoderへ渡す。予約keyを含むobjectは専用strictへ固定し、失敗後の旧fallbackをしない。旧readerによる新envelope拒否、Materialのroot変更拒否、early-trialの専用kind拒否は既定どおりである。R1はwire/authorityまで、R2の共通replay接合・early-trial経路、R3のtoken/CAS/publishへ先行実装しない。所有はR1の新module＋commit.rs module宣言の2fileを維持する。本補足は作者に必要な署名確定であり、独立Pre/実装着手承認を代替しない。
