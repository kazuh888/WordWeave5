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

### I7: I2/3と独立した純粋比較の接合準備

2026-12-13、親からの限定訂正を受領し、[design-i0.md](design-i0.md) §2/7の共有crate責任を再照合した。前記のhost限定3file案を、**I7-core→I7-host** の2単位に訂正する。純比較の正本はpractice-historyであり二hostへ複製しない。親からdesigner/spec担当の確認として、選択済みTrial/Runを入力にpure比較を先行できるとの引継ぎを受領した。I3の保存/復元とI6の選択UIを待たず進められるが、未確定条件を既知の同条件へ混ぜず、出所・理由とともに個別保持する。

- [x] 親が設計・仕様確認と本訂正を独立確認した後、I7-core作者へdispatchする。designerはAH-AC11–13、tests.md AC11-a–d、design.md §10、design-i0.mdと既存DTOに基づく正確な入出力契約をhandoffする。新しい確認解除操作、良否採点、暗黙のRun選択規則は追加しない。
- [ ] **I7-core（3file）**：実装者は `tools/practice-history/src/compare.rs` と同 `src/lib.rs` のmodule/export接合のみ、独立作者は `tools/practice-history/tests/compare.rs` のみを所有する。既存DTO・validate・manifest/lockは所有外。受入は (1) 既知の同条件と有効な確認だけを系列へ入れ、未確定/不一致/競合を理由・出所付きで個別保持、(2) UTC→保存順→TrialIdの安定順序と0/1/2件・再解析・trashの試行数/初回前回選択、(3) 欠測・単位・保存値を保持し自動良否を作らず、filesystem/UI/通信/時計/ID発行へ依存しない、の3条件である。手書き集合oracleの独立RED→実装→runner→Postを経て固定APIをhostへ渡す。
- [ ] **I7-host（4file）**：coreの独立PostとAPI固定後、実装者は `src/audio_history/compare.rs`、`src/audio_history.rs` のmodule/export接合、下記限定の `src/audio_history/closure.rs`、独立作者は `tests/audio_history_compare.rs` を所有する。受入は (1) 選択済みTrial/Runと検証済み読取結果をcoreへ正確に投影、(2) 同じ手製fixtureでcore出力と一致し未確定条件・診断/確認出所を失わない、(3) 比較規則を複製せず保存/解析/通信を開始しない、の3条件である。原音再生、graph/table描画、再起動/backup実接続は後続受入へ残す。独立作者→最小API→独立RED→実装→runner→Postを行う。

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

次工程では I3 の履歴統合と専用の復旧処理を設計する。I7 は[実装前レビュー](compare-results.md)を終え、共有ライブラリと本体への接続を分けて進める。

本plannerはAGENTS、開発体制、KPI、planning-and-task-breakdown全文と参照DoDを読了した。文書のみのpath/差分検査を行い、本体試験は実施しない。指定model/effortは `gpt-6-astra/high`、runtime metadataとusage開始/終了カウンターは未取得、親子包含関係も未確認である。欠測は親の同一task記録へ渡し、推定で埋めない。
