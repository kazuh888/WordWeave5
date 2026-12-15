# ACOUSTIC-HISTORY-001 保存consumer再開計画

2026-12-13。基準HEAD `695ef70ff8b26ce593d83004a5b87c2d6d007324`。親への承認・dispatch用であり、本書から子を起動しない。

## 位置づけと再利用

暫定計画は [implementation.md](implementation.md) の未完了 **I2b-S→I2b-C** をそのまま再開するものとした。既存 [spec.md](spec.md) AH-AC04/08/09/16、[design.md](design.md) §5/9、[design-i2.md](design-i2.md) I2-T02と保存返却契約を照合し、外部仕様の新規執筆は非該当、承認済み仕様・設計を再利用できると精緻化した。既存計画・未完了項目を置換しない。

根拠は基準HEADの5対象fileに旧 `save(&next)` と候補のUI採用が残ること、I2a-N/PとI2b-A/Bの独立Post完了記録、[I2-D2集約確認](early-trial-dependencies.md) である。今回は全保存基盤の再設計を要しない。ただしdesignerが完成したAPIと各consumerの状態遷移をread-onlyで照合し、親がその結果を受領してから作者へ渡す。既存証拠の再利用は今回の新回帰・独立runner/Postを省く意味ではない。

本plannerの所有は本書のみ。開始時に `git status --short` を確認し、既存 `tasks/current.md`、usage文書、PSSA作業群の差分を維持した。`tasks/plan.md`、`tasks/todo.md`、本体、試験、設定、既存計画は変更しない。

## 境界・要件・除外

- 完了境界はS/Cの実保存Progress採用、独立回帰、固定差分の独立runner、保存整合性の独立Post、I2残経路の集約、次のI3設計へのhandoffである。S/C完了をACOUSTIC-HISTORY全体・製品提供完了としない。
- diskの最新履歴rootを返却値からUIへ採用し、変更対象の非履歴fieldを保つ。rootだけの先行read/manual merge、古いsnapshotのdisk書戻しを追加しない。成功表示・dirty解除は保存成功後である。
- 失敗時の設定draft、配色preview、会話削除guard、未保存音声、ink、元媒体を既存契約どおり保持する。媒体の先行不変publish等の許容残存と正本破損を区別し、根拠なく全ledger不変を要求しない。
- PSSA調査、ET3提供作業、I6 worker/通信、画面刷新、原音の完全削除、新依存・manifest変更、権限/OS設定/品質gate変更は対象外。合成・隔離fixtureのみで、実学習データ、実録音、実API送信を使用しない。
- 利用者による自主commit/push承認は親が扱う。本planner/後続子にはgit書込・公開・再委任を渡さない。親モデル/effortを変更しない。

## 正確な割当

親が提供した現行呼出可能一覧で下記exact model/effortが利用可能である。旧I2/I3割当を維持し、モデル名を実測品質の保証には使わない。起動引数へ明示し、返却runtime metadataとは別記録する。未取得を推定せず、役・モデル・skill不在ならblockerとして親へ返す。

| 単位 | designer | implementer | test author | test runner | reviewer | 難易度/危険・理由 |
| --- | --- | --- | --- | --- | --- | --- |
| I2b-S | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` | 中/高。3fileでも最新root・draft・削除guardの整合性が必要。設計/実装/独立oracle/レビューはAstra、固定差分の実施手順はSol |
| I2b-C | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` | 中/高。共有添付経路と未保存音声/inkの損失を防ぐ必要がありSと同じ責任分離を維持 |
| I2閉鎖確認→I3準備 | `gpt-6-astra/high` | `gpt-6-astra/high`（設計確定前は未dispatch） | `gpt-6-astra/high`（同左） | `gpt-6.1-sol/medium`（新差分の実行時） | `gpt-6-astra/high` | 高/最高。backup v2・union root・教材commitは複数file復元と権限の境界。I2集約はread-only reviewer、I3はdesigner先行 |
| I7-core共有純比較 | `gpt-6-astra/high` | `gpt-6.1-sol/high` | `gpt-6.1-sol/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` | 中/高。bounded純粋関数と独立集合oracleは既定Sol/high、条件・確認競合の契約確認と独立レビューはAstra/high。固定差分の実行はSol/medium |
| I7-host薄いadapter | `gpt-6-astra/high` | `gpt-6.1-sol/high` | `gpt-6.1-sol/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` | 中/高。選択済みTrial/Runの投影は限定的であるが、未確定条件の消失とcore判定の複製を防ぐ。coreと同じ責任分離を維持 |

全単位のplanner / external-spec authorは各 `gpt-6-astra/high` 固定。今回のexternal-spec author新規執筆は非該当だが、observableな契約変更が必要なら固定担当へ戻して独立仕様レビューを受ける。I3は既存仕様を再利用し、不足する内部設計だけ追補後にplannerが所有と小単位を確定する。

skillは [開発体制](../../docs/process/development-team.md) の役別指定を全文読了して適用する。designerは `agent-skills:api-and-interface-design`、作者は `agent-skills:test-driven-development` の作者工程、実装/runnerは `wordweave-change` の各工程、reviewerは `agent-skills:code-review-and-quality` と保存整合性の該当skillである。UI担当は必要な `wordweave-egui-ui` を適用するが画面刷新を含めない。通常は補助1役ずつ、fresh context、同fileの本体/cfg(test)を逐次移譲する。

## 作業リストと所有

### S: 設定・配色・会話保存（3file）

依存は既定N/P/A/B・D2完了記録と現行APIの接合確認である。実装所有は `src/app/settings_edit.rs` のsave_settings、`src/app/color_theme.rs` のsave_color_editor、`src/app/conversation_trash.rs` の新規会話/削除復元の4保存箇所だけ。独立作者は同3fileの専用 `cfg(test)`、実装者は本体だけを順番に所有する。

- [x] designerが既存 `Storage::save_progress` の返却採用と既存更新順を照合し、親が設計再利用を確定する。追加公開API/別fileが必要なら本体着手前に限定再割当する。
- [x] 独立作者が4保存箇所それぞれについてdisk root A／stale None・B、非履歴sentinel、再読一致を固定し、保存拒否時のUI未採用・draft/preview/削除guard保持を確認する。新module予定名は各file `i2_history_settings`。compile失敗・0件を行動REDとしない。
- [x] 実装→独立runner→独立Postを通す。受入は「4箇所のdisk/UI rootと非履歴field一致」「失敗時の既存状態保持」「既存設定/配色/会話操作の回帰なし」の3条件である。

### C: chat結果・録音・注釈保存（2file）

依存はSの独立Post/所有返却と媒体export最終Postである。実装所有は `src/app/chat_ui.rs`、`src/app/chat_media.rs` の保存返却値接合だけ。独立作者は同2fileの専用 `cfg(test)`。既存export helper/gate、録音/描画/送信の意味を変更しない。

- [x] designerが実保存の呼出し経路を確定する。現物ではchat_uiの教材削除/復元、chat_mediaの共通添付保存と切離し保存に旧saveが残る。録音・注釈は共通添付経路を経由するため、直接呼出し件数だけを機能網羅とみなさない。
- [x] 独立作者がstale None/Bからのdisk/UI root一致、非履歴変更、保存失敗でpayload/ink/元媒体保持を固定する。予定module名は両file `i2_history_chat`。先行不変assetと保存済み判定を区別する。
- [x] 実装→独立runner→独立Postを通す。受入は「対象全経路の実保存値採用」「未保存内容/媒体の保持」「既存chat/媒体/export回帰なし」の3条件である。

### 閉鎖確認と次工程

- [x] reviewerがS/Cの固定差分とI2-T02全consumerをread-onlyで集約し、旧save後にstale候補を採用する経路の残置がないこと、既存D1/D2閉鎖を破らないことを確認する。親が結果・未検証を現状索引へ記録する。
- [x] 次は既定 **I3 backup v2** のdesignerへhandoffする。`src/backup.rs`、`src/app/backup_ui.rs`、必要な履歴export adapter 1fileが既定候補所有であるが、現段階では本体編集を許可しない。v1現履歴保持、v2全版/trash、履歴unionの同ID一致/衝突拒否、確認前適用/復元から送信0回をAC15–16に照合する。
- [ ] designerは [design-i2.md](design-i2.md) 末尾の未解決事項である、通常 `save_progress` にroot変更権限がないことを前提とした**明示intent/CASによるunion root接合**を確定する。独立設計レビュー後、plannerへ返し、最大5file以内のI3実装/試験単位・実在targetを精緻化する。

以後の主依存順は既存 `I2→I3` と `I4→I5` の完了証拠→C1→I6→I8→I9→C2→I10を維持する。I4/I5は親から実装・限定受入済みと引継ぎ済みであり、初めから再開せず既存証拠と残gateだけを照合する。過去失敗・未測定やET3をS/C成功から閉鎖しない。I7は既定の例外どおりI1/I0のDTO確定後に先行でき、I8でI6と合流する。

### I3-U開始と後続分割の追補（2026-12-13）

親からI2-T02 S/C集約PASS、[design-i3.md](design-i3.md) の完成と**U限定の独立設計Pre PASS**を受領した。設計SHA-256は `9E678B401EC3C2A3F7335324B88FC870B46ED02BD7AB7B6421AEFD8A4011D1DD` と一致した。既存AC15/16を再利用し、新規外部仕様執筆は非該当である。UのPreをV/E/R/P/C全体の設計承認へ読み替えない。以前の「I3設計準備」から次の限定handoffへ進め、S/C・I7の進捗チェックは親の記録を保持する。

**Uの所有を3fileへ確定する。** 実装者は `src/audio_history/backup.rs` のpure unionと `src/audio_history.rs` のmodule/re-exportだけ、独立作者は `tests/audio_history_union.rs` だけを所有する。設計§2の `UnionRoot`、`HistoryUnionPlan`、`plan_history_union` の署名を維持する。manifest/lock/保存DTO、I7比較、既存writer/backup本体は所有外である。受入は (1) None/採用/no-op・Trial/receipt一致と衝突の全体拒否、(2) 既存順と取込順写像・receipt原値保持・決定性、(3) 入力不変・構造/8MiB/overflow検査・I/O/保存権限なし、の3点とし、正確なU01–09 oracleは設計§2を正本にする。

| 単位 | 難易度/危険・選定理由 | designer | implementer | test author | test runner | reviewer |
| --- | --- | --- | --- | --- | --- | --- |
| I3-U | 中/高。純関数だが衝突/receipt/順序を後続復元が信頼するため既定Astraを維持 | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` |
| I3-V | 高/最高。外部wireと全版closureの厳格検証 | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` |
| I3-E | 高/最高。snapshot/宛先保護/外部書込の故障境界 | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` |
| I3-R | 高/最高。専用intent/CASと共通復旧の権限・原子性 | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` |
| I3-P | 高/最高。preview後競合・容量・draft保護と確定結果 | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` |
| I3-C | 高/高。確認/停止/結果表示の接合。I2b-Cとは別単位 | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` |

各単位で独立oracleとレビューをAstraへ、固定差分の検証実施をSol/mediumへ割り当てる既定理由を維持する。planner/specは `gpt-6-astra/high` 固定、親モデル/effort・役別skill・品質gateは不変。後続の割当確定は所有/未決の解消を代替しない。

- [x] U作者が手製root/期待値の試験ファイルを先に作る。**I7-host完了前にUで独立可能なのはこのファイルの作成だけ**であり、U本体/stub/module接合・試験実行は待つ。同試験が使用中runner/reviewerの固定対象でないことを親が確認し、既存呼出枠を維持する。
- [x] I7-hostの独立Post・所有返却後、親が現行 `src/audio_history.rs` に対する接合とU設計Preの継続性を確認する。実装担当が設計済み型と副作用なし最小未実装関数を追加→独立作者が非0件・fixture成立と行動REDを記録→実装→独立runner→Postとする。API不在のcompile失敗をREDとせず、未実行や後段未到達をPASSにしない。
- [x] U検証は `cargo test --locked --test audio_history_union`（作成後 `-- --list` で実在case固定）、module接合に影響する既存 `cargo test --locked --lib audio_history::`、root fmt/diffである。U01–09、入力不変、固定source/EXE hash、失敗/未実行を記録する。Uの成功をclosure/hashの検証成功・保存権限・全I3受入としない。

後続V/E/R/P/Cは設計§7の各4file以内の分割案・受入を再利用する。順序はU→V→E、RはU/V後、PはR/E後、CはPとI6 snapshot/停止境界確定後である。共有fileがあるため実装は逐次とする。現時点では後続本体の所有を自動付与せず、各段階の設計確認後に設計§7の正確なpath/限定helperを親/plannerが確定する。必要な第5fileやcontroller変更を暗黙追加しない。

V開始前にomissions等のwire詳細を「診断要約のみ・実行権限なし」の範囲で独立固定する。I6由来の `BackupRuntimeSnapshot` 相当、世代による採用失効、復元前停止確認は未決であり、件数を架空の0や自動停止済みとして埋めない。Cはその解消まで開始しない。未保存原音/結果の復元保証、自動取消し/破棄/再始動が必要なら既存仕様工程へ戻す。専用commit submodule、Eの外部helper、Cの停止seamも該当単位前に確定する。

後続検証は設計§7の新target（`audio_history_backup_v2` / `audio_history_restore_intent` / `audio_history_restore`）と限定lib fault/復旧caseを作成後に実在確認し、影響するbackup/material/history回帰だけを合わせる。各段階の独立RED→GREEN/runner/Post、全ledger・proof差替え・部分適用0の既定oracle、Windows全体test/releaseとI10 gateを維持する。通過済み全suiteを単位ごとに反復しない。

**次のhandoffはI3-U独立作者 / `gpt-6-astra/high`**。入力を設計§2 U01–09・U限定Pre・本追補・既存root DTO/契約試験の必要箇所に限定し、出力は `tests/audio_history_union.rs` と親への短いcase/未実行報告である。I7-hostの本体/成果物を変更せず、最小APIの実装は所有返却後に親が別dispatchする。本追補は文書検査だけであり、Uのruntime成功は未取得である。

### I3-V1–3限定追補（2026-12-13）

[design-i3-verify.md](design-i3-verify.md) SHA-256 `E24C21BC832E5EC2519A145D3A79173FE2EFFB4EAFB1426F7D7A59D8FF2C804C` と一致を確認した。親からV2独立Pre PASSとV1両 `NotObserved {}` のP2修正再確認PASSを受領した。前節のV wire未決は本設計§2の範囲で解消し、I6実観測/停止・E収集helper・R/P restoreの未決は維持する。**I7-host→Uの本体順序を変更しない。** V3はV1/V2の独立完了後であり、今回のPreから開始可能へ読み替えない。

| 単位 | 正確な所有と依存 | focused検証・保持条件 |
| --- | --- | --- |
| V1（2file） | 本体 `src/backup/v2.rs`、`src/backup.rs` のmodule宣言のみ。作者は前者の専用 `cfg(test)` だけを先に所有。本体/cfg(test)を逐次移譲 | `cargo test --locked --lib backup::v2::`。設計§2/6の手書きraw・8MB/件数/strict field・両NotObserved正規往復/余分/重複拒否。公開omissions型・codec可視性は設計どおり |
| V2（3file） | 本体 `src/audio_history/closure.rs` の既存verify共通body抽出、`src/audio_history/backup.rs` のcrate-private snapshot入口、`src/audio_history.rs` の下記crate内再公開だけ。作者は前2本の専用 `cfg(test)`。I7-host/U独立Postと所有返却後だけ着手 | `cargo test --locked --lib audio_history::` の新caseを実在filterで固定し、既存 `cargo test --locked --test audio_history_closure` を回帰。設計§4/6のsnapshot/旧verify一致・全版/trash・strict limits・成功/拒否ledger不変。既存cap/予算/error/reader契約維持 |
| V3（4file） | 本体 `src/backup/v2.rs`、`src/backup.rs`、`src/assets.rs` の既存filenameのcrate内可視性だけ。独立作者は `tests/audio_history_backup_v2.rs` と `src/backup/v2.rs` 末尾のV3専用 `cfg(test)` だけを先行所有。本体・V1試験と逐次移譲する。V1/V2の固定API・独立Post後、親が差分継続性を確認してdispatch | `cargo test --locked --test audio_history_backup_v2` と `cargo test --locked --lib backup::v2::` のV3専用実在filter、下記assets回帰。設計§5/6のwire2/root一致・全closure過不足・媒体/安全path/各上限・途中変更・ledger不変・engine/通信0。既存 `prepare`/restore/exportのv1専用・history付きv1拒否を維持 |

V1、V2、V3**それぞれ**の正確な指定は designer=`gpt-6-astra/high`、implementer=`gpt-6-astra/high`、test author=`gpt-6-astra/high`、test runner=`gpt-6.1-sol/medium`、reviewer=`gpt-6-astra/high`。固定planner/specも `gpt-6-astra/high`。難易度/危険はV1が中/高（strict wire・未知状態保持）、V2/V3が高/最高（共通reader回帰・外部入力・snapshotの信頼境界）であり、契約/独立oracle/レビューはAstra、固定差分の実行はSolという既定理由を維持する。

V2→V3所有補足：U独立Post済み `5f42ee0` を親から受領した。現 `audio_history::backup` はprivateであり、V2が定義をpub(crate)にするだけでは兄弟 `backup::v2` から参照できない。V2実装者へ `src/audio_history.rs` の `pub(crate) use backup::{verify_backup_history, VerifiedHistorySnapshot};` だけを追加所有として割り当てる。module全体の公開、snapshot field/constructorの公開、writer権限、既存Uのpub re-export変更は含めない。V2は計3fileであり、V3は後記filename共有で計4fileとする。V2の独立Postで可視性を確認し、V3本体のcrate内呼出しコンパイルで接合を確認する。外部integration testのためにpubへ拡大しない。

V3 asset leaf共有の限定判断：現物のV3独自matchは `AssetRef::filename` の7拡張子と重複するため、V3実装者へ第4file `src/assets.rs` の `fn filename(&self) -> String` を **`pub(crate)` にするだけ**の所有を追加する。body・7種の出力・既存呼出し・asset形式/上限/保存値は不変であり、V3のmatchを同関数呼出しへ置換する。E-Sもこの正本を利用できるが、Eの開始条件/所有は変更しない。filenameは検証済みAssetRefからleafを得る関数であり、validate・祖先/leaf安全検査・hash/bytes/format検査の代用ではない。独立作者は既存V3専用cfg(test)内で7種の手書きexact leafを照合し、runnerは `cargo test --locked --lib assets::tests::` と変更影響のV3回帰を実施する。reviewerはassets.rs差分が可視性だけであること、両経路のleaf一致と旧検査順/拒否を確認する。新helper/body変更・公開範囲拡大が必要ならdesigner/必要なPreへ戻す。モデル・独立性・全体gateは不変である。

V3の途中差替えはthread競合やsleepの偶然に頼らず、設計§5の捕捉→最終raw再読間など、実処理と同じ検証bodyの確定点にprivateな試験seamを設けて同期的に注入する。正確なprivate署名・挿入位置・productionではno-opとなる経路をdesignerへ限定確認し、既存Preに未含のbody抽出/順序変更がある場合は独立Preの再確認を受けてからその部分を実装する。公開fault口・新trait・global可変hook・検証省略・test専用の別検証bodyは認めない。作者はV1独立Postと所有返却後にV3専用末尾cfg(test)/integrationだけを先に作り、seam/API不在は未実行として残し、実装者の最小seam接合後に独立REDを得る。試験はmanifest/deck/progress差替えの拒否と無差替え正例を分け、注入自身の変更と検証処理の追加書込0を別ledgerで確認する。V1本体/既存oracle・進行中の固定差分は触らず、通常のRED→実装→runner/Post・実在件数/hash・全既定gateを維持する。

U実装中に独立できるV1作業は、**まだmodule宣言されていない `src/backup/v2.rs` への専用cfg(test)の作成だけ**である。確認時点で同fileは不存在、`src/backup.rs` にv2宣言もない。親はdispatch直前にこの前提と所有を再確認する。作者は公開型・codec/stub・module宣言・manifestを作らず、Cargo/format全体実行もしない。未宣言なので未コンパイル/未実行であり、行動REDやPASSと呼ばない。Uのsource/target/EXE/ログ/固定レビュー差分へ触れず、通常補助1役・既存枠を維持する。

codecは設計§2の `pub(super) fn decode_v2_manifest(bytes: &[u8]) -> Result<ManifestV2, String>` と `pub(super) fn encode_v2_manifest(manifest: &ManifestV2) -> Result<Vec<u8>, String>` を使用する。公開omissions型をtest都合で変更しない。署名や型の曖昧さが残れば作者が推測せずdesignerへ返す。実装担当の最小API/module接合後に独立行動REDを取得し、本体→runner→Postへ進む既定順序を各単位で維持する。

全単位で新case名/非0件を `-- --list` で固定し、source/EXE hash、RED→GREEN、後段到達と失敗/未実行を記録する。既存 `tests/audio_history_backup.rs` とbackupのv1 export/prepare/restore、U/I7は変更影響分だけ回帰する。root fmt/diffとI10/Windows全体gateは不変。親のcheckpoint commitには当該完成単位の固定差分だけを含め、**他者テスト・未宣言の作成途中テスト・未完成scaffoldを混ぜない**。子のgit書込は引き続き禁止する。

次の並行handoffは **V1独立作者 / `gpt-6-astra/high`** へ未宣言cfg(test)作成だけである。入力は本追補・設計§2/6・V1 P2再確認PASS、出力は同fileの試験と未実行報告。U/I7の順序と品質gateを維持したまま、親が安全に本体所有を移せる時点で最小APIを別dispatchする。

### I3-E限定追補（2026-12-13）

[design-i3-export.md](design-i3-export.md) SHA-256 `64029856CCBEAFACB9B94FB2071DE8266771A026652486BE007829CE0179F7F8` を照合した。親からE-R限定PASSとE-D/S directory identity修正後の独立再確認PASSを受領した。**V3独立Post・所有返却前はEの本体・テストへ着手しない。** V3完了後、親/designerが完成したAPI・safe bounded reader・内容検証bodyと設計§4を照合し、既存の公開 `verify_v2` がmarker必須のままで `verify_v2_content` を共有できることを確認して開始する。大きな抽出や6本目が必要ならplannerへ再分割を返す。

| 単位・順序 | 確定する限定所有 | 必須受入・検証 |
| --- | --- | --- |
| E-R → E-D | `src/audio_history/store.rs` 1本。本体は読取分類共有と `recovery_for_export`、作者は同file専用cfg(test)を先行・逐次所有 | 既存recoverと7状態/12診断同値、33件以上/不正名/破損/列挙不足、Complete/Partial、固定expected head/pending、write-block下読取、全ledger不変、custom head/32件互換。request/payloadを要約へ残さない |
| E-D → E-S | `src/store.rs` 1本。本体は既存外部guard/identity検査を共有するdirectory token・容量取得・新規leaf publish、作者は同file専用cfg(test)を逐次所有 | root/alias/link/hardlink/既存dest・侵入leaf拒否、容量取得値/取得不能/照会後identity、directory差替え、write/sync/rename失敗、no-replace実衝突、API/ABI、既存file置換契約、guard再入/poison/競合。必要容量の加算overflow/不足判定はE-S |
| E-S（V3/E-R/E-Dの独立Post後） | 本体 `src/backup/export_v2.rs`、`src/backup.rs` のmodule/re-export、`src/backup/v2.rs` の既存内容検証利用とread_v2_file/recheck_v2_fileだけの必要なpub(super)化、`src/audio_history.rs` のread_backup_object直接定義。作者 `tests/audio_history_export_v2.rs` とexport_v2.rs末尾の専用cfg(test) mod coordinator_testsを先行所有。必要なhelper直接試験はaudio_history.rs専用cfg(test)を逐次所有。計5本。旧候補audio_history/backup.rsは所有外 | 設計§6 E01–E08。最新disk root＋candidate非履歴snapshot、全版/trash/媒体往復、v1拒否維持、omissions/秘密非出力、identity/各fault/容量・メモリ・guard、公開V3による出力再検証 |

E-R、E-D、E-Sの各単位に designer/implementer/test author/reviewer=`gpt-6-astra/high`、test runner=`gpt-6.1-sol/medium` を明示適用する。planner/specも既定 `gpt-6-astra/high`。難易度/危険はE-Rが高/高（読取分類・全件性・旧契約）、E-D/Sが高/最高（競合するfilesystem・出力確定）であり、設計/実装/独立oracle/レビューをAstra、固定検証実施をSolへ割り当てる既定理由を維持する。

E-R/S限定delta：[design-i3-export-notes.md](design-i3-export-notes.md) SHA-256 `CB19833E94F5C3D2DECE8FD2A3DE57384999EAAF8470D2F736022E9811B1C528` を照合し、V3 `f7efe4e` の独立Post・親/designer接合確認と本delta限定Pre再確認PASSを親から受領した。E-Rは同file作者先行中であり、その所有返却前に本体を編集しない。E-DはWindows詳細設計中であり、本追補で前提・所有・開始条件を変更しない。

E-Rは同じ `src/audio_history/store.rs` のprivate `recovery_for_export_with<O,F>` だけを追加対象に含める。既定入口は実 `recovery::operations` とno-op終了observerを渡し、同じ実検証bodyを使う。開始検査成功後に列挙1回→実intent/共通分類→終了observer1回→実strict pending/head再確認とし、列挙ErrでもPartial候補から終了検査へ進む。列挙Errはcomplete=false/records空/元error保持、列挙Okの個別診断はCompleteと両立する。作者は列挙Ok/Errそれぞれで終了正常・root変更・pending出現、呼出回数、注入後ledgerと返却後一致を固定する。検査結果の差替え・公開recoverへのhook接合・recovery.rs変更は不可。合成Errでの型透過性を実OSの列挙上限/権限失敗の実証へ読み替えず、7状態/12診断・旧custom head/32件契約と独立RED→GREENを維持する。

E-Sの `pub(crate) fn read_backup_object(source: &std::path::Path, reference: &BlobRef) -> Result<Vec<u8>, HistoryError>` は `src/audio_history.rs` のHistoryReader実装直後へ同署名で直接置く。HistoryReader::for_root（max_nodes=1、max_total_bytes=既存DOCUMENT_CAP）→ReadSession::bytes（同12MiB）だけへ委譲し、追加re-export/別validatorを作らない。copy前のV2全closure/役割別capは別に維持し、read_originalの6MiBを緩和しない。V3の既存pub(super) verify_v2_content、marker必須入口・observer・exact再読・各metadata上限は不変。AssetRef::filenameは既存crate関数を利用する。宛先読戻しのwith_checked_path束縛と元directory identity保持も維持する。

E-S作者所有補足：[design-i3-export-coordinator.md](design-i3-export-coordinator.md) SHA-256 `A5FBF159772CCCA1500283A4D2B6A6C00EA85A11DB396BD94FC4A12717014495` を照合し、marker helper返却Errとobserver単独Errを分けるP2訂正の限定Pre再確認PASSを親から受領した。作者は既定5file内のexport_v2.rs末尾専用cfg(test)も先行所有するが、**E-R/Dの最終Postと完成APIの接合確認前は試験/本体を開始しない**。型/可視性、with_checked_pathのErr後検査、marker Err後の同token照合、実容量helperをdesigner/親が現物へ照合し、差異は作者着手前に戻す。新公開API・E-R/D observer再公開・第6fileは追加しない。

専用試験は実E-R/容量取得成功後だけの限定写像と、実marker helperを1回呼んだResultへのand_then(map_success)を使う同じbodyを対象とする。実Err→Ok注入は禁止であり、実Errはmapを呼ばず保持する。helper返却ErrでもAfterMarkerPublishを1回呼び、observer Errでも実exact再読と元identity検査へ合流する。**実公開成功→mapでhelper返却Err・observer Ok**と、**helper Ok・observer単独Err**を別fixtureにし、双方でexact＋元identity一致の場合だけ成功する。前者を実syscall Errの証拠へ、後者をhelper Errの証拠へ転用しない。安全な不存在は未完了、第三bytes/読取不能/identity不明は結果不明とし、自動修復しない。公開前の最後のobserver以降はV3検証→source/head/token検査→実marker公開の間へmutation hookを追加しない。

E-S検証には既定integrationに加え `cargo test --locked --lib backup::export_v2::coordinator_tests` を作成後に実在名/非0件で固定する。E04合成Partial、E05差替え、E06二つのErrとmarker各状態、E07不足/等値/overflow・重複bytes計上・payload所有個数を設計§3の独立oracleで確認する。写像成功は実列挙失敗/実空き不足の実証ではなく、payload個数はcoordinator所有Vecの証拠に限る。既定RED→GREEN/runner/Post、最大fixture実測と未計測、既存回帰・I10 gate・モデル割当・未決I6/C/R/P境界を維持する。

E-D詳細確定：[design-i3-export-directory.md](design-i3-export-directory.md) SHA-256 `9D4E103C0EB7B724B757C70134021EA7C7B8312365BE2A5AB7F92032DFC5BACE` を照合し、上位拒否と低層FFI実到達を分離するP2訂正の独立再Pre PASSを親から受領した。上記「Windows詳細設計中」を本範囲で更新する。所有は `src/store.rs` 1本のまま、作者は専用cfg(test)とWindows adapter内の独立test子module、本体は設計のcrate-private API・狭いFFI wrapperだけを逐次所有する。E-R実装中に所有fileが異なるだけで並行書込可とはせず、共有checkoutのbuild/runner/reviewer入力を固定している間はstore.rsを書き換えない。E-R所有返却・固定対象との独立性を親が確認した後に作者→最小API→独立RED→本体→runner/Postへ進む。既定Astra/highの設計/実装/作者/reviewer、Sol/mediumのrunnerと既存gateは維持する。

E-DはGetDiskFreeSpaceExWのcaller利用可能u64取得と前後identity検査を所有し、E-Sは全出力bytesのchecked加算・overflow/required>availableのcreate前拒否・等値許可を所有する。E-Dの合成0/u64::MAX/ErrでE-S不足試験を代替しない。通常権限のWindows fixtureでNtCreateFileのFILE_CREATE、下記改訂のNtSetInformationFile class10による置換しないrename、Volume GUID親のNT openと相対操作を検証する。上位Before observerの侵入は事前拒否の証拠、private observed低層wrapperへの既存leaf直接入力は実FFI衝突の証拠として分ける。低層成功/衝突ともcallback1回・実NTSTATUS・Result・元entry/temp identity/bytesを記録し、返値注入や上位拒否を実到達と称さない。全observer/query/readのOk/Err後identity検査、注入後ledger保全、失効token再利用拒否を維持する。

ABIは設計§6のrepr(C)・pointer幅・size/align/offset・可変長buffer alignment/checked長・UTF-16寿命・成功handleのRAII一回所有を独立確認する。管理者/ACL変更/新依存なしで正常作成→write→sync→renameと実衝突を示し、不成立はblockerへ返す。API不在/権限不足をfallbackやPASSにせず、合成Errをdisk-full/flush障害の実証としない。新E-D caseは作成後に実在filter/非0件を固定する。既存回帰の実在対象は `cargo test --locked --lib store::i2_export_destination_tests`、`cargo test --locked --lib store::i2_export_bundle_tests`、`cargo test --locked --test progress_export_destination`、`cargo test --locked --test audio_history_gate`、`cargo test --locked --test audio_history_backup` であり、変更影響に沿って実施する。既存leaf置換・v1 backup・write-block外部退避を維持し、権限/環境条件不足は未実行として区別する。

E-D/S実測是正：[design-i3-export-directory-revision.md](design-i3-export-directory-revision.md) の設計レビュー時 SHA-256 `E1D109527DC14751D3E7D8E43F23ECC2F18F2E054D492489ED7F8AC17EDB4442` を照合した。保存版ではローカルログへのリンク2件だけをファイル名表記に直した。初回19/28 PASS・通常rename/衝突のOS87・差替えfixtureのOS5は旧結果として保持する。親から独立PreのP1/P2なし、およびAH-AC16の保護目的に対する「実末端差替え＋後段全指定slotの実比較/失効＋上位からの検査」の証拠接合を妥当とする判断を受領した。これは新試験のPASSではない。元E05の**全closure後root/parent物理移動はOSで阻止・差替え後挙動は未観測**のまま明記し、OS5の同条件再実行・19件の受入流用・条件付きPASSへの改称をしない。

renameの旧SetFileInformationByHandle経路を保持親handle相対の **NtSetInformationFile(FileRenameInformation=10)一回**へ置換する。fallback/権限・共有条件変更は不可。FileRenameInformationのrepr(C)、先頭4byteゼロ、pointer幅別offset/size、aligned/ゼロ初期化allocation、size_of(header)+name_bytesのchecked長、同期IO_STATUS_BLOCKを独立確認する。observed i32はBOOLから実NTSTATUSへ変更し、正常STATUS_SUCCESS=0と衝突STATUS_OBJECT_NAME_COLLISIONを対照化する。INVALID_PARAMETER等を衝突成功へ数えず、型/FS別の別statusは理由を独立確認して親へ戻す。元temp/侵入entryの別identity・名前・bytes保全、成功時の同identity移動・元名不存在、到達1回を確認する。

作者は旧case→新oracle→維持/置換/未観測の差分表を先に固定する。段階は **(1)** 現本体の既存署名を使い新衝突oracleだけを先に変更し、正常対照の旧OS87も保持したまま実在filterで独立再REDを記録、**(2)** 将来repr(C)型名を参照するABI試験は未適用の期待値として記録し、同fileの旧ABI試験をこの段階では保持、**(3)** 所有返却後に実装者が承認native経路/型を変更し、ABIの旧名不一致を準備中compile不成立として区別して作者へ返し、作者だけが新型のABI oracleを適用、**(4)** 全case成立後に新正常/衝突・差替え/失効・影響回帰を固定差分で独立runner/Postへ渡す、の順である。新型不在によるcompile失敗を行動REDとせず、ABI試験削除/期待値緩和・不完全な中間差分のcommitを行わない。

差替えは改訂§3の各対象×指定段階×callback Ok/Errを別fixtureで列挙する。親はroot作成前、rootは子/temp前、各子はopen子孫なしの末端とし、active tempを別枝へ置く。rename成立・parked=元identity・代替=別identity・必要内容一致を先に証明し、追加I/O/cleanup0と注入後ledgerを照合する。不成立はfixture failureである。後段は改訂§4のOriginal全指定slot（元親/root・元path/resolved各観測）とBoundDirectory全指定slot（root/各子）について、全子/file構成後の実stateでpathだけを別実directoryへ一時変更する。期待identity/handle/invalidを変えず、実比較Err→path復帰後もrecheck/次write/次child拒否・filesystem ledger不変を独立fixtureで確認し、slot列挙と件数を残す。これは後段比較/失効の証拠でありOS上のroot移動の証拠ではない。上位からの検査呼出しは末端兄弟dirの各指定段階Ok/Err試験と接合する。

E-SはDirectoryCreatedのroot実差替えと、copy後/BeforeFinalValidationのopen子孫なしassetsまたはaudio-history/assets実差替えを使い、後段root/parentはE-Dの上記証拠と保持token検査の呼出しを接合する。E-Sからprivate stateへの公開口は追加しない。作者はE-Sの旧E05との差と未観測を明記する。E-Dの通常権限でのnative成功/衝突status・再構成fixture成立は実測待ちであり、E-S着手条件のE-R/D Post・実体照合、5file所有、marker判定、最大fixture/未計測、I6/C/R/P残課題は維持する。E-Dはstore.rs一本、既定Astra/highの設計/実装/作者/reviewer、Sol/medium runner、独立RED→GREEN・既存回帰・I10 gate・同時書込禁止を変更しない。

出力は別入口 `export_v2` に限定し、元host保存・復旧・R/Pのrestore権限を追加しない。runtimeは `NotObserved {}` 固定、recoveryは単一external guard下の全件読取と開始/終了head照合であり、head変化/pendingは拒否、列挙不足はPartial、個別診断を含むCompleteと健全性を混同しない。自動repair/cleanup/再base/再始動は0回である。

directory競合は親/root/全子の元identityとhandleを完了まで保持し、作成・書込・読戻し・marker前後に再検査する。同path・同内容の別通常directoryも拒否する。新規leafだけをno-replaceで公開し、identity不一致後の追加書込・marker公開・path指定cleanupを止める。V3と同じ内容検証をmarker前に行い、markerを最後に公開してexact再読＋元identity一致後だけ成功とする。marker不存在/第三bytes/読取不能/結果不明を分け、移動元と差替え先の双方を保持する。旧write-blockを設定/解除しない。

各単位は独立作者→最小API→行動RED→実装→独立runner/Postで逐次所有する。E-R/Dの専用lib caseは作成後に実名/非0件を固定し、E-Sは `cargo test --locked --test audio_history_export_v2`。設計§6 E01–E08の手製ledger、通常directoryと各子差替え、marker前後fault、既存v1/V1–3/closure/guard回帰の変更影響分を必要検証とする。最大fixtureのピーク実測と未計測を区別し、上限保証を推定しない。format/diff、I10/Windows全体gateは維持する。容量/no-replaceのWindows実装APIと実測は内部未決であり、新依存・権限・gate変更なら親へ返す。I6/Cの実観測/停止、R/P復元、電源断/native受入はEの完了に含めない。

次は **E-R独立作者 / `gpt-6-astra/high`** の既存試験へ本限定seam契約を引き継ぎ、所有返却→最小接合→独立RED→実装へ進む。E-SはE-R/E-D Post後に上記5file所有を渡す。V3の固定source/artifactと進行中の他者差分を変更せず、完成単位以外のtest/scaffoldをcommitへ混ぜない。本追補は計画のみでありEのコード・試験実行・進捗チェックは行っていない。

### I3-R1–3限定追補（2026-12-13）

親から基準HEAD `4c92659` のU/V1/V2独立Post、[design-i3-restore-intent.md](design-i3-restore-intent.md) SHA-256 `18B39D3F8E098BBAFE6C0D2C3092A9BACF185718129A0F796A8C9F78A3D4D45F` の旧無印配列互換P2訂正・fault Ok/Err後検査に関する限定Pre再確認でR1/2/3合格を受領し、設計hashを照合した。**Rコード/試験着手はV3独立Post・所有返却後**とする。Eのdispatchを優先し、通常補助1役のまま親がR開始順を確定する。EとRのmain所有は別でも、既存U/V2 API・実行中build/runner/reviewer対象を変更せず、共有箇所の変更が必要なら逐次化・限定再割当へ戻す。

| 単位・依存 | 確定所有 | 受入・検証 |
| --- | --- | --- |
| R1 → R2 | 本体 `src/commit/history_restore.rs`、`src/commit.rs` のmodule宣言だけ。作者は新module専用cfg(test)。2fileを逐次所有 | 設計§3/4/7のstrict専用wire・混成拒否・旧reader拒否、U/V2による採用/merge/no-op再計算、偽next/receipt/closure・上限、読取ledger不変。新module lib caseを実在filterで固定 |
| R2（R1 Post後）→ R3 | 本体 `src/commit.rs`、`src/commit/history_restore.rs`。作者は新module専用cfg(test)と `tests/audio_history_restore_intent.rs`。計3file、旧normal oracleは所有外 | 旧/専用dispatch、4旧新状態、移行・既存fault順/回数、archive/unknown、early-trial専用拒否。`cargo test --locked --test audio_history_restore_intent` と新module lib case、影響する既存material recovery/save・gate・early-trial回帰 |
| R3（R2 Post後） | 本体 `src/commit/history_restore.rs` と `src/commit.rs` の設計§2の3項目だけのcrate-private再公開。作者は新module専用cfg(test)。2fileを逐次所有 | RestoreBaseの同Storage/同guard束縛、stale root/非履歴exact/検証済みNone、pending/CAS競合、発行結果不明、実保存Progress返却、再入/poison/block/並行writer。新module lib caseとR2の変更影響分 |

R1、R2、R3各単位の指定は designer/implementer/test author/reviewer=`gpt-6-astra/high`、test runner=`gpt-6.1-sol/medium`。planner/specも `gpt-6-astra/high`。難易度/危険は各高/最高であり、復元権限・旧wire互換・effect後の未知状態を扱う設計/実装/独立oracle/レビューはAstra、固定証拠の実施はSolという既定割当を維持する。公開書込口、tokenのClone/Deserialize/公開field、任意path constructor、guard再取得、新fault variant/global hook/reset APIを増やさない。V3/backup.rs/store.rs/audio_history本体はR所有外である。

受入の重点は二つである。第一に、旧無印4field objectと既存位置配列を旧decoder/通常materialのroot同一検査へ渡す互換を保持し、新envelopeだけのstrict配列拒否を旧版へ拡張しない。旧new wire1のexact replay、archive元raw、旧None→Some/A→None/別B拒否、既存checkpoint順/回数の期待値を書き換えない。第二に、専用effect後はfault/M/write/後処理のErrを早期返却する前にmetadata/pending exactと必要な専用権限/closureを確認する。設計§5/7の各境界で破損後Ok・破損後Err・無破損Err・無破損Okを独立化し、unknown/write-blockと既知未完了・finish実確認成功を区別する。注入到達・object破損・呼出回数・pending/archiveと段階別ledgerを証拠にし、先行退避/既実行archiveを消去せず、注入変更と本体副作用を混同しない。rollback/repair/追加書込なしも確認する。

各単位は承認署名で独立作者→副作用なし最小stub→実在非0件の独立行動RED→本体→独立runner/Postとする。compile不成立/未到達をRED/PASSとせず、source/EXE hash・失敗/未実行を記録する。書込/unknownは既存隔離子processで合成fixtureだけを使用し、全file/dir ledger・exact bytesを固定する。fmt/diff・既定I10/Windows全体test/releaseは維持し、関連変更のない成功suiteを反復しない。完成単位以外のtest/scaffoldをcheckpoint commitに混ぜず、子のgit書込は禁止のままである。

残る未決はP/Cのpreview承認・容量・memory退避・controller停止/世代失効であり、Rのtoken/完了結果はこれらの証明にならない。専用UI接続・自動取消し/再試行/送信は追加しない。既定helperで実装できずR所有外の変更が必要になった場合だけ、根拠付きでdesigner/planner・必要な独立Preへ戻す。次のR handoffは開始条件成立とE優先の親調整後に **R1独立作者 / `gpt-6-astra/high`** へ設計§3/4/7・限定Pre・U/V2固定APIを渡すことである。進捗チェックは親が行い、本追補ではruntime・コード・試験を変更/実行していない。

### I3-P限定計画（2026-12-14）

親からHEAD `9715274`、V3/E-R/D/S・R1の実装/独立Post完了、R2試験準備中を受領した。[design-i3-restore-prepare.md](design-i3-restore-prepare.md) SHA-256 `29BB57F96578C8CF85F3172A2B3BC9CFE9E636AD8F2AC55008FB5BFC4F9460E7` を照合し、observer後事後検査P2是正・v1 manifest位置配列を含む限定再Pre合格を入力とする。既存AH-AC14–16を再利用し、新仕様執筆は非該当。**Pのコード/試験開始はR3独立Post・所有返却・完成した署名/formatter/bytes/guard契約の実体照合後**である。R2/R3の成果を推定せず、進捗チェックは親が行う。

| 単位・順序 | 確定する限定所有 | 受入と焦点検証 |
| --- | --- | --- |
| P-M（最初） | 本体 `src/commit/history_restore.rs`、`src/commit.rs` のcrate限定再公開。作者は前者の専用cfg(test)。2fileを逐次所有 | R3実発行とサイズ/stamp/escaped bytes同値、未stage参照でサイズ確認可、authority別、CAS/上限ちょうど・1超/None・empty・副作用0。新専用lib case＋既存R1/R2/R3影響回帰 |
| P-I（P-M Post後、下記詳細Pre必須） | 本体 `src/store.rs` のhost限定RestoreTargetと既存Windows adapter共有、`src/assets.rs` の既存検証を使うvalidate_asset_bytesのみ。作者は同2本専用cfg(test)を逐次所有 | 許可先/同guard/実容量、既存同bytes再利用・破損拒否、native no-replace、directory失効、memory exact、各Err後検査・cleanup0、旧外部/AssetStore契約不変。新専用lib case＋assets/外部宛先関連回帰 |
| P-H（P-I Post後） | 本体 `src/audio_history/backup.rs` の履歴計画、`src/audio_history.rs` のcrate限定再公開。作者 `tests/audio_history_restore_plan.rs`、private入口の直接試験が必要なら前者専用cfg(test)を逐次所有。計3file | U採用/merge/no-op/receipt衝突、全版/trash、retained残存物/共有原音/追加refs、quota境界・計画ledger不変。新targetと必要な専用lib case、U/V2影響回帰 |
| P-V（P-M/I/H Post後） | 本体 `src/backup/restore_prepare.rs`、`src/backup.rs` のPrepared/dispatch、`src/backup/v2.rs` のRestoreSourcePartsへのmove、`src/backup/export_v2.rs` の既存bounded serializer必要wrapper。作者 `tests/audio_history_restore_prepare.rs` と必要なrestore_prepare.rs専用cfg(test)。計5file | v1 object/位置配列の互換と既存不正拒否、v2位置配列拒否、公開fields/source/current/disk変化拒否、preview読取のみ・summary/容量上限。新target/専用lib case＋V3/旧v1/E bytes回帰 |
| P-A（P-V Post後） | 本体 `src/backup/restore_prepare.rs`、`src/backup.rs` の適用接合。作者 `tests/audio_history_restore.rs` とrestore_prepare.rs専用cfg(test)。計3file | stage全体検証→memory exact保全→R呼出し順、v1現root保持、ai_calls最大/日本語draft保全、fault/ledger・pending再起動、R実保存値だけ返却。新target/専用lib case＋R/backup影響回帰 |

P-M、P-I、P-H、P-V、P-Aの**各単位**に designer/implementer/test author/reviewer=`gpt-6-astra/high`、test runner=`gpt-6.1-sol/medium` を明示指定する。planner/specも `gpt-6-astra/high`。難易度/危険はP-M/I/V/Aが高/最高（bytes互換・内部書込・seal/CAS・既存復元）、P-Hが高/高（retained容量と衝突/順序）である。契約/本体/独立oracle/レビューはAstra、固定差分の検証はSolという既定選定を維持する。通常補助1役、fresh context、同fileの作者→実装者を逐次移譲し、build/runner/reviewer中の入力・artifactを変更しない。

P-MはR3完成後の**同一formatter/metadata生成body**をVec出力とcounting sinkで共有する限定抽出である。R1 encode_restore_pending署名・R3実bytesと旧新64/100MB・escaped intent350MBを維持し、escape式を再実装しない。未stageのincoming/nextをtargetで読まず、サイズ成功をunion/closure権限成功へ昇格させない。R3 saveの最終authority検査は残す。追加旧deck getterはborrowだけ、migrationはexact旧wire1長の安全側上限であり、正確な追加量や保存権限と表示しない。

未決gateは、(1) R3完成差分との署名/formatter接合確認、(2) **P-I host詳細の独立Pre**（当該Storageのassets/audio-history/assets/backups memory名だけ、観測/新規dir/既存leaf再利用/実容量/退避seal/Err後検査と実行可能なprivate seam）、(3) P-Hのcrate-private入口と外部targetの到達分担・P-V/A observerの正確な署名/挿入位置、である。担当designerが各作者着手前に固定し、新しいseam/body抽出が限定Pre未確認なら独立確認へ戻す。外部integrationのためのpub拡大・任意path writer・新依存・第6fileは追加せず、必要ならplannerへ再分割を返す。E-D外部用helperでhost保護を迂回せず内部の検証/handle処理だけを共有し、既存AssetStore::putの契約を広げない。

P-Vはv1の `[1, deck_hash, progress_hash, assets]` を従来decoderへ渡す互換を維持し、v2だけstrictにする。確認後のpublic fields/source/current/旧exact metadata変化は適用前拒否し、UI待機へguard/tokenを保持しない。P-Aは各observerのOk/Errを保持→取得済みRestoreTarget再検査→当該sealの事後検査→保持Result反映とする。memory後/最終observerの同内容別backups差替えOk・差替えErr・無変更Err・無変更Okを独立化し、前3件はR呼出し/追加write/cleanup0、正常はRへ1回とする。注入後の両ledgerを保全し、不成立fixtureを拒否成功へ数えない。最後の検査からRまでP observerを挟まず、intent後はRだけが復旧を所有する。metadata/root不変のintent前失敗でも先行object/temp/memoryを保全・次inventoryへ算入し、全ledger不変を誤って要求しない。

各単位は独立作者→最小未実装API→行動RED→本体→独立runner/Postで進む。新targetは作成後に `cargo test --locked --test audio_history_restore_plan` / `audio_history_restore_prepare` / `audio_history_restore` の実在case/非0件を固定し、private lib caseも作者が実名を確定する。Rは既存 `audio_history_restore_intent` とcommit lib、P-Iはassets/外部宛先、P-HはU/V2、P-V/Aは旧backup/V3/Eの変更影響分を確認する。source/EXE hash・新旧oracle差分・RED→GREEN・後段到達・失敗/未実行を記録する。合成容量Errを実disk-fullへ、末端差替え/後段比較をopen子孫あり物理移動へ読み替えない。fmt/diff・既定I10/Windows全体test/releaseと旧期待値は維持し、成功suiteを無関係に反復しない。

C/I6のpreview承認画面・停止確認・揮発原音/report・世代/遅延結果失効は未決のままである。Pのseal/tokenを利用者承認やworker停止の証明にせず、Runtime NotObservedを0件/停止済みへ変換しない。自動取消し/破棄/送信/再開の追加はなく、P/I6双方の確定前にCのUIへ新applyを接続しない。次のP handoffはR3 Post・実体照合後の **P-M独立作者 / `gpt-6-astra/high`** であり、現在のR2/R3作業へ先行変更を入れない。本節のみの計画追記であり本体/試験実行・git書込を行わない。

#### P-Iの3段階化（2026-12-14、限定追補）

親からR3 `0654d56` 最終Post、[design-i3-restore-target.md](design-i3-restore-target.md) SHA-256 `22E7E343FC1328C87FFE6E5E907A72DFEB87D80F41D28CE1B7B2A73F0800B549` の詳細設計/限定Pre PASSを受領し、hashを照合した。副作用なし検証→host読取境界→書込/保全は独立した受入境界となるため、下記分割を採用する。既定2fileの総所有・API最終契約・全oracleは変えない。**P-M独立Post・所有返却/実体照合→P-I1→P-I2→P-I3** の順とし、P-M Post前にいずれの本体/試験も作らない。I1は当夜の小さな完了候補であるが、時刻を理由にgateを省略せず、未完了ならそのまま残す。

| 単位 | 本体/独立作者の限定所有・依存 | 独立して閉じる受入と検証 |
| --- | --- | --- |
| P-I1 参照とbytes検証 | `src/assets.rs` 1本。実装はvalidate_asset_bytesと既存check_format/hashへの委譲だけ、作者は同file専用cfg(test)。P-M Post後 | reference.validate→長さ一致→既存形式→SHA一致の固定順/拒否、7kind・不正参照/長さ/形式/hash・境界とbytes不変。AssetStore::put/read/inventoryを変更せず、新caseと `cargo test --locked --lib assets::tests::` を確認する |
| P-I2 host観測と容量 | `src/store.rs` 1本。RestoreTarget/RestoreState、observe_restore_target_under_guard、recheck、available_bytesとそのprivate seamのみ。作者は同fileとWindows adapter内の専用cfg(test)。I1 Post後 | Storage生lockの親/root・元/解決先のidentity、許可directoryの存在/欠損、guard/pending/block/early-trial拒否、恒久失効、実queryとOk/Err後検査、tree不変。新lib case＋影響する外部宛先/gate回帰。directory作成・leaf open/publish・memoryはここでは実装しない |
| P-I3 native公開とmemory seal | `src/store.rs` 1本。I2のstateに設計済み作成遷移、readonly open/既存leaf再利用、publish_history/media、preserve_memory/recheck_memoryとprivate seamを接合。作者は同file専用cfg(test)。I2 Post後 | 設計§4の既存leaf/新規publish/identity/memory全oracle、通常権限のnative readonly成功・既存同bytes時create/write/rename0、AfterReadの同identity改変Ok/Errをexact再読で拒否、各I/O/observer後検査、no-replace実衝突、memory exact/handle解放/同内容別backups拒否。新lib case＋I2・外部publish・assetsの変更影響回帰 |

P-I1/I2/I3の**それぞれ**で designer/implementer/test author/reviewer=`gpt-6-astra/high`、test runner=`gpt-6.1-sol/medium`、固定planner/spec=`gpt-6-astra/high` を維持する。難易度/危険はI1が中/高（共有検証の拒否契約）、I2が高/高（Storage lock/rootと恒久失効）、I3が高/最高（host内write・同identity内容変更・退避seal）である。小単位化は完了境界の明確化であり、モデル/独立性/品質基準の引下げではない。

既存Preは設計済み入力・検査順・private seamと最終API契約に再利用でき、分割だけの新仕様/全設計レビューは不要である。I2中間段階は未提供のwrite methodを固定Err stubのまま完成扱いせず、未実装method/作成遷移を追加しない。取得/再検査/容量の読み取り専用部分を完成させ、既知欠損→自分の新規作成handleへの遷移、memory seal fieldはI3で同じstateへ加える。共有stateの署名/不変条件が設計から変わる必要があれば、その部分だけdesigner/独立Preへ返す。設計§4のoracleをI1/I2/I3へ作者が対応づけ、最終P-I判定で抜けと未測定を集約する。

各段階とも作者→最小API→独立行動RED→実装→独立runner/Postを維持し、新lib case名/非0件・source/EXE hash・未到達を固定する。親は通常補助1役で同fileを逐次移譲し、各Postで完成差分を閉じる。I2の失効後publish拒否等のwrite接合はI3で検証し、I2成功へ混ぜない。Storage app.lock保持下の祖先/root物理移動を要求せず、末端実差替えと後段全指定slot実比較を区別する。native readonly組合せ・memory後backups実移動等は実測待ちであり、E-Dの過去Postで代替しない。新権限/FS拡張やfixture不成立は親へ返す。

P-I全体の完了とP-H開始は3単位すべてのPost・全oracle集約後だけである。追加するreviewer確認は各境界の新差分に限定し、無関係な全suiteを3回反復しない。既定回帰・fmt/diff・I10/Windows全体gate、P-H/V/Aのquota/不足/容量合計、C/I6の承認/停止/世代境界は維持する。次のhandoffはP-M Post後の **P-I1独立作者 / `gpt-6-astra/high`** へ設計§3のvalidation契約と旧assets回帰を渡すことである。本追補は計画のみであり本体/試験実行・git書込・再委任はない。

#### P-Hの5file限定所有（2026-12-14、再Pre前の計画追補）

基準HEAD `f6532c6`。暫定判断を「既定3fileを保ち、Preのblocking P2二件に必要な共有走査だけ追加する」と置き、既存仕様AH-AC14–16、[P-H設計](design-i3-restore-history-plan.md) §2–4、現物のReadSession/inventoryと生成箇所を照合した。設計SHA-256 `74EFBF966FD81A1CA7142415377B35D274D9A80AD50F1A4C61DCFCF5136CA83A` は指定値と一致した。外部仕様の変更はなく新規執筆は非該当である。**P-Hを下記5fileの一つの受入単位へ精緻化する。これは所有の計画判断であり、P2解消の独立再Pre PASSでも実装開始許可でもない。** 旧3file記載は本追補の範囲だけ更新し、未完了計画を残す。

| file | 本体の限定所有 | 独立作者の限定所有 |
| --- | --- | --- |
| `src/audio_history/backup.rs` | 設計§2/3のcrate限定plan/diffとprivate計数helper、V2 snapshotへのprivate役割bool接合だけ | 末尾専用 `i3_restore_plan_tests`。H01–05/07/08の実入口と手製算術oracle |
| `src/audio_history.rs` | 設計済みplan/diff/入口のcrate限定再公開だけ | なし |
| `src/audio_history/closure.rs` | §3aの同一verify body抽出、既存verify_snapshot wrapper維持、ReadSessionのprivate役割追跡とaccount成功時の記録だけ | 末尾専用cfg(test)。役割bool、同hash再参照、既存wrapper結果同値のH07 |
| `src/audio_history/recovery.rs` | §3aの既存走査からInventory.entries/assets_presentを返す変更とENTRY_CAPのpub(super)化だけ。早期/通常returnを含む | 末尾専用cfg(test)。実走査のentry/安全なassets存在、history不在、既存retainedのH08 |
| `tests/audio_history_restore_plan.rs` | なし | H06の公開U/reader接合前提だけ。private計画到達の代替にしない |

別tree walk、別JSON参照走査、test専用計算body、新しい外部public façadeを作らず、既存二走査の観測値だけを共有する最小案である。現物のInventory/VerifiedHistorySnapshot生成箇所は上記所有内に収まる。既存上限・error・検査順・bytes検証・session_budget_exhausted・旧reader/compare/writer/recovery契約は維持する。共有構造変更による他file修正が必要になれば、その場で広げずplannerへ返す。本体/cfg(test)は同fileのため作者→実装者を逐次移譲し、他者差分を戻さない。

P-Hのdesigner=`gpt-6-astra/high`、implementer=`gpt-6-astra/high`、test author=`gpt-6-astra/high`、test runner=`gpt-6.1-sol/medium`、reviewer=`gpt-6-astra/high`、固定planner/external-spec author=`gpt-6-astra/high` を維持する。親提供の現呼出可能一覧で両exact model/effortが対応済みである。難易度/危険は高/高であり、共有readerとinventoryへの影響、二種の件数上限、rootの役割重複を扱うため、契約・本体・独立oracle・レビューをAstra、固定差分の検証実施をSolへ割り当てる。モデル名から品質を推定しない。親モデル、役別skill、独立性、既定品質gateは変更しない。起動値と実行metadataを区別し、役/モデル/skill不在なら停止する。

**受入は次の3条件である。**

1. H01–06：既定union/全版/trash/receipt・retained quota・strict拒否を満たし、計画の成功/拒否ともsource/target bytesとdirectory集合を保つ。追加作成・cleanup・intent・保存/解析/通信は0である。
2. H07：合成nextのdistinct closureを元rootの文書役割とpayload役割を区別して計数する。各snapshotでroot文書専用参照を除いてからunionし、共有payload、他方の元root bytes参照、receiptのみ合成、同hash異lengthを扱う。100,000を許可、100,001/overflowをstaging前に拒否し、既存単独snapshot上限を弱めない。
3. H08：実inventoryのfile/dir・work/temp/recovery/未参照objectを保持し、missing distinct leafと必要なassets directory一つだけを投影する。history起点は0、temp→leafは一枠である。100,000を許可、100,001/overflowを最初の作成前に拒否する。private算術境界と小規模実走査を区別し、実100,000file/実disk-fullの実測へ読み替えない。

P2二件は上記設計で是正する予定であり、独立再Preが未完了の間はblockingのままである。主なリスクはroot役割の除去でpayload参照まで落とす過少計数、inventoryへ新規directoryを足し忘れる過少計数、共通account変更で既存比較の予算動作を変えることである。手製境界・実小fixture・既存回帰の三者を分離して確認する。P-Aでstaging直前の新inventoryから同じ計画を再計算し、P-Iのstage後検証/Rの最終CAS・closureを維持することが前提である。このP-H所有はP-A/P-Iの変更権限を含まない。

- [ ] 親が本限定所有を受領し、指定設計と追補を独立reviewerへ渡して**限定再Pre**を得る。対象はP2二件と共有走査delta、5file内の実現性・受入到達であり、旧Pre不合格を上書きしない。
- [ ] **P-I1/I2/I3全Post・全oracle集約・所有返却→完成API接合確認**を満たす。現在の親引継ぎはP-I1完了、P-I2進行中である。再Pre PASSだけでP-H作者/本体/試験を開始しない。
- [ ] 両gate後、独立作者→最小未実装API→非0件行動RED→実装→独立runner→Postと進む。H06だけのGREEN、compile失敗、未到達をP-H受入へ数えない。source/EXE hash、ケース実在名/件数、失敗/ignored/未実行を固定する。

required verificationは `cargo test --locked --test audio_history_restore_plan` と `cargo test --locked --lib audio_history::backup::i3_restore_plan_tests`、closure/recoveryの新専用lib filterである。後者2本のmodule名は作者が作成後 `-- --list` で非0件・実在名を確定する。回帰は `audio_history_union`、`audio_history_closure`、`audio_history_compare`、`audio_history_recovery` の各既存integration target、および `cargo test --locked --lib audio_history::backup::i3_v2_snapshot_tests` を対象とし、reader予算とinventory利用側の変更影響を確認する。fmt/diff、独立Pre/Post、既定I10、Windows全体 `cargo test --all-targets --locked` / `cargo build --release --locked --bin wordweave5` は維持し、無関係な全suiteをこの計画工程で実行しない。

対象外はstore/assetsのP-I作業、P-V/A observer署名・挿入位置の確定、C/I6のUI/停止/世代/揮発情報、追加writer・自動修復/削除・実学習データ・依存/設定/品質基準変更・git書込/公開である。未決は限定再Pre、P-I全Postとの完成API接合、作成後の新lib filter名である。次のhandoffは親の承認後の **独立reviewer / `gpt-6-astra/high` によるP-H限定再Pre** である。実装・作者dispatchは前記両gate後だけとする。

本plannerの完了境界は本追補と文書差分/参照照合までであり、コード編集・試験実行・git書込・委譲は行わない。AGENTS/開発体制/KPI、planning Skill全文と参照DoDを読了し、開始時statusで既存store.rs、current、計測文書、未追跡作業を確認した。usage開始/終了counter・週枠・実行model/effort metadataは未取得、親子包含関係も未確認である。計測文書は所有外のため欠測を親へ返し、消費量を推定しない。

#### P-I3 check_mediaとP-V/A接合の限定追補（2026-12-14）

親からP-H限定再Pre PASSを受領した。これは前節の再Pre未決だけを解消し、P-I全Post待ちを解除しない。[P-V/A接合設計](design-i3-restore-preview.md) SHA-256 `9DC009C066658EFBA84B61F1FE8EF0A5053E69175476D584E1CFA7ED94E2BEB2` は指定値と一致した。暫定案を「check_mediaを既定P-I3のreadonly共有へ収め、P-V/Aのfile数・仕様・gateを維持する」と置き、既存AH-AC14–16/P設計/P-I設計へ照合して以下に精緻化する。外部仕様の新規執筆は非該当である。本追補の所有は本書の本節だけであり、進行中P-I2の本体/試験/固定差分へ割り込まない。

**P-I3の追加所有は `src/store.rs` 内だけ**である。`RestoreTarget::check_media(&self, reference: &AssetRef, expected: &[u8]) -> Result<bool, String>` をcrate限定で追加し、publish_mediaの入力検証と保持parentからのreadonly leaf検証を共有する。trueは既存exact一致、falseは安全に確認した欠損、その他はErrであり、future publish権限を返さない。recheck→既存validate_asset_bytes→通常leaf/links=1/identity/長さ/exact EOF→Err時もrecheckを維持し、既知欠損assetsも同tokenで確認する。directory作成/write/temp/cleanupは0である。AfterReadの後段exact再読と失効条件は既存P-I3設計を共有し、別reader/任意path入口を作らない。作者は同fileおよび内包Windows adapterの専用cfg(test)だけを逐次所有する。既存P-I3一file、P-V五file、P-A三fileの総数は変えない。

check_mediaの追加受入は、(1) 正常exact再利用と安全なdirectory/leaf欠損の区別、(2) 同長破損・型違い・hardlink・読取不能・AfterRead改変Ok/Err・identity失効の拒否、(3) 全分岐のtree不変とcreate/write/rename/cleanup0である。native正常到達はP-I3の新専用lib caseで実測し、AssetStore既存試験で代替しない。P-I2、既存readonly/publish/memory、assets/外部宛先の影響回帰を維持する。新file・外部public getter・権限/FS対応変更が必要ならplannerへ戻す。

**P-Vの中間完成状態も受入対象**とする。private SourceFormatとpreview有無でlegacy本体より先にdispatchし、P-V段階ではv1/Noneだけ既存経路へ、v1/Someとv2/None・Someは副作用前Errとする。P-A完成後にSomeだけ新applyへ接続する。incoming=Noneをv2拒否の抜け道にせず、既存v1位置配列・公開field・media_count・legacy保存順の互換を保つ。SourceSeal/公開fields/current/旧metadata照合、guardをUI待機へ保持しないこと、同じbounded serializerの共有を設計§2どおり固定し、TSV同値だけでEntry全field不変を証明しない。

**P-V/Aの観測seamは設計§4のprivate署名を採用予定**とする。`prepare_with_observer`、`preview_with_hooks<O,Q>`、`apply_with_hooks<O,Q,C>` とPrepared/PreviewReady/BeforeStage/各AfterHistory・AfterMedia/BeforeMemory/AfterMemory/BeforeCommitの限定点だけを `src/backup/restore_prepare.rs` 内に持つ。observer Result保持→同token再検査→段階別seal後検査→Result反映をOk/Err両方で確認する。Qは実available_bytes成功後だけ受け、Q後もrecheck、取得Errから成功を作らない。Cは呼出し0/1と候補を観測して実Rへ転送し、偽Progress成功や最終検査後の新注入点を作らない。check_mediaのnative検証はI3、計画時のPresent/Missing・distinct(id,kind)/異length拒否・disk上限/不足/overflowはV、staging前再照合と最終R接合はAへ分担する。v1 manifest外参照を勝手に取込へ追加しない。共有helper/seamは独立Pre後だけ着手する。

**P-A実R中断fixtureは設計§5の自然なOS衝突案を条件付きで採用する。** 独立作者がpreview前から既存custom.tsvをWindows readonly handle/share_mode(FILE_SHARE_READ)で保持する隔離fixtureと、同内容lockなし正常対照を固定する。P-Aのstaging/memory完了→実R一回→専用pending発行→最初のmetadata置換失敗→旧deck/progress保持・pending exact残存を独立oracleで確認し、handle/Storage終了後の別process復旧までをP-Aの受入とする。通常読取/CAS成功を含め実到達を記録し、preflight停止・pending不在・fixture不成立は未到達である。P-M/旧metadataの読取と衝突handleが両立するかは未実測であり、限定Preで順序を確認してもruntime成功とはしない。archive名予測/sleep競合・R本体の追加fault口・新権限で救済しない。成立しなければ既存R成功だけでAを閉じず、追加接合をdesigner/planner/独立Preへ返す。

P-A作者の所有は既定 `tests/audio_history_restore.rs` とrestore_prepare.rs専用cfg(test)、本体所有はrestore_prepare.rs/backup.rsだけである。子process試験入口も同試験file内に収め、別production fileを増やさない。Rの詳細checkpoint/第三状態/unknownは既存R試験、P-Aは上記実R到達/中断/別process復旧を担当し、証拠を相互代替しない。staging前は全ledger不変、開始後は既存metadata/rootと追加object/temp/memory残存、intent後はRの既定責任を区別する。AfterMemory/BeforeCommitの同内容別backups差替えOk/Err・無変更Err/Okの既定oracleも残す。

P-I3、P-V、P-Aの各単位でdesigner/implementer/test author/reviewer=`gpt-6-astra/high`、test runner=`gpt-6.1-sol/medium`、固定planner/external-spec author=`gpt-6-astra/high` を明示する。親提供の対応可能一覧を継続し、指定値と実行metadataを区別する。難易度/危険は各高/最高である。保持handleとreadonly共有、preview後競合、実pending復旧の損失境界にAstraの設計・実装・独立oracle・レビューを割り当て、固定差分の実施をSolへ渡す既定理由を維持する。親モデル・skill・独立役・品質gateを変えず、不在を暗黙fallbackしない。

- [ ] 親が本所有判断を受領し、**check_mediaの追加設計とP-V/A接合・実中断fixtureを限定独立Pre**へ渡す。P-H再Pre PASSをこの新deltaの承認へ流用しない。
- [ ] P-I3は**P-I2独立Post・所有返却・完成API照合＋check_media限定Pre**後だけ開始する。P-VはP-M/P-I全体/P-H Post・所有返却・完成API接合＋P-V限定Pre後、P-AはP-V Post・接合＋P-A限定Pre後である。設計/計画だけの先行は本体/試験開始許可ではない。
- [ ] 各作者→最小API→非0件行動RED→本体→独立runner/Postを維持する。check_mediaはstore専用lib、Vは `cargo test --locked --test audio_history_restore_prepare`、Aは `cargo test --locked --test audio_history_restore` と各private lib filterを作成後に実在名/件数で固定する。V/Aの未実装Errを最終完成へ数えない。

required verificationは新caseに加え、I3は前述のP-I回帰、V/Aは既存v1/V3/E bytes・P-M/P-H・Rの変更影響回帰である。R接合は `cargo test --locked --test audio_history_restore_intent` と既存commit private caseを含む。source/試験EXE hash、observer/R/後検査の到達、RED→GREEN、失敗/ignored/未実行を固定し、Q注入と実disk不足を分ける。既定fmt/diff、独立Pre/Post、I10/Windows全体test/releaseを維持する。公開UI接続、C/I6の承認/停止/世代/揮発情報、実学習データ/外部送信、新依存/設定/権限/公開は対象外である。

未決は新deltaの限定Pre、P-I2以降の完了gate、readonly handle下での実R中断到達、新caseの実在filterである。次のhandoffは親承認後の **independent reviewer / `gpt-6-astra/high` による本deltaの限定Pre** であり、現在のP-I2編集を止めたり変更したりしない。本追補は計画/参照/文書検査のみであり、コード/試験実行・git操作・委譲は行わない。usage開始/終了counter・週枠・runtime metadataは引き続き未取得であり、親へ欠測として返す。

### I7: I2/3と独立した純粋比較の接合準備

2026-12-13、親からの限定訂正を受領し、[design-i0.md](design-i0.md) §2/7の共有crate責任を再照合した。前記のhost限定3file案を、**I7-core→I7-host** の2単位に訂正する。純比較の正本はpractice-historyであり二hostへ複製しない。親からdesigner/spec担当の確認として、選択済みTrial/Runを入力にpure比較を先行できるとの引継ぎを受領した。I3の保存/復元とI6の選択UIを待たず進められるが、未確定条件を既知の同条件へ混ぜず、出所・理由とともに個別保持する。

- [x] 親が設計・仕様確認と本訂正を独立確認した後、I7-core作者へdispatchする。designerはAH-AC11–13、tests.md AC11-a–d、design.md §10、design-i0.mdと既存DTOに基づく正確な入出力契約をhandoffする。新しい確認解除操作、良否採点、暗黙のRun選択規則は追加しない。
- [x] **I7-core（3file）**：実装者は `tools/practice-history/src/compare.rs` と同 `src/lib.rs` のmodule/export接合のみ、独立作者は `tools/practice-history/tests/compare.rs` のみを所有する。既存DTO・validate・manifest/lockは所有外。受入は (1) 既知の同条件と有効な確認だけを系列へ入れ、未確定/不一致/競合を理由・出所付きで個別保持、(2) UTC→保存順→TrialIdの安定順序と0/1/2件・再解析・trashの試行数/初回前回選択、(3) 欠測・単位・保存値を保持し自動良否を作らず、filesystem/UI/通信/時計/ID発行へ依存しない、の3条件である。手書き集合oracleの独立RED→実装→runner→Postを経て固定APIをhostへ渡す。
- [x] **I7-host（4file）**：coreの独立PostとAPI固定後、実装者は `src/audio_history/compare.rs`、`src/audio_history.rs` のmodule/export接合、下記限定の `src/audio_history/closure.rs`、独立作者は `tests/audio_history_compare.rs` を所有する。受入は (1) 選択済みTrial/Runと検証済み読取結果をcoreへ正確に投影、(2) 同じ手製fixtureでcore出力と一致し未確定条件・診断/確認出所を失わない、(3) 比較規則を複製せず保存/解析/通信を開始しない、の3条件である。原音再生、graph/table描画、再起動/backup実接続は後続受入へ残す。独立作者→最小API→独立RED→実装→runner→Postを行う。

2026-12-13限定所有delta：[compare-design.md](compare-design.md) SHA-256 `A2882BA9C22B775BDBD85E4A262683770BAC6BE25E00446185FDC1E8174BC5B9` に従いhostを4fileへ確定する。core設計Pre PASS、host P2は再確認中との親引継ぎであり、host本体は独立再確認PASS・親受領まで開始しない。closure.rsの所有は `ROOT_CAP` と `ReadSession::{trial, previous, original}` の `pub(super)` 化、およびprivate `session_budget_exhausted` のfalse初期化・観測専用accessor・accountの累積checked_add overflow/max_nodes/total bytes超過の3経路でtrueを記録する箇所だけである。個別cap・局所validate・decode/hash/I/O失敗ではflagを変更せず、reset口・外部公開・既存入口の新しい早期拒否を追加しない。既存HistoryLimits、個別cap、判定順、返却error、read_page/verifyの動作は維持する。個別cap拒否後の次Trial継続と累積予算到達後の停止を独立fixtureで分け、同hash再加算なし・exact上限成功を検証する。overflow経路は到達できない合成fixtureを実測成功とせず静的確認を区別する。

**新APIの行動RED取得順（core/hostの各単位で必須）**：独立作者が承認署名に対する試験ファイルと手書き期待値を先に作成する。API不在によるcompile失敗は準備状態として記録する。次に実装担当へ本体所有だけを渡し、設計済み公開型・module接合・必要な関数/メソッドの最小未実装stubだけを用意する。stubは固定Errまたは明示した未実装panic等の副作用なしの形とし、比較・読取・保存の本処理、fixture特判、成功値の偽装を入れない。作者へ戻してコンパイル/fixture前提成立・実在case非0件を確認し、期待する正常動作が未実装入口で失敗する独立行動REDをsource hash・失敗箇所とともに記録する。REDを得てから実装担当が本処理を実装し、固定期待値のGREEN→独立runner/Postへ進む。stubが遮る後段oracleは未到達と記録して実装後の到達を確認する。compile失敗・0件・fixture不成立をREDとせず、最終コードを実行せずにPASSと記載したり、最終GREENから過去REDを推定したりしない。core/hostの同じ所有・モデル割当を使い、別の公開fault口や既存上限変更を伴わない。

I7-coreの検証は `cargo test --manifest-path tools/practice-history/Cargo.toml --locked --test compare`、既存 `--test contract`、同manifestの `--all-targets --locked` と `cargo fmt --manifest-path tools/practice-history/Cargo.toml -- --check`。全体suiteが既実行caseを含むことを区別し、unique件数へ重複加算しない。I7-hostは `cargo test --locked --test audio_history_compare`、`cargo test --locked --lib audio_history::` と読取接合に影響する既存target `audio_history_closure` を実行し、root fmt/diffを確認する。新targetは作者完成後に `-- --list` で実在名と非0件を固定し、行動RED→GREEN、固定source/EXE hash、失敗/未実行を独立記録する。manifest/lock/DTO不変をdiffで照合し、変更が必要なら親/plannerへ戻す。I10全体gateは維持する。

並列作業は、親のhost buildまたは独立runner/レビュー中に、所有・依存・使用中artifactが重ならない独立作業を既存呼出枠内で行う場合に限る。host buildはpractice-historyの `src` を依存として読むため、同じcheckoutのcore本体変更は独立ではない。core本体編集はhostが参照しない固定checkout等で親が分離を確認した場合だけとし、分離できなければbuild終了まで待つ。一方、`tools/practice-history/tests/compare.rs` だけの試験執筆は別integration targetでありhostの依存compile入力にならないため、同fileが別runner/reviewerの固定対象でないことを親が確認すればhost試験中も独立である。この許可はテスト執筆だけであり、共有src・manifest/lock・使用中target/EXE/ログの変更や同じartifactを作る試験実行へ拡張しない。実行中のsource/target/EXE/ログとレビュー対象差分を変更しない。I3と `src/audio_history.rs`/closure.rsの所有が重なる変更も逐次化する。通常補助1役・親の独立確認後のdispatchを維持し、追加同時枠・artifact上書き・無調整並行書込を許可しない。

## 必須検証と証拠

Sは `cargo test --locked --bin wordweave5 i2_history_settings` と既存settings_edit/color_theme/conversation_trashの該当回帰、Cは `cargo test --locked --bin wordweave5 i2_history_chat` と既存chat_ui/chat_mediaの該当回帰である。作者が `-- --list` で実在名・予定件数を固定し、filter名の予定と実在を区別する。consumer確認に必要な `audio_history_save` および既存主要consumer `i2_history_main_consumer` のintegrationを合わせる。変更影響がある媒体export回帰は既定名で行い、通過済み無関係suiteを繰り返さない。

runnerは親が固定したcommit/dirty差分・source/試験EXE hash・case件数・RED→GREEN・失敗/ignored/未実行を記録し、期待値や本体を編集しない。reviewerはread-onlyで対象全保存経路、失敗時状態、既存oracle不変を独立確認する。作者/実装者/runner/reviewerを分離し、指摘は所有担当へ返す。新設計deltaがある場合は独立Pre後に着手し、最終Postを省略しない。

`cargo fmt --all -- --check`、`git diff --check` と、Windowsアプリdeliveryの `cargo test --all-targets --locked`、`cargo build --release --locked --bin wordweave5` を維持する。I10の独立crate tests、core-only tests、単独tool release、各crate fmtも [既定全体gate](implementation.md) のままである。S/C focused成功を全体gate/ET3提供/Windows実機受入の代替にしない。権限不足や条件不足の既存試験をPASSへ数えず、過去の個別昇格承認を流用しない。

## リスク・未決・handoff

保存時に画面とディスクで参照する履歴が異なる問題は、I2b-S と I2b-C の実装・独立検証・レビューで確認を終えた。[試験結果](save-resume-results.md)に再現条件と合否を記録した。

I7 の共有ライブラリと本体接続は[実装と独立検証](compare-results.md)を終えた。I3 は[統合の判定と参照の検証](backup-v2-results.md)から順に進める。専用の復元処理と画面は後続である。

本plannerはAGENTS、開発体制、KPI、planning-and-task-breakdown全文と参照DoDを読了した。文書のみのpath/差分検査を行い、本体試験は実施しない。指定model/effortは `gpt-6-astra/high`、runtime metadataとusage開始/終了カウンターは未取得、親子包含関係も未確認である。欠測は親の同一task記録へ渡し、推定で埋めない。

### I3-C限定追補：現行controller境界とI6の開始順（2026-12-14）

基準HEAD `8eed72b`。親からP-I2最終Post完了、P-I3作者進行中、P-H/V/A設計済みを受領した。暫定的には「I3-CがI6完成待ち、I6がI3/C1待ち」と読めるが、[I3設計](design-i3.md) §7/8がCに要求しているのはI6の**snapshot/停止境界の確定**である。I6本体完成を先行条件へ追加しない。一方、既存文書には現行controllerから安全に観測する具体契約がなく、C本体をそのまま開始できるとも判断しない。**設計依存を先行して解消し、現行controllerの接合と将来I6のworker実装を分離する**。I3全体/I5/C1完了後にI6本体へ進む既定gateは維持する。

現物根拠は `src/app/backup_ui.rs` の確認時検査が配色だけであること、`src/app/settings_ui.rs` のidleがsession/pending/recorderだけであること、`src/app/qwen_reading_ui.rs::close` がaudio_jobを外しruntime.shutdown_backgroundを呼ぶこと、`src/qwen_reading.rs` がgeneration/token/reapersを既に持つことである。現ReadingControllerは保存済みTrial/RunのI6 controllerではなく、ファイル冒頭にも録音/結果を永続化しない旨がある。現行のgeneration一致検査を、将来の `(TrialId, RunId, input hash, generation, Active)` 条件や保存済み結果採用へ読み替えない。`qwen_dialog=None`、cancel/abort発行、phase=Closed、UI非表示はいずれも実停止完了の証明にならない。P-I3のstore.rsは本判断で読んでいない。

**I3-P後の次の小単位はI3-C0「現行hostの復元前状態境界」**とする。実装対象は現行の処理・未保存情報を副作用なしに観測し、復元用のread-only状態と理由へ写像する接合までである。C0で新apply/exportのUI接続、確認画面描画、新しい取消し/破棄/再始動、履歴job/通信/永続Runを追加しない。将来I6用の表示DTOと停止/遅延結果失効の接合点はdesignerが契約として先行固定できるが、未導入のI6 backendをfake/no-op実装してReadyにしない。将来I6導入時には同じ境界へ実観測を接続し、未接続/未知ならfail-closedとする。

C0本体所有候補は `src/qwen_reading.rs` の現controller読取状態、`src/app/qwen_reading_ui.rs` の録音/再生/復号/結果の読取投影、`src/app/backup_ui.rs` のhost状態集約helperの3本である。作者は各file末尾の専用cfg(test)だけを逐次所有し、旧test・本体とは分離する。既存WordApp fieldsは親moduleから参照できるため、src/app.rsやstore.rsを便宜的に追加しない。閉じた処理のowner保持/停止ackに新field・他crate APIが必要な場合、この3本では不足するので**designerが最小追加所有と別単位をplannerへ返すまで本体着手不可**である。観測不能を0件で埋めてfile数を守らない。所有確定前の実装範囲は0であり、最初のhandoffは設計である。

受入は3条件に限定する。(1) 現行pending/batch/session/録音、Qwenのworker/reapers/復号/再生、未保存音声・結果・ink等、復元で失うか遅れて採用される状態を実ownerへ対応づけ、観測できたIdle/Busy/未保存とUnknownを区別する。Progressの退避対象draftと揮発データを混同しない。(2) 観測は取消し/clear/保存/解析/送信/cleanupを起動せず、source/target ledgerと未保存bytes・世代を保つ。閉じた後のowner不明・停止未確認はUnknownとして許可を発行しない。未知を永続的にReadyへ変換するreset口を作らない。(3) snapshotは過去時点の表示情報であり適用権限ではない。後続Cが確認前と適用直前に再観測し、世代/状態変化・Unknownを拒否できる契約を固定する。停止・遅延結果失効に必要なowner証拠を示せなければC0/Cを未完了のまま返す。

独立PreはC0の正確な署名・状態写像・未保存情報の範囲・close後を含むowner寿命・遅延結果の行先・Readyを裏付ける条件、既存controller非破壊、I6導入時の未接続拒否と所有fileを対象とする。runtime omissionsの `NotObserved {}` は診断値のまま維持し、restore適用許可と兼用しない。既存外部仕様AH-AC09/15/16を再利用するが、新しい自動取消し/未保存内容破棄/復元保証や利用者操作変更が必要ならspec authorへ戻す。PやI5の過去Preでこの新境界を合格扱いしない。

| 単位 | planner / external-spec author | designer | implementer | test author | test runner | reviewer | 難易度/危険・理由 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| I3-C0 現行状態境界 | 各 `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` | 高/高。既存ownerと停止未確認を扱うため契約/本体/独立oracle/PostはAstra、固定差分の検証はSol |
| 後続I3-C UI接合 | 各 `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` | 高/高。確認と直前競合・実保存返却を扱い既定割当を維持。所有精緻化前はdispatchしない |

両単位のモデル/effortは親提供の既定対応値を使用する。親モデル/独立性/役別skill/品質gateは変更せず、実行metadataは別記録する。plannerと外部仕様は固定Astra、外部仕様の新規執筆は現契約内なら非該当である。C0は画面描画非該当、後続UI担当だけ `wordweave-egui-ui` と既存controls/日本語・狭幅・拡大・keyboard検証を適用する。描画規則を本plannerで全文確認したが、今は画面変更を行わない。

- [ ] 親受領後、**designer / `gpt-6-astra/high`** が `design-i3-runtime-boundary.md` 一書だけを所有してC0署名・現controller閉鎖後の観測可能性・将来I6契約を確定する。入力は本節、design-i3 §6–8、design §6、P-V/A確定契約、上記現行controllerだけである。P-I3実装へ割り込まない。
- [ ] 限定独立Preと必要時planner所有精緻化を終え、**P-M/I/H/V/A全Post・所有返却**後にC0作者→最小API→行動RED→実装→独立runner/Postを行う。設計だけの先行は許容するが、P完了やC0可用性を推定しない。
- [ ] C0の停止/未知境界が成立してから後続Cのpreview/差分確認・直前再確認・実保存値採用を別設計/限定Preで接合する。確認前writer0、取消しledger不変、engine/POST0、未保存内容保全を既定どおり検証する。C0完成だけでC/I3/C1を閉じない。

C0のrequired verificationは新専用lib case（現controller）とbin wordweave5 case（host投影/集約）であり、作者が作成後に `cargo test --locked --lib <実在filter> -- --list` / `cargo test --locked --bin wordweave5 <実在filter> -- --list` で非0件を固定する。mock workerの取消し前後・遅延完了・未回収・未保存・観測不明・通常idleを独立oracleで分け、既存Qwen controller/close/バックアップ確認の変更影響回帰を行う。実録音/外部送信は使わず、mockの成功を物理停止へ拡張しない。source/試験EXE hash、RED/GREEN/未到達、fmt/diff、独立Pre/Post、Windows全体test/releaseとI10は維持する。

**blocking判定：現時点のI3-C新UI/apply接続はBLOCKED、I6本体もBLOCKEDである。** C側は現controllerの停止/観測契約・独立PreとP完了が未達、I6側はI3/I5/C1が未達である。I5c-2Lの独立crate展開OS5は親引継ぎどおり停止中として保持し、解消・再試行承認と扱わない。環境/権限/設定変更、sandbox迂回、外部実行依頼を追加しない。循環を避けるためI6本体を前倒ししたり、C1を部分合格へ読み替えたりしない。C0の先行設計は実装gateの解除ではない。

本追補だけを末尾へ追加し、既存参照・他節・未完了計画を保持した。検査は読取/文書照合だけであり、コード/試験実行・委譲・git書込はない。usage開始/終了counter・週枠・runtime model/effort metadataは未取得であり、親へ欠測として返す。

#### I3-C0-O：観測・owner追跡の4file所有（2026-12-14）

[C0初稿](design-i3-runtime-boundary.md) SHA-256 `00D1B6F1AA5C8194F7A65439B10B1D74FC76A1EBF6799EDE6EBAA0E34AAF9D8D` は指定値と一致した。§5の不足を受け、前節の暫定3fileを**C0-Oの4file**へ限定精緻化する。親提供scoutのAudioLoadJob Drop=cancel/別機会join、Recorder cancel=drop、Speaker Stop失敗可/Drop停止未確認という証拠を採用し、同調査は反復しない。現controller観測とhost寿命追跡を先に閉じ、媒体固有ackとhost全coverageは後続へ分ける。C0-Oの完了をC0全体/Ready成立へ読み替えない。

| file | C0-O本体の限定所有（作者は同file末尾専用cfg(test)のみ） |
| --- | --- |
| `src/qwen_reading.rs` | 初稿§3のread-only snapshot。既存worker/reapersの実完了・採用失効をownerと対応づけ、close/drop後の追跡へ渡す最小の保持/終了証拠接合。送信・取消しの意味、公開phase、remote停止保証は変更しない |
| `src/app/qwen_reading_ui.rs` | Qwen投影、既存開始/採用/明示close/引退時の登録とepoch更新、controllerとruntimeの終了証拠または未確認状態をhostへ移す接合。audio_job/recorder/speakerは存在・開始・owner喪失を記録するだけで停止ackを新設しない |
| `src/app/backup_ui.rs` | RestoreRuntimeEvidenceの型・owner別遷移・checked epoch・read-only集約。台帳を表示窓の寿命へ置かず、WordAppから保持する。新apply/export/UI描画へ接続しない |
| `src/app.rs` | WordAppのevidence保持fieldと全初期化、既存Qwen close/None化・アプリ終了経路からの同じ引退helper呼出し、必要な既存更新周期での終了証拠回収だけ。別controller/queue/常駐thread・全UI改修を追加しない |

全4本の本体/cfg(test)を逐次移譲する。第5fileを予備として自動付与しない。media.rs、media/speech.rs、tools/qwen-audio/src/audio_jobs.rs、store.rs、P系の本体、manifest/lockは所有外である。controller snapshotはlib/bin境界で必要なpub読取口だけとし、任意snapshot/Ready生成口を開かない。新規共有registryや全worker改修へ広げず、4本で成立しない具体箇所だけplannerへ返す。

受入は3条件である。(1) **初期idleの出所**：WordApp初期化から追跡開始し、C0-Oが実際に全開始点を覆うQwen ownerだけをNeverStartedとする。未観測の媒体/他ownerまで初期0にせず、既存処理を捕捉できない場合はUnknownで開始する。I6未搭載は明示coverageであり停止ackではない。(2) **寿命とABA**：開始/採用/引退の実遷移でepochとowner状態を更新し、dialog=None後もLive/Retiring/Unknownを失わない。保持taskの実終了と採用経路失効を確認した当該ownerだけをQuiescedへ移す。個数一致・Closed・Drop・shutdown_backgroundだけでは移さず、overflow/登録漏れ/保持不能はUnknownで保持する。(3) **非破壊観測**：snapshotは受信/poll/retain/join/cancel/clearを行わず、未保存bytes・世代・ledgerを保つ。遷移側の終了証拠回収と読取観測を分離し、既存closeの利用者動作・保存/破棄/通信の意味を変えない。媒体ack欠損は理由付きUnknownとして残る。

次はdesignerが**既存 `design-i3-runtime-boundary.md` だけ**を更新し、app.rsの全初期化/close経路を追加確認して、この4本内のexact型/署名、保持task/runtimeの移管・回収主体、epoch更新点、C0-01–05のO実施分と後続分を固定する。単にcontrollerをretainして媒体停止まで証明したとしない。通常idleの試験は「未起動が実証されたQwen分」と「全hostのReady」を明確に分ける。後者は媒体/その他coverageが未完なら未達である。

**限定Pre必須**：controller/runtime ownerの実保持または実ack、WordAppより短いdialog寿命からの移管、全開始/close/初期化経路、初期NeverStartedの根拠、epoch/Unknown保持、closeの既存意味不変、4file内の独立試験到達を確認する。保持方式がUIの待機/取消し/破棄手順や新しい保存保証を変えるなら本単位で決めず仕様へ返す。初稿の署名だけでは実装Pre完了にならない。

- [ ] designer / `gpt-6-astra/high` が上記限定追補を設計へ反映し、read-only reviewer / `gpt-6-astra/high` のPreを通す。設計はP-I3試験と独立して進められる。
- [ ] **P-M/I/H/V/A全Post・所有返却＋C0-O限定Pre**後に作者→最小API→行動RED→実装→独立runner/Postを行う。前節のlib/bin専用case・既存controller/close回帰、source/EXE hash・未到達記録・fmt/diff・全体gateを維持する。
- [ ] C0-O Post後、媒体固有ack/残coverageを別単位で設計し、plannerが実ownerとconsumerを含め各最大5fileへ割り当てて限定Preを行う。今回その本体所有/実行は付与しない。Unknownを解消する証拠が揃うまでC0全体・C接続を閉じない。

C0-Oの7役はplanner/external-spec author/designer/implementer/test author/reviewerが各 `gpt-6-astra/high`、test runnerが `gpt-6.1-sol/medium` である。親提供の対応済みexact値を維持し、高難度/高危険のowner寿命と独立oracleをAstra、固定対象の実施をSolへ割り当てる。既存仕様再利用につきspec新規執筆は非該当。後続媒体単位のモデルは同じ候補を維持するが、所有/契約未確定のままdispatchしない。親モデル・役別skill・独立性・品質gateは不変である。

**blockingは部分的に解消**した。C0-Oの計画上のfile所有不足は解消し、次の設計反映へ進める。C0-O本体はP完了/設計Pre待ち、媒体ack・全host Ready・Cの新UI/apply・I6本体は引き続きBLOCKEDである。I5c-2LのOS5停止、未測定/未取得usageも維持する。本追補以外の編集、src/store.rs読取、実装/実行/委譲/git書込は行わない。

#### P-V→P-A：過渡的Some oracleの限定移譲（2026-12-15）

HEAD `75b3e45`。[接合設計](design-i3-restore-preview.md) §1/5のSHA-256 `9DC009C066658EFBA84B61F1FE8EF0A5053E69175476D584E1CFA7ED94E2BEB2` を照合した。既定仕様はP-V段階の安全な未実装ErrとP-A段階の実適用を明確に分けているが、P-Aの外部prepare target所有が不足する。P-Aを**計4file**へ精緻化し、独立作者へ `tests/audio_history_restore_prepare.rs` の**P-Vで明示固定したv1/Some・v2/Someの正常fixtureに対する過渡的dispatch期待だけ**を追加所有する。既定本体2本、`tests/audio_history_restore.rs`、各専用cfg(test)は不変。外部仕様・公開API変更はなく、新規仕様執筆は非該当である。

| 条件 | P-V最終対象 | P-A最終対象 |
| --- | --- | --- |
| 正常v1 / Some preview | 副作用前Err、全ledger不変 | 実R適用成功、現履歴root保持、返却deck/Progressと再読値の一致 |
| 正常v2 / Some preview | 副作用前Err、全ledger不変 | 実R適用成功、手製期待union/root・全版/trash/媒体と返却値/再読値の一致。incoming=Noneの正当fixtureも既定どおり現root保持 |
| v1 / None、v2 / None、seal不一致・破損・容量等の負例 | 既定成功/拒否oracle | **不変**。Someであることだけを成功条件にせず、正常fixtureだけを移行 |

移行後の成功oracleは `is_ok()` だけでなく、実保存後の非履歴field/ai_calls日別max・日本語draftの予定memory退避、source不変・既存媒体保全・pending完了を既定P-A契約に照合する。外部prepare targetから実適用へ到達した結果を確認し、実R呼出し一回・実返値採用は既定private C転送試験と接合する。試験のためのpublic hookや偽R成功を追加しない。private試験だけの成功で外部2条件を省略しない。

- [ ] **P-V作者段階**で2条件を独立に識別できるcase ID/実在filterと該当assertを明示する。v1/None、v2/None、負例と同じ表駆動caseに含める場合も対象行とassert対応を固定する。P-V実装・独立runner/Postでは両SomeがErr/ledger不変である旧期待を実行し、source/test/EXE hash、実行case、旧期待全文とログを既存P-V引継ぎ証拠へ保存する。未実行証拠を先に存在扱いしない。
- [ ] **P-V Post・所有返却後**、親が固定証拠と2条件の変更範囲をP-A独立作者へ移譲する。作者がP-A設計の正常成功oracleへ置き換える差分を作り、独立reviewerがP-A限定Preで「承認済み段階遷移、旧証拠保全、2条件のみ、None/負例不変、厳密成功oracle」を確認する。P-V進行中/runner固定中に先行変更しない。関連fixture/helperの変更まで必要なら本追加所有を拡張せずplannerへ返す。
- [ ] **P-A本体着手前**、更新した両正常Some caseをP-V完成本体へ実行し、prepare/preview/fixture成立後に既定未実装Errで成功期待が失敗する行動REDを各々記録する。compile失敗・0件・fixture拒否・容量不足をREDへ数えない。最終保存後assertはこの時点では未到達として記録し、本体実装後に到達を確認する。初回REDを飛ばして最終GREENから推定しない。
- [ ] P-A実装後、独立runnerが `cargo test --locked --test audio_history_restore_prepare` と `cargo test --locked --test audio_history_restore`、既定private/影響回帰を固定差分で確認し、独立Postが旧P-V拒否証拠と新P-A成功証拠を対応づける。両段階の判定を保存し、旧Err期待を現行targetへ残してignore/feature分岐する、Ok/Err両方を許す、runtimeにより期待を切り替える処理は設けない。

P-Aのdesigner/implementer/test author/reviewerと固定planner/external-spec authorは各 `gpt-6-astra/high`、test runnerは `gpt-6.1-sol/medium` を維持する。難易度/危険は高/最高であり、永続化段階と独立期待の移譲はAstra、固定証拠の実施はSolという既定理由である。新規設計の全面再レビューは不要だが、上記限定Pre・独立RED/runner/Postを省略しない。fmt/diff、I10/Windows全体gate、P-H→P-V→P-Aの開始順、C/I6未決は不変である。

計画上の移行/所有不足は本追補で解消した。**実移譲はP-V Post待ちであり、現時点で作者変更やP-A開始を許可しない。** 次のhandoffは親がP-V作者へ2条件の識別・旧証拠保存条件を渡すことである。本plannerは関連文書だけを照合し本節を末尾へ追加した。本体/試験変更・試験実行・委譲・git書込はなく、既存本文・進行中P-H試験を保持した。usage/runtime metadataは未取得である。

#### P-V-T：既存V3のprepare拒否からの限定移譲（2026-12-15）

HEAD `e515f17`。[V検証設計](design-i3-verify.md) §1は有効v2のprepare拒否をR/P前の中間契約と明示し、[P-V/A接合設計](design-i3-restore-preview.md) §1/5はP-Vで厳格v2受理＋preview無しrestore拒否を要求する。読取時の接合設計SHA-256は `A9EF9E9CAC82CB78B6CFF8B102D63FFA9D933598D9B2D5AD7CA3ACD306EFE17C` である。旧V3試験SHA-256 `A89C6417BBB1DB535C959E543BF9D2E73E932966B7A68EF9BB5DDC8D91BA08A0` の `legacy_prepare_remains_v1_only_and_legacy_export_refuses_history` だけが、このP-V正常受理と両立しない過渡的期待である。設計済み段階遷移を試験所有へ反映し、仕様/品質gateを変更しない。

**先行作者単位P-V-T（1file）**を設ける。独立作者は `tests/audio_history_backup_v2.rs` の当該1ケースを、意味に合う名前へ変更し、prepare部分だけを「同じ手製v2 fixtureのverify_v2成功→prepareの厳密成功→previewを付けないrestoreの副作用前Err」へ移す。既存Bundle/empty_history・全共有fixture/helper、legacy export拒否assert、source/近傍hostを含む既存最終ledger不変assertは保持する。必要な復元先はこのケース内だけの別隔離Temp/Storageとし、既存Bundle配下へ新fileを置かない。Storage初期化/lock取得による変化をrestore副作用と混同せず、初期化済みbaselineと解放後の同じ全directory/file bytesを照合する。実データや本体helperで期待値を作らない。冒頭の「Storageなし」という試験説明はこの1ケースの隔離target例外だけ最小訂正できるが、他case/共通helperへ所有を広げない。

P-V本体/新規試験の既定5fileは変更しない。P-V-Tは別の作者所有で逐次返却し、P-V実装者にはこのfileの編集権を渡さない。作成中の `tests/audio_history_restore_prepare.rs` / restore_prepare.rs専用試験を変更しない。P-V-Tは**期待移譲とRED引継ぎの小単位**であり、REDのまま機能完了/独立Post合格とはしない。P-V実装後の固定対象検証でP-V-TもGREEN/独立Postへ接合してからP-V全体を閉じる。

受入は3条件である。(1) 同じ有効v2 fixtureを完成V3 validatorで実検証し、prepareが予定deck/Progress/媒体数を返すことを手製fixture期待に照合する。単なるis_okやversion条件だけの緩和で終えない。(2) そのPreparedはpreview無しであり、正当な初期化済み復元先へのrestoreをErrとして、source/近傍host/target/current memoryの不変と未適用を確認する。fixture不成立・壊れた復元先・恒常write-blockによる拒否を代用しない。prepareの読取ledgerもrestore前に照合する。(3) 同じ履歴付きfixtureへのlegacy export拒否と旧全ledger不変を維持する。取込historyを捨てたlegacy復元成功、Ok/Err両許容、ignore/feature/環境分岐による期待切替、旧負例の削除は不可である。

- [ ] 親が旧V3の当該case本文・source/test hash・既存runner/Postとlog所在を固定し、旧拒否が当時の契約に合格した証拠を保存する。[V3結果](backup-v2-results.md)と `logs/i3-v3-runner` 等の既存証拠を参照し、欠測を推定で補わない。旧試験を現行targetへ二重に残して無効化する必要はない。
- [ ] 独立作者がP-V-Tの限定差分を作り、reviewerが**限定Pre**で段階遷移、1ケースだけの変更、同じsource fixture、隔離targetのbaseline、export/ledger保持、未確認適用拒否の実到達を確認する。新仕様/全設計レビューは不要だが、この期待変更を実装者の裁量にしない。
- [ ] P-V本体実装前の固定コードで、既存verify_v2成功とfixture成立後にprepareの旧v2拒否で正常受理期待が失敗する独立行動REDを記録する。後続restore拒否/export/ledgerはこの時点で未到達ならそう記録し、旧証拠を新実行成功へ流用しない。必要なら作者が同じfixtureの準備/validator成立を独立確認する。compile失敗・0件・fixture拒否をREDとしない。
- [ ] P-V実装後、runnerが新実在名を `cargo test --locked --test audio_history_backup_v2 -- --list` で固定し、当該caseと同target全体、既定 `audio_history_restore_prepare` / private case、v1互換の `audio_history_backup` を検証する。新正常受理、preview無しrestore拒否、旧export拒否、全ledgerの到達を確認し、独立Postで旧V3→新P-Vの証拠を対応づける。P-V-Tの変更を読取依存に含めるがP-Vの第6編集fileにはしない。

P-V-Tのplanner/external-spec author/designer/implementer/test author/reviewerは各 `gpt-6-astra/high`、test runnerは `gpt-6.1-sol/medium` を既定対応値として明示する。designerは既存契約再利用、implementerは本単位の本体変更なしで未dispatch、spec新規執筆も非該当である。難易度/危険は中/高であり、永続化前後の独立oracleはAstra、固定実施はSolへ割り当てる。P-V本体は既定5fileと役割を使い、親モデル・役別skill・独立性・fmt/diff・I10/Windows全体gateは維持する。

**類似caseの照合**：`tests/audio_history_backup.rs::b03_prepare_rejects_wire2_root_with_correct_hash` は `legacy_bundle(..., manifest_version=1)` にroot付きProgressを入れる負例であり、有効v2目録の拒否ではない。このcaseと未知/重複/破損のprepare拒否は変更しない。`src/backup.rs` と `src/app/backup_ui.rs` のprepare拒否もprogress破損後の負例である。作成中P-V新規試験を除く既存backup関連検索では、他の有効v2 prepare拒否を確認していない。PSSA等の過去期待値は無関係であり対象外である。

次のhandoffは親受領後の**P-V-T独立作者 / `gpt-6-astra/high`**である。親が同fileの使用中runner/レビューとの非競合を確認し、既定P-M/I/H Post条件とP-V本体着手前の順を守る。P-AのSome 2条件移譲は前節のままで、このpreview無し拒否はP-Aでも維持する。本plannerは本節だけを追加し、本体/試験変更・実行・委譲・git書込は行わない。usage/runtime metadataは未取得である。

#### I3-C0-D暫定追補：音声読込ジョブの停止証拠を先行する（2026-12-15）

HEAD `d4d968a9a319985be475125051a4f70866df77c2`。親よりP-M/I/H/V/AとC0-OのPost完了を受領し、[結果末尾](backup-v2-results.md)のC0-O通常/早期119件成功・媒体停止未確認を照合した。親が実行中のWindows全体test結果は本追補時点では未取得である。[境界設計](design-i3-runtime-boundary.md) §5/7と本計画のI3-C/C0-Oを再利用する。**次の一単位をI3-C0-D「QwenDialog由来AudioLoadJobのローカル終了証拠とhost観測」とする。これは追加設計前の暫定計画であり、署名・証拠寿命・独立試験経路を設計/限定Pre後に本節へ追補してから本体をdispatchする。** 作業リストも本節に置き、既存未完了plan/todoは変更しない。

現物根拠：`tools/qwen-audio/src/audio_jobs.rs` は実 `JoinHandle<()>` をregistryに保持し、jobのDropはcancel要求だけである。完了handleのjoinは次のstartまたは終了時shutdownで行う。`try_take` は結果を消費しreceiverを外すため観測口ではなく、結果受信だけでもthread終了とは限らない。host側 `select_audio` / `poll_audio` / `stop_media` はjobを外す前にAudioLoadの喪失を記録し、台帳は媒体のsticky lossを保持する。この一経路には実handleという終了判定の基礎が既にあり、録音のdevice解放、再生のStop失敗・Drop保証とは独立に分割できる。したがってDを先行する。録音/再生を同単位へ入れて停止の意味を共通化しない。

**完了境界と除外。** Dは、登録した各loadの開始・結果未採用・取消要求・job破棄後の終了待ち・実終了を識別し、dialog消失後も同じloadの証拠をhostへ残すところまでである。新しい取消し/待機UI、結果自動採用、音声保存/破棄、restore/export接続、録音/再生、Tokio runtime終了、他画面の全coverage、I6を含まない。共有qwen-audio APIの既存GUI/終了処理との互換は必要だが、別hostの台帳導入まで拡張しない。decoder内部の改修、manifest/lock、権限・設定・harness変更も所有外である。

| file（計4本） | 追加設計後の本体所有上限。作者は同fileのD専用cfg(test)だけを先行/逐次所有 |
| --- | --- |
| `tools/qwen-audio/src/audio_jobs.rs` | load固有のopaque読取witness、実handle/回収済み証拠の寿命、既存registry/start/try_take/cancel/Drop/shutdownとの最小接合。取消しと終了を別状態にする |
| `tools/qwen-audio/src/lib.rs` | hostが必要とするopaque読取型のre-exportだけ。任意終了値・テスト専用constructor・新公開mutatorは追加しない |
| `src/app/qwen_reading_ui.rs` | 各loadの開始時登録、結果採用/破棄・置換・close/Drop時の証拠移管、read-only投影。既存録音/再生や表示・操作の意味は変更しない |
| `src/app/backup_ui.rs` | Qwen ownerとload identityを対応づけて保持し、既存collect_finishedとsnapshotへ接合。AudioLoadの追跡済み待機と証拠喪失を分離する |

`src/app.rs` は既存collect_finished呼出しを再利用する読取依存であり編集所有に加えない。`src/qwen_reading.rs`、`src/media.rs`、`src/media/speech.rs`、decoder backend、store/P系、既存試験共通fixtureも所有外である。4本で成立しなければdesignerが具体的不足をplannerへ返し、最大5本の別判断または再分割を行う。予備第5fileを自動付与しない。共有fileの本体/試験は同時編集せず所有返却してから次役へ渡す。

**追加設計で固定する事項。** 既存設計へのD追補だけをdesignerが所有する。opaqueなload identityとwitnessのexact API、実handleの保持主体、次start/終了時join後も読める終了証拠、host移管の失敗/借用不能/重複/overflow、result採用経路の失効、開始・完了・回収のepoch更新点を確定する。cancel発行、receiver切断、sender送信済み、job=None、Drop、期限切れのいずれも終了ackにしない。実handleのis_finishedまたはjoin完了に結び付いた証拠と、採用待ち/採用失効を別軸にする。終了済みを毎frame無制限に再走査せず、未確認loadだけを回収対象へ残す。

現在の `media_owner_lost[AudioLoad]` を成功時に一括clearする設計は禁止する。**最初から登録/移管できたloadのRetiringだけを、そのidentityの終了証拠で解消**できる状態に分ける。登録漏れ、過去owner喪失、既存sticky coverage-loss、Recorder/Speaker、runtime終了未観測は残す。C0-Oの初回引退DTOも書き換えない。同時に旧loadが引退し新loadが動く場合と、同個数ABAを個別に追跡する。start失敗はworker未生成の証拠がある場合だけその事実を記録し、返値Errだけで未起動と推定しない。

`audio_jobs.rs` の「load返却後にchild/pipe/temp cleanup済み」というコメントだけでは子decoderまで停止した保証を確定しない。designerは `audio.rs` → `audio_backend.rs` の正常/エラー/取消し/panic時の所有終了を必要箇所だけ照合する。Dのackが証明できる範囲をローカルload threadと下位owner別に明記する。下位owner終了の証拠が不足すればその成分はUnknownのまま、追加改修は別単位へ返す。停止確認のために既存cleanup/取消し方式やUI待機を変える提案が必要なら、D本体に混ぜない。

受入は次の3条件である。

1. **終了と採用の区別（C0-01/03/05）**：開始、cancel直後、終了前、finished未受信、受信/採用後、置換/close/Drop後、panic、start失敗を区別する。jobが消えても終了待ちは残り、同identityの実終了と採用失効/完了の両方が確認されたload成分だけ停止済みとなる。誤登録・保持不能・ABA・overflowはfail-closedである。
2. **既存挙動と保全（C0-02/04）**：観測はtry_take/poll/join/cancel/shutdown/clear/saveを呼ばず、receiver、取消状態、未保存raw_audio/結果/確認内容、日本語draft、ink、ledgerを変えない。既存選択の取消し `select_audio(None)` は不変、既存の選択変更/closeが行う破棄は元の順序・意味を維持し、観測のための新しい破棄/採用/送信を追加しない。復元による保全済みとも記録しない。
3. **hostへの実接合と限定完了**：production startからwitness登録→dialog消失→既存collector→read-only snapshotまで到達し、旧load完了が新loadや別ownerの終了を証明しない。host全Readyは依然未成立であり、媒体/他owner/runtimeの残Unknownを保持する。ライブラリ単体のfake終了だけでhost完了としない。

| 単位 | planner / external-spec author | designer | implementer | test author | test runner | reviewer | 難易度/危険・選定理由 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| I3-C0-D | 各 `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6-astra/high` | 高/高。crate間のowner寿命・取消し/採用競合・証拠の取り違えを扱う設計/本体/独立oracle/レビューは既定Astra、固定差分の実行は既定Sol |

親が両exact model/effortの呼出対応を確認済みである。起動引数で明示し、runtime metadataとは区別する。役別skill/独立性/親モデル/品質gateは不変で、利用不能ならblockerである。AH-AC09/15/16と既存C0契約内では外部仕様新規執筆は非該当。新しい待機・自動取消し・音声破棄/保存保証・操作変更が必要になった時だけ固定spec authorと独立仕様レビューへ戻し、利用者判断の具体的境界を親へ示す。現時点で追加判断を要求しない。

- [ ] **D設計→限定Pre→計画精緻化**：親承認後にdesignerへ上記一書を渡す。reviewerは4fileでの実handle/witness寿命、全開始/消失経路、取消し/既存UI非変更、下位owner保証の限界、sticky Unknown、独立試験の到達口を確認する。型が存在するだけの設計では本体へ進めない。
- [ ] **作者→最小API→独立行動RED**：P/C0-O所有返却・D限定Pre・親の全体検証状況確認後に作者へ移譲する。qwen-audio側は既存private `start_with` と隔離registry/channel/latchで終了前後を制御する。hostは実AudioLoadJobからのopaque証拠受渡しと既存collect_finishedを通す専用caseを持つ。crateを越える試験口/最小APIの所有・必要性を設計で確定し、public偽ackやsleep依存を追加しない。compile失敗・0件・fixture未成立はREDに数えず、未到達assertを明記する。
- [ ] **実装→独立runner/Post**：固定source/test/EXE hash・非0件一覧・ケース対応で新D、既存audio_jobs、C0-O/controller/close、通常/早期hostの影響回帰を検証する。取消し前後・結果送信とthread終了の間・旧load残留中の新load・完了済みregistry回収後・未bind/二重close・観測非破壊を独立oracleで分ける。終了後の合成worker/fixture残留と未確認範囲を報告する。

required verificationは `cargo test --locked --manifest-path tools/qwen-audio/Cargo.toml --no-default-features --features windows-credentials --lib audio_jobs::`、hostの `cargo test --locked --bin wordweave5 <D実在filter>` と同じfilterの `--features early-trial`、影響する既存C0-O lib/bin filterである。新filterは設計/作者が確定し、実行前に各 `-- --list` で非0件を固定する。独立crateの環境前提が不足すれば明示して止め、host試験だけで代替合格にしない。fmt・対象diff、独立Pre/Post、I10とWindows配布時の `cargo test --all-targets --locked` / `cargo build --release --locked --bin wordweave5` は維持する。親の現在の全体実行はC0-O時点の証拠であり将来D差分の検証ではない。mock/合成WAVの成功を実機マイク・player・外部decoder全停止へ拡張しない。

**未決と次handoff。** I5c-2L独立crate展開のアクセス拒否OS5は停止のまま、I6接続/本体・全host Ready・後続C UI/applyは未決/BLOCKEDを維持する。D完了後に録音、再生、runtime/他coverageを別単位として選定する。今の次handoffは**designer / `gpt-6-astra/high` に境界設計§5/7へD限定追補を依頼すること**であり、実装者への直接dispatchではない。本plannerは本節だけを追記し、文書参照/現物/末尾差分を静的確認する。コード/テスト変更・実行・build・設定変更・委譲・git書込は行わない。usage開始/終了counter、週枠、返却runtime model/effortは未取得であり、親への計測引継ぎでは欠測とする。

#### I3-C0-D-T：設計Pre後の既存1試験移譲と採用整合（2026-12-15）

HEAD `d4d968a`。[D設計](design-i3-runtime-boundary.md) §8のファイルSHA-256 `9FCD2470A9BEADC14CEF76928D80E5D148344A7440EDAA874398658A22B1BDDE` を照合し、限定Pre通過を親から受領した。前節の設計待ちを本精緻化で更新する。本体は既定4fileのまま、exact API/real worker・witness・host登録・試験seamは§8.2–8.6を採用する。**独立作者にだけ、qwen_reading_ui.rsの既存 `c0_qwen_owner_tests::c003_real_decoder_start_then_close_keeps_media_loss_even_with_empty_task_set` 1件の期待移譲を追加所有する。** D-TはD内の試験移譲工程であり別機能の完成単位ではない。実装者は当該期待・旧試験・共通fixtureを変更しない。

旧caseの存在しない一時path、実 `select_audio` によるjob生成、epoch進行、close→Drop、初回DTO保全、owner非Quiescedを維持する。変更対象は「実loadのcloseなら常にlegacy media_lost[1]=true」というC0-Oの過渡的期待だけである。Dでは同じfixtureについて、**production登録で同一identityの実witnessが台帳へ保持され、実thread FinishedとDiscardedが確認され、当該追跡済みloadにlegacy lossを新設せず、decoder_stop_unobservedとowner非Quiesced・初回DTO不変が残る**ことをすべて求める。意味に合うcase名変更とD専用helper利用は許容するが、旧C0-O共通probe/fixtureや他caseは変更しない。単なるassert削除、手動登録したfake ownerでの代用、条件付き期待、Ok/Err両許容、ignore、全体Unknownだけの成功判定は禁止する。generic未追跡media loss、Recorder/Speaker/runtime/過去coverage lossの既存拒否は不変である。

**Pre勧告のreceiver/disposition整合をD03/D04の必須受入へ加える。** 同identityの実receiver証拠について、AdoptedにはConsumed、DiscardedにはConsumedまたはDroppedを要求する。Openとterminal（Adopted/Discarded）の組合せ、AdoptedとDroppedの組合せはUnknownを保持し、当該loadをQuiescedへ確定しない。Finishedだけやcancel_requested=trueだけでは採用完了を証明しない。Awaiting/Handlingはreceiver=Consumedでも未採用として扱う。独立作者は実job/実witnessを用いた正常組合せと、private host試験内での不一致注入を別caseにし、collector/snapshot双方で誤確定とUnknown解除がないことを確認する。public偽receiver/終了値の生成口は追加しない。

thread Finishedを先に回収した後でも、後続の実receiver終端とdispositionを同identityで照合できる証拠を保持する。Finished時点のOpenを固定して永久に正常terminalを拒否することも、witness回収後にhost enumだけを信じて成功扱いすることも不可である。毎frameの終了確認集合と、後の採用整合確認に必要な読取証拠の寿命を区別する。最小API/実装handoffはこの条件を含める。§8の保持方式に追加設計が必要ならdesignerへ限定返却し、本体側の推測で契約を緩めない。

- [ ] **旧証拠固定→作者移譲**：親が変更前のcase全文/名前、source/test hash、C0-Oの119件runner/Postとログ所在（`logs/i3-c0o-runner` 等）、対象EXE/listとの対応を固定する。既存成功は当時の契約の証拠として保存し、未取得artifactを推定しない。使用中runner/レビューの所有返却後、独立作者へD専用試験と上記1caseを渡す。追加fixture/helperまで旧共通部変更が必要ならplannerへ戻す。
- [ ] **期待差分の限定Pre→最小API→行動RED**：reviewerが同fixture・1case限定・旧証拠保全・厳密な登録/停止/保全oracle・receiver整合を確認する。作者による最小API不在のcompile失敗は「接合待ち」でありREDではない。所有返却後に実装者が設計内の最小API/private seamだけを接合し、独立作者/runnerがfixture成立と実start到達を確認して新期待の失敗を取得する。旧本体が残すlegacy loss、登録未実装、またはfixture成立後の未実装境界を区別して記録し、後段未到達assertを列挙する。0件、fixture不成立、deadline超過を目的の行動REDへ読み替えない。本体完成後のGREENからREDを推定しない。
- [ ] **実装→独立runner/PostでDへ統合**：D01–04に加え移譲caseを通常/early-trial双方の実在名・非0件一覧で固定し、新caseと既存C0-O target/影響回帰を実行する。同identityの実終了・receiver/disposition整合・legacy loss非新設・下位decoder Unknown・owner非Quiesced・初回DTOの全assert到達とsource/test/EXE hashを記録する。Postは旧C0-O成功とDでの厳密期待を対応づけ、未追跡/不一致の既存拒否が残ることを確認する。D-T単独のREDや限定Preを機能完了にせず、D全oracle・runner/Post成立までDを未完とする。

本D/D-Tの7役はplanner/external-spec author/designer/implementer/test author/reviewerが各 `gpt-6-astra/high`、test runnerが `gpt-6.1-sol/medium`。難易度/危険は高/高であり、停止と採用の独立証拠・過渡的期待の移譲をAstra、固定対象の実施をSolへ割り当てる既定理由を維持する。外部仕様新規執筆は非該当、親モデル・役別skill・独立性・fmt/diff・I10/Windows全体test/releaseは不変である。下位decoderはWAV/不存在pathでもUnknownを保持し、実worker終了を物理decoder停止へ拡張しない。I5c-2LのOS5、I6、host全Ready、後続C接続は未決のままである。

次handoffは**親による旧証拠固定と所有確認後、独立作者 / `gpt-6-astra/high` へD設計§8・本追補・限定Pre勧告を渡すこと**である。本担当は計画末尾だけを精緻化し、文書/hash/現caseを静的照合した。後続試験/実装・試験実行・build・設定変更・委譲・git書込は行っていない。usage開始/終了counter、週枠、runtime model/effort metadataは未取得として親へ返す。

#### I3-C0-R暫定追補：録音の解放証拠と採用状態（2026-12-15）

基点 `c7c0dfa1c949efc7a263a691fde09a5f3e13ea14`。親よりD/D-Tの限定Post合格を受領し、[結果末尾](backup-v2-results.md)の通常70・早期71・独立8＝149件成功と前後照合を確認した。I5c-2Lの38件・独立Post合格（`df0739c`）も親から受領し、前節のOS5停止記録は過去状態となる。現在の全体test/releaseは親が実行中で、本追補では未判定である。Dはload threadに限定した合格であり、decoder/録音/再生/runtime/他coverage、host全Ready、C接続とI6は未完のままである。

**次の一単位はI3-C0-R「QwenDialog由来Recorderの解放証拠とhost観測」とする。** 現物では `src/media.rs::finish_with_warning` がstream破棄後に音声・警告を読む一方、`cancel` はself破棄、Qwenのfinish/cancel/closeはすべてRecorder喪失を記録している。録音は評価用原音の生成経路であり、正常終了と音声採用を結ぶことで、常にUnknownを残す現状から一成分を実証可能な判定へ進められる。これは現物に基づく優先順位であり、利用頻度の実測比較ではない。Speakerはsnapshot内poll、非同期合成とMediaPlayerの別owner、stop/Close失敗を扱う必要があり、runtimeはshutdown_background後の別の終了契約、他coverageは多数の採用先を要する。いずれもRへまとめない。

**暫定範囲と所有（本体3file、M、高リスク）。** designerは [境界設計](design-i3-runtime-boundary.md) 末尾のR追補だけを所有する。実装者は `src/media.rs` のRecorderと必要なprivate証拠、`src/app/qwen_reading_ui.rs` の録音開始/finish/cancel/置換/close/Dropへの登録・採用接合、`src/app/backup_ui.rs` のRecorder identity別証拠と既存collector/snapshotへの接合だけを所有する。独立作者はこの3file内のR専用cfg(test)だけを逐次所有する。既存試験の期待移譲が必要ならcaseを特定してplannerへ戻す。本体と試験は所有返却後に交代する。`src/app.rs` / `src/app/chat_media.rs` の共通Recorder consumerは読取依存・影響回帰対象であり編集しない。新file・第4file・依存/lock更新・backend差替えは自動許可しない。

**設計で先に確定する事項。** Cargo.lockのcpal 0.15.3と実際のWindows backendを必要箇所だけ照合し、stream解放、callback終了、device解放のうち何をproduction証拠として主張できるかを分ける。コメント、drop呼出し直前、pause成功、録音時間停止だけをackにしない。開始途中のErr/構築済みstreamの解放、finishのencode失敗・警告付き部分音声、cancel/Drop/unwindを含むopaque identity/witnessの生成と終端を固定する。既存stream解放後にだけ証拠を確定できる形を選び、Drop追加による部分move制約や二重破棄を設計で解消する。観測はread-only、採用状態は音声受入/破棄の既存遷移側、epochは同identityの実遷移だけで更新する。Recorder APIの既存返値・警告・部分音声保持・pause/resume・上限と他consumerの動作を保つ。共通コード整合は高リスク審査対象である。

未追跡/誤登録/借用不能/overflow/証拠喪失はfail-closedとし、過去のRecorder lossを一括clearしない。開始から追跡した同identityの解放と採用終端だけを照合する。Dのdecoder Unknown、Speaker/runtime/他owner、初回引退DTOと既存揮発内容理由を保持する。CPALの実終了根拠または独立試験経路が成立しなければ設計blockerとして親へ返し、fake ackや恒常Unknownの追加だけでR完成にしない。

受入条件は3点である。

1. **C0-01/03/05、AH-AC09/15**：開始・途中失敗・finish成功/失敗・cancel・置換・close/Dropを実所有経路へ接合し、解放前/後と音声採用/破棄を区別する。旧録音終了が新録音・他ownerを終了扱いにせず、未追跡/不整合はUnknownを残す。
2. **C0-02/04、AH-AC16**：観測によるpause/stop/受信/採用/保存/破棄/送信は0。警告付き部分音声を含む既存返値、raw_audio/結果/確認、日本語draft/ink/ledger、初回DTOと非対象Unknownを保持する。既存ユーザー操作の順序・意味を変えない。
3. **本体接合**：実Recorder境界の証拠がQwen登録→消失→既存collector→snapshotへ届く正例と、解放未完/証拠不一致の負例を持つ。private seamの合成試験と実Windows backendの根拠・実機受入を分け、mockから物理マイク停止やhost全Readyを主張しない。

| 単位 | planner / external-spec author | designer | implementer | test author | test runner | reviewer |
| --- | --- | --- | --- | --- | --- | --- |
| I3-C0-R | 各 `gpt-6-astra/high` | `gpt-6.3-astra/high` | `gpt-6.3-astra/high` | `gpt-6-astra/high` | `gpt-6.1-sol/medium` | `gpt-6.3-astra/high` |

親提供の利用可能exact ID/effortから選定した。設計/本体/独立レビューは共通Recorderの破棄順・callback寿命・複数consumer整合という高リスクを扱うためAstra/high、独立作者は既存C0と音声保全oracleの継続性から固定済みAstra/high、独立runnerは期待値を変えず固定証拠を実施するSol/mediumである。モデル名から実測品質を推定した選定ではない。新外部仕様は既存AH-AC09/15/16とC0の再利用により非該当であり、新待機・自動取消し・音声破棄/保存・操作変更が必要なら固定spec authorへ戻す。親モデル/effort・役別skill・独立性・品質gateは不変、利用不能はblockerである。実行metadataは起動指定と別記録する。

- [ ] **designer→限定Pre→計画精緻化**：親受領後、上記3fileの契約・正確な署名・証拠寿命・独立seamと既存consumer影響をR設計へ固定する。reviewerがCPAL根拠、解放前ack不能、採用独立性、既存音声保全を確認する。設計/限定Pre受領後に本追補の所有・filter・未決を確定し、本体dispatchへ進む。
- [ ] **作者→最小API→独立行動RED→本体**：親の進行中全体検証と使用中source/artifactの所有返却後だけ着手する。channel/latch等で解放前後を制御し、開始Errを未起動へ読み替えない。compile失敗・0件・fixture不成立をREDに数えず、未到達oracleを記録する。共有fixture/既存期待値は実装者が変更しない。
- [ ] **独立runner→Post**：新Rの実在filterを `cargo test --locked --bin wordweave5 <確定filter> -- --list` で非0件固定し、通常/`--features early-trial`双方で実行する。既存 `media::controls_tests`、C0-O/D、変更が影響する録音consumer/early-trial録音禁止の実在caseを設計/作者が確定して回帰へ含める。source/test/EXE hash、前後一覧、RED→GREEN、失敗/除外/未実行/残留を固定し、作者/実装者と別runner・read-only reviewerが判定する。

required verificationは上記focusedに加え、既定fmt/diff、I10、Windows全体 `cargo test --all-targets --locked` / `cargo build --release --locked --bin wordweave5` を維持する。親の現在の全体検証を将来R差分の証拠へ流用しない。実学習データ・実音声の無断収録、外部送信、実機受入のmock代用、restore/export/UI接続、I6、設定/権限/harness変更・公開は対象外である。

**次handoffはdesigner / `gpt-6.3-astra/high` へのR限定設計である。** 未決はCPAL終了保証の到達範囲、opaque証拠/失敗経路と独立seam、既存試験移譲の要否、親の全体gate結果である。設計/Pre後の精緻化まで実装を開始しない。本plannerは本追補と参照/差分検査だけを担当し、未完のplan/todo・共有編集を保持した。コード/試験実行・build・再委任・git書込はない。KPIの開始/終了counter・週枠・runtime metadataは未取得であり、親へ欠測として返す。

**R設計Pre後の確定（2026-12-15）。** [設計§9](design-i3-runtime-boundary.md) のSHA-256 `3003B081001F51440B1CA23050F31056FB02669A506809C25C3F6615E7F98537` を照合し、限定独立Pre PASSを親から受領した。前記の設計/Pre待ちは解消し、3file所有、RecorderAttempt/RecorderStream/両CallbackGuard、identity別host証拠、private TestInput seamを§9どおり確定する。**既存期待の移譲は不要**であり、作者はR専用cfg(test)/fixtureだけを所有する。`app/audio_controls.rs` も共通consumerの読取依存・影響回帰対象であり編集所有へ加えない。新規仕様は非該当、親のWindows全体試験は進行中である。

CPALのTerminate送信失敗時にはjoinへ進まない。ローカル解放の確定は同streamのDrop正常復帰と入力・障害両closureの呼出し不能証拠の積に限定し、片方のguard残留、panic/証拠欠落は未完/Unknownを保持する。両guard消失から無条件thread join・全handle解放・物理マイク停止を推定しない。これらの未確認範囲、他client、D/再生/runtime/他coverageとhost全Ready未成立は残す。正常build拒否とplay後失敗、部分音声・警告、finish失敗、直接Drop/unwindの境界は§9のまま、Recorder本体にDropを追加して部分moveや既存consumerを壊さない。

**Pre勧告をR01の必須oracleへ追加する。** TestInputを通す実Recorderのpause失敗では入力ゲートが再開し、resume失敗では停止ゲートを維持して再試行できること、成功時に既存試料を保持して停止中の試料を追加しないことを確認する。play/pause呼出し数と試料を独立fixtureで照合し、witness/snapshot/host観測の繰返しによる追加呼出しは0とする。TestInputだけの直接呼出しで実Recorder経路を代替しない。既存部分音声/警告・30秒上限・開始watchの回帰も維持する。

- [x] R設計・限定Pre・本計画の精緻化。**次は独立作者 / `gpt-6-astra/high`**へ§9と上記追加oracleを渡す。親が使用中source/artifactの返却を確認してから、作者→最小API→非0件の独立行動RED→本体の既定順で進める。
- [ ] runnerは `media::c0_recorder_tests`、`app::qwen_reading_ui::c0_recorder_owner_tests`、`app::backup_ui::c0_recorder_evidence_tests` の実在一覧を固定し、通常/early-trial両方を検証する。既存C0-O/D、`media::controls_tests`、`media::early_trial_startup_tests`、`app::qwen_reading_tests`、`app::audio_controls::tests::speech_start_is_rejected_while_recording`、`app::chat_media::i2_history_chat::t02_recording_`、early-trialの `app::early_trial_startup_tests` を§9の影響回帰として実在名/非0件で固定する。
- [ ] 独立Postでは **F32/I16/U16の全3形式それぞれで入力・障害の両callbackがguard全体を実captureすること**を本体ソースで確認する。closure本体の借用と所有寿命を追い、未使用変数/部分captureによる早期Dropがないことを検証する。合成fixtureの成功だけでこのproduction接合を合格にしない。

割当はR表のまま、designer/implementer/reviewer=`gpt-6.3-astra/high`、独立作者と固定2役=`gpt-6-astra/high`、独立runner=`gpt-6.1-sol/medium`である。共通Recorder破棄・callback所有・他consumer整合を高リスクとして扱う理由、3file上限、外部仕様の戻り条件、独立RED/runner/Post、全体gate・停止条件は変更しない。残る未決は実在試験とRED/GREEN、production captureのPost確認、親の全体検証結果、別枠の実機受入である。本追補は文書/hash/差分検査のみで、実装・試験実行・build・git書込はない。usage/runtime metadataは引き続き未取得である。

#### I3-P-A-F：fixture取得の公平性に関する障害追補（2026-12-15、暫定）

**Rを保留し、P-A内の取得順だけを優先して修正する計画である。** `c7c0dfa` の [今回ログ](logs/i3-c0d-host1-parent/host.log) は通常lib 722成功/10失敗、803.67秒。P-Aは33成功/10失敗で、失敗はすべて `restore_prepare.rs:2186` の親fixture取得前720秒超過、子90秒超過は0である。[旧ログ](logs/i3-c0o-host1-parent/host.log) はlib 732成功/0失敗、413.02秒、P-A43件成功である。旧全体は `d4d968a`、通常並列・同一条件の記録であり、今回の成功へ流用しない。

**根拠と未確定を分ける。** 現 `FixtureLease` はAtomicBoolのCASと20ms sleepだけで待機列がなく、長く待つcaseを後から来たcaseが追い越せる。ログにも先行caseの60秒超過中に後続caseが成功する順序がある。公平性を保証しない実装は確認済みだが、成功caseの取得/保持時刻はlibtestに捕捉されてログに残らず、10件すべての超過を割込みだけへ帰因できない。20論理CPUは親からの観測値である。FIFO化しても先行caseの合計負荷が720秒を超えれば失敗し得る。全lib時間の差からCPU/ディスク/別処理の原因や各子時間を推定しない。

**一単位・1fileの候補対策。** `src/backup/restore_prepare.rs` の `#[cfg(test)] pa_tests` 内の既存FixtureLease/親取得箇所と、その専用回帰だけを対象に、登録順FIFOの待機列と期限付き取得へ改める。単なるMutexへの置換はFIFO保証にならない。既定の親だけの1組、子/入れ子復旧の非取得、child/fixture生成前取得、fixture終了まで保持、通常並列、開始時からの絶対720秒、子90秒、43caseの全条件・assert・隔離を維持する。通知/割込みで期限を延長せず、timeout/unwindした待機者を除去し、所有者の正常/panic解放後に次の有効待機者が進める。欠番ticket、poison、overflowや診断失敗で永久待機・二重所有を作らない。新しいglobal設定/runner/子起動方式、直列全体実行、timeout延長、条件削減・fixture縮小・成功するまでのretryは対象外である。

受入は (1) 登録済み先行者を後着者が追い越さず同時所有最大1、(2) timeout/先頭・中間待機者の脱落/所有者panic後にも次の有効者が進み期限は不変、(3) 従来43caseが同条件の通常並列で全成功し全体gateも成立、の3点である。専用local-instanceのchannel/latch回帰で順序を制御し、sleep競争や720秒待つ試験を公平性のoracleにしない。短い試験用deadlineを用いる場合も同じ取得ロジックの注入引数に限定し、production試験入口の720秒固定を別に照合する。待機/取得/解放に単調順序・case・待機/保持時間の小さな診断を残し、次runnerで取得順と実負荷を区別する。本文や実学習データは記録しない。

**役割と承認境界。** planner/external-spec author=`gpt-6-astra/high`、designer/implementer/reviewer=`gpt-6.3-astra/high`、test author=`gpt-6-astra/high`、独立test runner=`gpt-6.1-sol/medium`。難易度中/危険高であり、待機者の脱落・破棄順と検証の偽成功防止を設計/レビューAstra high、独立期待と既存P-A条件保全を作者Astra high、固定実施をSol mediumへ分担する。全変更が試験側であるためproduction implementerは非該当・未dispatch、fixture helperの修正も作者所有である。外部仕様は再利用。designerはFIFO/期限/失敗解放の短い設計を親へ返し、独立Pre後にplannerが不足だけ精緻化する。新設計文書の作成は本追補で要求しない。

本候補は**既承認のP-A限定fixture制御の実装欠陥を同じ制約内で修正する範囲**であり、repository実行harness/設定・検証基準の変更とは分ける。この範囲を親が受領してdispatchする場合、追加の利用者承認は不要と判断する。本調査自体は修正開始許可ではない。取得数・deadline・全体並列・子監視・試験条件の変更へ広がる案はAGENTSのharness/検証標準変更に当たり、具体案と影響を示して利用者承認へ戻す。権限変更・負荷原因の未確認な決め付け・合格扱いでの通過は認めない。

- [ ] 親が現在の全体実行の終了・証拠保全・source/artifact所有返却を確認し、designerへ限定FIFO案を渡す。Rの本体/試験着手は保留する。
- [ ] 設計限定Pre→作者の独立期待/制御された行動RED→試験内helper修正→独立runner/Post。現10失敗は実障害証拠として保持するが、FIFO回帰の行動REDとは別に記録する。
- [ ] `cargo test --locked --lib backup::restore_prepare::pa_tests` と新専用filterを非0件一覧・通常並列で実施し、source/EXE/list、全43caseと新回帰の件数を分けて固定する。成功出力を取得する既存libtest表示オプションは診断用に限り、通常全体gateの代替にしない。fmt/diff、独立Post、Windows全体test/releaseは維持する。公平化後も720秒超過なら負荷と保持時間を根拠に停止し、この単位のまま制限を緩めない。

次handoffは親受領後のdesigner / `gpt-6.3-astra/high`である。未決はFIFOと期限失効の詳細、実保持負荷、現在の全体終了結果である。本plannerは本追補と静的照合のみで、実行・build・再委任・git書込はなく、他者の変更を保持した。usage/runtime metadataは未取得である。

**P-A-F限定Pre後の確定。** 親から実行所有返却・旧証拠固定と全体1584成功/10失敗/2除外を受領した。限定Preは阻害なしであり、親だけの1組をMutex＋VecDeque登録順で管理し、TicketのRAIIで待機脱落/所有解放を行う案を採用する。絶対720秒・子90秒・通常並列・既存43caseの全条件、1fileの試験内所有と前記割当は不変である。R保留を維持する。

取得の証拠には**登録番号と独立した取得通番**を必須とし、owner設定と同じロック内で発行する。lock外の出力順から取得順を推定しない。runnerはcase/登録番号/取得通番と各待機・保持時間を照合し、43件の登録順対取得順を復元する。期限以上ではqueue先頭に限らず本人を除去して失敗させる。他者に除去済みでも同Ticketは再登録できず、遅いDropはidentity一致時だけ所有を解除する。期限切れ/脱落済みTicketの再試行・Dropが現在の別ownerを解除しない負例を含める。

独立行動REDは**同じ旧CAS個体**でH所有→A登録/取得失敗→B登録/取得失敗→H解放→Bだけ取得試行の順を制御し、先行Aを差し置く取得でFIFO期待が失敗することを示す。修正後は同じ順序でBが拒否され、A取得→A所有中B拒否→A解放後B成功を求める。別ロック個体、sleep競争、compile失敗、0件を代用しない。現実負荷の10失敗とこの順序違反のREDを別証拠として保全する。

- [x] 親の実行所有返却・証拠固定、限定設計/Pre、本精緻化。
- [ ] **次handoffは独立作者 / `gpt-6-astra/high`**。試験内helperと専用回帰だけを所有し、固定した独立期待→制御RED→FIFO修正の順で進める。production implementerは非該当・未dispatchである。
- [ ] **独立runner / `gpt-6.1-sol/medium` →read-only reviewer / `gpt-6.3-astra/high`** が登録/取得順・脱落・遅いDrop・待機/保持・43case全条件と既定gateを確認する。designerは `gpt-6.3-astra/high`、固定2役は `gpt-6-astra/high`を維持する。実保持負荷と修正後の全体gateは未検証であり、720秒超過継続時は制約を変えず停止する。

本追補のみ変更し、文書差分検査を行った。harness/設定/権限・検証基準、他の編集には変更がなく、試験実行・build・再委任・git書込はない。usage/runtime metadataは未取得である。

**P-A-F順序制御の文言確認。** 暫定案のchannel/latchは順序を決定的に制御する手段の例示であり、使用自体を受入条件とはしない。限定Pre後に確定した同一個体のH→A→B登録/失敗→H解放後Bだけ再試行と、その後のA先行・A所有中B拒否・A解放後B成功が必須である。現 `paf01_registered_waiter_cannot_be_overtaken_on_retry` は単一スレッドで同じQueue/取得ロジックにこの順を直接通すことをソースで確認した。この制御回帰と旧CASの行動REDは順序規則の証拠であり、並列実証の代替ではない。従来43件の通常並列で登録順対取得通番・待機/保持時間・全条件を独立runnerが照合する要件は不変である。期待値・期限・所有・割当・品質gateの変更や合格判定は行わない。本確認は末尾追記と差分検査のみである。

#### 2026-12-15　検証終了後の状態

- [x] I3-C0-D／D-T と I5c-2L の限定受入を完了した。既存キャッシュの展開による停止は解消した。
- [x] I3-P-A-F の専用回帰、復元試験43件、独立レビュー、Windows 全体試験とリリースビルドを完了した。初回の待機超過と再検証の[結果](backup-v2-results.md)は別々に記録した。
- [ ] I3-C0-R の作業保留を解除する。次は上記の独立作者による録音試験の作成である。上限や検査条件の変更はない。
