# I5c-2L 独立試験作者handoff

2026-12-14 / ACOUSTIC-HISTORY-001。承認済み [praat-resume-plan.md](praat-resume-plan.md) L01–L03、[design-i5.md](design-i5.md) §4/8、AH-AC01/09を入力とした。指定 `gpt-6-astra/high`、担当 `/root/lease_tests`。実行model/effort metadata・usage開始/終了counter・週枠は未取得である。親子包含も未確認であり、推定・合算していない。

所有は `tools/acoustic-analysis/tests/support/praat_unit.rs` 末尾の `lease_resume` module、本書、`logs/i5c2l-author/` のみである。既存本体・hook・manifest・期待値・設定・他者差分を変更していない。AGENTS、開発体制、KPI、test-driven-development全文を読み、試験作成工程だけへ適用した。

## 固定対象と試験

基点HEADは `f6532c6ed7fa00fa0a8bee61829a212facbde08f`。本体は既に完成しており、作者への指示は執筆・静的確認のみである。試験・compile・cargo・build・Praat起動・rustfmtは実行していない。RED/GREEN・実在列挙・実行合格を主張しない。既知の不具合再現依頼ではなく、未検証契約の独立受入追加であり、人為的なREDは作っていない。

静的に確認した予定3件は以下である。prefixは `praat_unit::lease_resume::` であり、runnerの `--list` による確定が必要である。

| suffix | 受入 | 期待 |
| --- | --- | --- |
| `l01_l02_competing_instances_reject_then_normal_completion_releases` | L01/L02 | A保持中にB.extractとnewがResourceLimit。A通常完了後、Bとnew成功 |
| `l03_pre_spawn_cancellation_preserves_error_and_releases_for_retry` | L01/L03 | 保持点で実token取消し。Cancelledを保持し、cleanup後Bとnew成功 |
| `l03_pre_spawn_hook_failure_preserves_error_and_releases_for_retry` | L01/L03 | 保持点でBackendFailedを注入。同errorを保持し、cleanup後Bとnew成功 |

fixtureは各試験専用TempDir配下にA/B/constructorのwork root、未知workのbinary sentinel・空directory、合成原音sentinelを作る。PCMは8kHz・2秒・200Hzの合成正弦波である。公開結果の独立oracleは195–205Hz・有限かつ厳密増加の0–2秒時刻・有声frame非0・入力全bits不変である。原音と全workの比較は相対path・directory存在・全file bytesのledgerで行い、production serializerや結果から期待値を生成しない。

A/Bの実constructor完了後、Aを所有workerへ移し、実 `BeforeAnalysisRun` 到達をchannelで通知する。解放channelを受けるまでAを保持し、Bとconstructorの各戻り直後に保持状態をassertする。各競合callはfresh deadline/tokenと有効入力を使用し、各call直前のledgerと直後を比較する。Bの全WAV hook到達counterは0である。sleepによる競合窓の推測はない。AのbackendはOutcome内に保持し、後続B/newの受入が終わるまで破棄しない。

到達待ち・解放待ちは60秒で打ち切り、timeout/disconnectによる失敗は明示解放のackと区別する。保持側guardは到達待ち前から存在し、assert unwindでも自分のtokenを取消し、解放を通知して自分のworkerだけをjoinする。正常系もjoin後にowned WAVとその親directory不存在・ledger一致をassertする。OS回収待ちの最悪時間をこのchannel上限で保証するものではない。未知process探索/kill、detach、global lease reset、他者temp削除は行わない。

L03は最後の境界到達1回、元error・track不採用、cleanupと次call成功を観測する。既存 `wav_boundary!` のcheckpoint/hook error処理が `self.run` より前にreturnすることも静的照合した。追加のpost-spawn hookはないため、実OS process生成0の全観測と称しない。constructor競合もclaimがpath pin/hash/Work::new/runより前にあることをledger観測と組み合わせる。実child稼働中競合・起動後取消し・OS回収不能・cleanup失敗は未検証である。

## 現有fixture・署名・静的確認

固定Praatは `F:\Kazuhiro\GitHub\WordWeave5\tasks\ACOUSTIC-HISTORY-001\artifacts\praat-probe\praat7002-x64v1\Praat.exe` に存在した。サイズ96,780,624 bytes、読取SHA-256は `22C8994FD9767A2A5C1F03F21B35E41BB5AC716C628965E5D437033EEDA8FFF4`。試験の明示 `WW_TEST_PRAAT_EXE` 指定も既存fixture規約に合わせ、実constructorの固定hash/version検証は迂回しない。不在・不一致時はfixture不成立として失敗し、ignoreやdownloadへ切り替えない。

| 対象 | SHA-256 |
| --- | --- |
| 変更後support試験 | `70EC7DB6AA55C3A94098F30F8EA916D9010DBED00393EA427C086B5532EA7348` |
| `src/praat.rs` 不変 | `4BBCB967106126A7DAB101EF99E5128C38BA60081A65E102324248404E97EC53` |
| `scripts/pitch.praat` 不変 | `3616A00415149E0EF5791F5EA497CBF523468695FAA44FB059D911B6BCA0876E` |

`git diff --check -- tools/acoustic-analysis/tests/support/praat_unit.rs` はexit 0。既存module部分はHEADとの改行正規化比較で一致し、追加module外の変更0を確認した。静的な試験名/署名は [logs/i5c2l-author/static.txt](logs/i5c2l-author/static.txt) に保存した。型検査・fmt検査は未実行であり、静的読取をcompile成功に読み替えない。

## 独立runnerへの手順

親が同checkoutの使用中target/EXE/log非競合と通常承認環境を確認してから実行する。既存console無し条件を維持し、設定・権限・実行環境変更や外部利用者実行を要求しない。

```powershell
cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --lib praat_unit::lease_resume:: -- --list
cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --lib praat_unit::lease_resume:: -- --test-threads=1 --nocapture
cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --lib praat_unit::m2:: -- --test-threads=1 --nocapture
cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --test praat -- --test-threads=1 --nocapture
cargo fmt --manifest-path tools/acoustic-analysis/Cargo.toml -- --check
git diff --check -- tools/acoustic-analysis/tests/support/praat_unit.rs
```

件数は新規3、既存M2 15、公開praat 20を期待する。非Windowsでは新moduleがcfg除外されるため0件を成功としない。全libを既定の並列実行に変更しない。moduleのSERIALは同module用であり、既存M2と共通のmutexではない。

失敗時は、(1) fixture/hash/version/setup不成立、(2) hook未到達・timeout/disconnect、(3) lease拒否・解放・保存契約のassert失敗、(4) compile/fmt不成立を分けて返す。今回の期待値は全件合格であり、意図した恒常REDはない。不具合が判明してもrunnerは期待値・本体を変更せず親へ返す。整形差分が必要なら作者のmodule所有へ差し戻す。実行結果とread-only Postが揃うまでL01–L03、I5c-2L、I5全体をClosedにしない。
