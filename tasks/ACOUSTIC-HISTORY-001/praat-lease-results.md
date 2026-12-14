# I5c-2L 独立実行結果

**最終判定（2026-12-15）**　競合時の拒否と解放に関する L01–03 は合格である。38件すべてが通り、末尾に独立レビューの結果と残る確認事項を記載した。

## 初回の実行

2026-12-14 / ACOUSTIC-HISTORY-001。初回判定は **未受入** である。指定の試験列挙は依存展開のアクセス拒否で中断し、fmt検査も不合格である。試験成功0を意味する報告ではなく、試験本体は未到達である。

入力は [praat-resume-plan.md](praat-resume-plan.md) L01–L03 と [praat-lease-tests.md](praat-lease-tests.md)。planner割当は test runner `gpt-6.1-sol / medium`、担当 `/root/lease_run`。実行model/effort metadata、usage開始/終了counter、週枠、親子包含関係は未取得である。AGENTS、development-team、KPI、wordweave-change全文を確認し、検証・報告のみ適用した。完了境界は固定差分の指定試験・fmt/diff検査と証拠報告である。ソース・期待値・設定・既存証拠・他文書は変更していない。

## 固定対象

基点HEADは `f6532c6ed7fa00fa0a8bee61829a212facbde08f`。対象差分は support試験file末尾403行追加だけである。[tested.diff](logs/i5c-2l-runner/tested.diff) の保存file SHA-256は `9674A2E3899C936FFDB093D24D84DCCE43D5A1D47A053E46688A8AB2116956F4`。共有repo内の他者差分は対象外であり保持した。親から独立crate targetの非競合確認を受けた。

| 対象 | 前後一致した SHA-256 |
| --- | --- |
| `tests/support/praat_unit.rs` | `70EC7DB6AA55C3A94098F30F8EA916D9010DBED00393EA427C086B5532EA7348` |
| `src/praat.rs` | `4BBCB967106126A7DAB101EF99E5128C38BA60081A65E102324248404E97EC53` |
| `scripts/pitch.praat` | `3616A00415149E0EF5791F5EA497CBF523468695FAA44FB059D911B6BCA0876E` |
| 固定Praat EXE | `22C8994FD9767A2A5C1F03F21B35E41BB5AC716C628965E5D437033EEDA8FFF4` |

固定Praat絶対pathは `F:\Kazuhiro\GitHub\WordWeave5\tasks\ACOUSTIC-HISTORY-001\artifacts\praat-probe\praat7002-x64v1\Praat.exe`。指定試験の実行プロセス内だけで既存fixture変数 `WW_TEST_PRAAT_EXE` にこの値を設定した。pin/hash bypassはない。preflightで `GetConsoleWindow=0`、`CARGO_TARGET_DIR` 未設定、Windows `10.0.26300.0` を観測した。console/OS/権限/永続設定は変更していない。実constructor・version確認には未到達であり、file署名照合を動作確認へ読み替えない。

crateのsrc/tests/scripts全fileとCargo.toml/Cargo.lockの前後hashは一致し、HEADも不変である。証拠は [source-pre.csv](logs/i5c-2l-runner/source-pre.csv)、[source-post.csv](logs/i5c-2l-runner/source-post.csv)、[exe-pre.txt](logs/i5c-2l-runner/exe-pre.txt)、[exe-post.txt](logs/i5c-2l-runner/exe-post.txt)。比較ログはどちらも空で差異0である。

## コマンドと結果

| コマンド | exit | 結果 |
| --- | --- | --- |
| `cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --lib praat_unit::lease_resume:: -- --list` | 101 | 依存展開失敗。実在3件の列挙未到達 |
| `cargo fmt --manifest-path tools/acoustic-analysis/Cargo.toml -- --check` | 1 | 新module内3箇所の整形不一致 |
| `git diff --check -- tools/acoustic-analysis/tests/support/praat_unit.rs` | 0 | 合格 |

実行コマンドの開始/終了UTC・exitは各 `.meta.txt` に保存した。列挙は 2026-12-14 14:03 UTC開始である。記録は [lease-list.txt](logs/i5c-2l-runner/lease-list.txt)、[lease-list.meta.txt](logs/i5c-2l-runner/lease-list.meta.txt)、[fmt.txt](logs/i5c-2l-runner/fmt.txt)、[fmt.meta.txt](logs/i5c-2l-runner/fmt.meta.txt)、[diff-check.meta.txt](logs/i5c-2l-runner/diff-check.meta.txt)。

依存 `block-buffer v0.10.4` の展開時、`C:\Users\安井　一広\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\block-buffer-0.10.4` のdirectory作成が「アクセスが拒否されました。(os error 5)」となった。Cargoの表示は `failed to download` / `failed to unpack` である。compile・test harness・Praat起動に未到達であり、lease実装のassert失敗を示すものではない。runnerは同じ依存で阻害される後続試験を反復せず、昇格、環境切替、CARGO_HOME変更、権限変更、download追加、別実行手段を用いていない。これは自動承認reviewの拒否通知ではなく、コマンド実行時のOSアクセス拒否である。

fmt不一致は `praat_unit.rs:1282` のsymlink assert、`:1367` のcleanup assert、`:1615` のretry call/closureである。既存moduleにfmt指摘は出ていない。修正はtest authorへ差し戻す必要があり、runnerは整形・期待値変更を行わなかった。

## 件数と未実施

新規L01–L03は予定3件、M2は予定15件、公開praatは予定20件である。いずれも今回の実在件数を確定できていない。実行pass/fail/ignored/filtered件数は **未取得** であり、0件合格やskip成功とは扱わない。試験実行0件、試験assert失敗観測0件、正式ignored/skip件数不明である。コマンドgateは合格1、不合格2である。

以下は同一compile blockerと列挙未確定により未実施である。

- lease実行: `cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --lib praat_unit::lease_resume:: -- --test-threads=1 --nocapture`
- M2列挙と実行: `cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --lib praat_unit::m2:: -- --list` および `-- --test-threads=1 --nocapture`
- 公開praat列挙と実行: `cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --test praat -- --list` および `-- --test-threads=1 --nocapture`

全process suite/M1、root Windows全体test/releaseは本体不変・独立試験追加という本単位の対象外であり未実施である。アプリ配送は行っていない。実録音/API、native microphone/pen/TTS/IME/Codex認証も今回実施していない。合成PCMによるL01–03自体も未検証である。旧ログ・mockを新しいnative成功の証拠として使用していない。

親へ返す条件は依存展開blockerとfmt3箇所の修正所有の判断である。修正後は変更後support hashを再固定し、通常承認環境で列挙可能となったときだけ指定3/15/20の実在名を確認して各1回実行する。read-only Postが揃うまでI5c-2L/L01–03をClosedにしない。I5全体/C1、実child稼働中競合・起動後取消し・OS回収不能・cleanup失敗・実資源peak等の既存持越しは本報告では解消しない。

## 2026-12-14 整形修正後の限定静的再検査

親の再handoff指定は `gpt-6.1-sol / medium`、固定support SHA-256は `A3F3AB44F896B098BFA1BACA5C9F2B1E080FD81F747100C2279066E76212A062` である。初回の証拠・不合格記録は上書きせず保持した。今回の対象差分は同じHEAD `f6532c6ed7fa00fa0a8bee61829a212facbde08f` に対するsupport末尾414行追加であり、[tested-postformat.diff](logs/i5c-2l-runner/tested-postformat.diff) SHA-256は `DD15A134FA3AC0C1184958D3D27F0CC862925268871FAD52917C9FE83D3158BE` である。

| 実行コマンド | exit | 判定 |
| --- | --- | --- |
| `cargo fmt --manifest-path tools/acoustic-analysis/Cargo.toml -- --check` | 0 | 合格。初回の整形3箇所は解消 |
| `git diff --check -- tools/acoustic-analysis/tests/support/praat_unit.rs` | 0 | 合格 |

実行は14:07 UTC、記録は [fmt-postformat.meta.txt](logs/i5c-2l-runner/fmt-postformat.meta.txt)、[fmt-postformat.txt](logs/i5c-2l-runner/fmt-postformat.txt)、[diff-check-postformat.meta.txt](logs/i5c-2l-runner/diff-check-postformat.meta.txt)。今回の静的コマンドgateは合格2、不合格0である。

HEAD既存support部分は改行正規化したprefix比較で不変である。初回の追加moduleとの差は空白・改行とretry call引数末尾のcomma1個であり、空白除去後にその1個だけを除くと一致した。単なる空白除去ではcomma追加のため不一致となることもログに保持した。[format-comparison.txt](logs/i5c-2l-runner/format-comparison.txt) と [postformat-summary.txt](logs/i5c-2l-runner/postformat-summary.txt) を参照。意味動作の合格やcompile成功を示す検査ではない。

初回hash一覧との比較では変更fileはsupport1件のみ（比較行2行）であり、crateのsrc・他tests・script・manifest・lockは不変、Praat EXE hashも不変である。[source-postformat.csv](logs/i5c-2l-runner/source-postformat.csv)、[source-postformat-compare.txt](logs/i5c-2l-runner/source-postformat-compare.txt)、[exe-postformat.txt](logs/i5c-2l-runner/exe-postformat.txt) を保存した。

親からの追加handoffによると、親が正規承認を求めた `Cargo metadata --offline` による固定依存cache展開も、自動承認レビューが「アクセス拒否後の迂回」として拒否した。これは親から受領した事実であり、runnerが同コマンドを実行・再試行したものではない。compile/test/metadata・権限変更・環境切替・迂回・Praat EXE起動は今回一切行っていない。

fmtは解消したが試験列挙/compile blockerは未解消であり、3/15/20件の実在列挙・pass/fail/ignored/filtered件数は引き続き未取得、L01–03/I5c-2Lは未受入である。実機受入および既存持越しも上記のままである。runtime metadata・usage開始終了counter・週枠・親子包含は今回も未取得である。所有する限定静的検査・証拠追記を完了し、所有を親へ返却する。

## 独立静的レビューと保留範囲

整形後の試験ファイル（SHA-256 `A3F3AB44F896B098BFA1BACA5C9F2B1E080FD81F747100C2279066E76212A062`）を独立レビューした。競合の発生点、解放の合図、取消しと注入エラーの区別、入力と他の作業領域の保全、失敗時の終了処理に静的な欠陥の指摘はなかった。失敗時の join 自体の時間上限、子プロセス生成の実測、OS による回収不能は確認範囲外である。コンパイルと試験38件の実行は未確認のままであり、受入とコミットを保留する。

## 2026-12-15 通常環境・オフライン独立実行

親の今回のhandoffに基づき、既存依存cacheの通常ユーザー・オフライン展開と `cargo metadata --locked --offline` 成功後に実施した。初回のOS拒否・自動承認拒否・旧不合格は履歴として保持する。今回runnerは昇格、download、環境/権限/設定変更、cache再展開、source/期待値変更を行っていない。planner指定 `gpt-6.1-sol / medium`、担当 `/root/l_verify`。実行model/effort metadata、usage開始終了counter・週枠・親子包含は未取得である。

今回の固定HEADは `5968cd3d7d2b6c0617bf2f047a6316f5d0e9632c`。対象はsupport末尾414行追加であり、[tested.diff](logs/i5c-2l-offline-runner/tested.diff) SHA-256 `DD15A134FA3AC0C1184958D3D27F0CC862925268871FAD52917C9FE83D3158BE`。support SHA `A3F3AB44F896B098BFA1BACA5C9F2B1E080FD81F747100C2279066E76212A062`、本体praat.rs SHA `4BBCB967106126A7DAB101EF99E5128C38BA60081A65E102324248404E97EC53`、script SHA `3616A00415149E0EF5791F5EA497CBF523468695FAA44FB059D911B6BCA0876E` を固定した。src/tests/scripts全file・manifest/lockは前後hash差異0、HEADも不変である。

固定Praat絶対pathは `F:\Kazuhiro\GitHub\WordWeave5\tasks\ACOUSTIC-HISTORY-001\artifacts\praat-probe\praat7002-x64v1\Praat.exe`、SHA `22C8994FD9767A2A5C1F03F21B35E41BB5AC716C628965E5D437033EEDA8FFF4` は前後一致した。各試験process内だけ既存 `WW_TEST_PRAAT_EXE` に指定し、pin/hash bypassはない。Windows `10.0.26300.0`、GetConsoleWindow=0、CARGO_TARGET_DIR未設定を観測し、console/OS設定を変更していない。今回は実constructor/version確認および合成PCM解析へ到達した。

全コマンドの共通prefixは `cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --offline` である。以下を順番に各1回実施した。

| 共通prefixに続く引数 | exit | 実在/結果 | ログstem |
| --- | --- | --- | --- |
| `--lib praat_unit::lease_resume:: -- --list` | 0 | 3件、非0 | lease-list |
| `--lib praat_unit::lease_resume:: -- --test-threads=1 --nocapture` | 0 | 3 passed / 0 failed / 0 ignored / 0 measured / 94 filtered | lease-run |
| `--lib praat_unit::m2:: -- --list` | 0 | 15件、非0 | m2-list |
| `--lib praat_unit::m2:: -- --test-threads=1 --nocapture` | 0 | 15 passed / 0 failed / 0 ignored / 0 measured / 82 filtered | m2-run |
| `--test praat -- --list` | 0 | 20件、非0 | public-list |
| `--test praat -- --test-threads=1 --nocapture` | 0 | 20 passed / 0 failed / 0 ignored / 0 measured / 0 filtered | public-run |

合計38 passed、0 failed、0 ignored（skipなし）、コマンド6成功である。filteredはそれぞれのharnessにおける対象外でありskipに加算しない。実行UTCは2026-12-14 23:31:27–23:40:08（日本時間12月15日08:31–08:40）。全コマンド・開始終了・exitは [専用logs](logs/i5c-2l-offline-runner/) の各stem `.meta.txt`、出力は同stem `.txt` に保存した。lib testのdead_code等6警告、public libの4警告、incremental cache hard-link失敗に伴うcopy fallback警告を記録した。失敗を回避する設定変更は行っていない。

前後署名は `source-pre.csv` / `source-post.csv` / `source-compare.txt`（差異0）、`exe-pre.txt` / `exe-post.txt`（一致）、`preflight.txt` / `postflight.txt` を参照。git statusの前後も保存し、他者差分を保持した。owned work回収・未知work/合成原音sentinel保全は全試験assertが合格した。runnerから見えるTEMPのdirectory一覧は前後とも0件（`temp-pre.csv` / `temp-post.csv`）。空ReferenceObjectへCompare-Objectを適用した報告処理には引数エラーが出たため、`temp-compare.txt` に0/0件と明記した。これは試験失敗ではなく、機械全体のtemp/process残留0の証明でもない。未知processの探索/kill・他者temp削除は行っていない。

fmt/diff検査は既に同support SHAでexit 0のため反復しなかった。root Windows全体test/releaseは本体不変の独立試験追加であり本限定単位の対象外、アプリ配送なし。native microphone/pen/TTS/IME/Codex認証、実録音/API、自然音声精度は未実施である。実child稼働中競合・起動後取消し・OS回収不能・cleanup失敗・実資源peak等は従来どおり持越しである。

runnerとしてL01–03の指定自動検証を完了した。I5c-2Lを閉じる最終判断はこの新証拠に対するread-only Postと親の統合へ渡す。I5全体/C1は閉じない。所有は本末尾追記・新専用logs・build/隔離生成物だけであり、ソース・試験・期待値・設定・既存証拠は変更していない。

## 独立レビューと受入範囲（2026-12-15）

事後レビューで、固定した変更差分、実行した試験名、結果、入力と実行ファイルのハッシュを照合した。他の解析が占有している間は競合を拒否し、通常終了・起動前の取消し・試験で発生させた起動前エラーのいずれの後も、次の解析が成功した。入力のビット列と他の作業領域を保全した。受入を妨げる指摘はなく、**I5c-2L の L01–03 を完了**とする。

回収の確認範囲は試験が作成した作業領域と、試験環境から確認できた一時フォルダーである。外部プロセスの実行中に起きる競合と取消し、OS が回収できない場合、後処理の失敗、メモリ使用量の最大値は引き続き未確認である。I5 全体と C1 の完了判定には含めていない。
