# I5c-2再開計画：共通leaseの競合拒否と解放

2026-12-14 / ACOUSTIC-HISTORY-001。親承認・dispatch用の限定計画である。plannerの所有は本書だけ、完了境界は最新持越し判定・次の1単位・文書検査までである。AGENTS、開発体制、KPI、planning-and-task-breakdown全文と参照DoDを適用し、既存差分と未完了計画を保持した。

## 最新判定と範囲

[implementation-results.md](implementation-results.md) の「M2未解消」は途中記録である。[m2-w1-gates.md](m2-w1-gates.md) 最終Postと [praat-remediation.md](praat-remediation.md) がM1、M2、CANCEL-A1のClosedを示す。M1待ちの再build停止も解除済みである。現 `tools/acoustic-analysis/src/praat.rs` SHA-256 `4BBCB967106126A7DAB101EF99E5128C38BA60081A65E102324248404E97EC53`、同 `tests/support/praat_unit.rs` SHA-256 `BD1D3ADF3524F11698538F29ED023D960D7B69CA3A7FABD326C6FCE885A899B1` はM2最終Postの固定値と一致した。旧cancel初回258の原因未確定、欠測temp・旧証拠を保持し、解消したとしない。

**I5c-2は未完了であり、承認済みI5の範囲内である。** [adapter試験の持越し](praat-adapter-tests.md)、[adapter実装の残gate](praat-adapter-implementation.md)、最新M2 gateで、instance間lease、private fault、起動後取消し、EXE/script/親directory競合、cleanup warning、未回収時lease保持、実work/物理メモリ/child peak commit等が残る。M1の親異常終了対策を再開せず、その既存証拠とI5c-2を分ける。Counting writerの23,040,058 bytesと60秒音声の経過時間は実資源peakの測定ではない。

暫定案は新lease同期hookの設計先行としたが、[既存設計](design-i5.md) §4/8とM2完成APIを照合して縮小した。現在 `extract_with_hook` / `WavTestPoint::BeforeAnalysisRun` が実lease保持中・実child起動前に到達し、constructorとextractは同じstatic Lease::claimを使う。lib.rsのsupport module接合も既存である。したがって**次の1単位をI5c-2L「既存hookで観測できるinstance間競合と解放の独立受入」**とし、新production seamなしで進める。外部仕様の新規執筆は非該当、AH-AC01/09と既存同時1件契約を再利用する。

## I5c-2L：所有・依存・受入

規模はS、本体変更なし・独立試験1fileである。test authorは `tools/acoustic-analysis/tests/support/praat_unit.rs` 末尾の新専用 `lease_resume` moduleだけを所有し、既存protocol/M2試験を改変しない。lib.rs、praat.rs、process.rs/process_windows.rs、process fixture、script、manifest/lock、P系は所有外である。必要なら作者の短い記録を `praat-lease-tests.md`、runner記録を `praat-lease-results.md` と同task専用ログへ残し、他文書の進捗を更新しない。

依存はI5c-1/M1/M2/CANCEL-A1の既存完了証拠・現source接合・親の所有解放確認である。I3/P-I2/I3のPost待ちはない。ただしhost buildが解析crateのsourceを読むため、同じcheckoutの本体/manifest/使用中artifact変更は並行しない。本単位はsupport試験fileだけを編集し、独立crate検証も使用中target/EXE/logと競合しないことを親が確認してから実行する。追加同時枠や自動外部実行を許可しない。

受入は次の3条件である。

1. **L01：instanceを跨ぐ拒否。** 固定Praatで事前構築したbackend A/Bと合成PCMを使い、Aの実extractをBeforeAnalysisRun到達の通知・解放同期で保持する。保持中のB.extractと別PraatBackend::newはfreshな有効入力/deadline/tokenでResourceLimitとなり、BのWAV hookは未到達、各work treeは呼出し直前から不変である。競合要求の戻りがA解放より前であることを確認し、queue/逐次成功へ読み替えない。sleepによる窓推測・任意EXE/hash bypassを使用しない。
2. **L02：通常完了後の解放。** Aを解放すると固定200Hz合成入力の既存許容帯195–205Hz・有限/増加時刻・入力bits保持を満たし、owned workを回収する。その後B.extractと新constructorが成功する。共有leaseをresetする試験口を作らず、未知work/synthetic原音sentinelは全bytes保持する。
3. **L03：起動前中断後の解放。** 同じ到達点で実CancellationTokenを取消す場合とhookがBackendFailedを返す場合を分け、外側の元error、後段停止、owned work回収、未知work保持、freshな次callの成功を確認する。既存エラー優先順位を変更しない。これは起動前取消し/注入Errの受入であり、起動後取消し・OS回収不能・cleanup失敗の証拠ではない。

独立oracleは公開結果・別callの成否・到達counter・fixture初期化後のdirectory/bytes ledgerである。成功期待を本体出力から生成しない。constructor拒否の副作用0はwork ledgerと現claim順序の静的照合を合わせて確認し、process生成の全OS観測と偽らない。到達点で保持しているのは未spawnの解析要求であり、実child稼働中の競合・全スケジューリングraceを検証したとはしない。同期待ちは既存のbounded/所有限定fixture手法を使い、assert失敗でも保持側を解放・joinする。未知process探索/kill、global state reset、他者temp削除を追加しない。

## 割当と工程

親提供の現呼出可能一覧に従い、以下をexact値で維持する。I5c-2Lは試験fileが小さくてもprocess-global leaseと失敗時の残存を扱うため難易度/危険は中/高である。

| 役 | model / effort | 選定理由・今回の責任 |
| --- | --- | --- |
| planner | `gpt-6-astra` / `high` | 固定。本書と境界判断 |
| external-spec author | `gpt-6-astra` / `high` | 固定。既存仕様再利用につき新規dispatchなし |
| designer | `gpt-6-astra` / `high` | 既存hook/契約を再利用。追加seamが必要な場合だけ限定設計へ戻す |
| implementer | `gpt-6-astra` / `high` | 既定I5割当。本単位は本体変更なしでdispatchしない。不具合時も無断修正しない |
| test author | `gpt-6-astra` / `high` | global leaseと独立同期oracle、安全な失敗後回収を担当 |
| test runner | `gpt-6.1-sol` / `medium` | 固定差分と実在caseを実行し、欠測/未到達を区別 |
| reviewer | `gpt-6-astra` / `high` | 独立read-onlyで同期成立・oracle・範囲限定を確認 |

役別skillは [開発体制](../../docs/process/development-team.md) の指定を全文読了して担当範囲だけへ適用する。親モデル・品質gate・実行環境を変えない。指定値とruntime metadataを分け、利用不能はblockerとする。

- [ ] 親が本限定計画と同file/使用中artifactの非競合を確認し、**独立test author / `gpt-6-astra/high`**へ既存hookを用いたL01–03の試験作成を渡す。これがsmallest viableな次担当である。
- [ ] 作者が実在filter・予定件数・同期/解放の失敗経路を固定する。本体は既に存在するため最初からGREENでもよく、未実装を捏造してREDを作らない。失敗は既存欠陥/fixture不成立/未到達を分け、期待変更で合わせない。
- [ ] 固定試験差分を独立runnerへ渡し、下記focused検証→read-only Postを行う。L01–03と試験側cleanup成立後だけI5c-2Lを閉じ、I5全体/C1を閉じない。

**新しい設計Preは、既存hookだけを使う試験追加なら不要である。** 既存M2設計/独立Preをそのhookの根拠として再利用し、新試験の独立Postを省略しない。新hook/公開型/本体・process fixture変更、強制停止手段、上限/期限/環境変更が必要なら本単位を止め、designer→plannerの所有再確定→限定独立Preへ戻す。実行証拠不足をレビューだけで閉じない。

## 必須検証・持越し

作成後に `cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --lib praat_unit::lease_resume:: -- --list` で実在名/非0件を固定し、同filterを `-- --test-threads=1 --nocapture` で実行する。M2共有hookに関わる回帰は既存 `praat_unit::m2::` の15件、公開 `--test praat` の20件を対象とする。script/固定EXE hash、絶対Praat path、console無しの既存条件を確認し、失敗/ignored/filteredと対象source/EXE hashを記録する。古い53/93件ログを新検証へ転用しない。本体不変の試験追加で全process suite/M1を再実行せず、変更が生じれば影響に応じて元gateへ戻す。

crate fmtとdiff検査を行う。固定実行物不在・通常承認環境で実行不能なら未検証として親へ返し、ダウンロード、sandbox外への切替、Codex外利用者実行、OS/console設定変更を求めない。旧M1個別承認を流用しない。計画工程ではこれらのcompile/build/test/process起動を一切行わない。Windows全体test/release、I10、C1の既定条件は維持し、本単位で無関係な全体buildを行わない。

後続へ残すものはconstructor側を保持した競合、実child稼働中の競合/取消し、mid-hash（M2既検証範囲以外）、EXE/script/親dir競合、cleanup warning保持/swap・失敗、wait未確定時lease保持、実work/物理メモリ/child peak commit、厳密OS I/O上限、I6共通deadline/二hostである。個別に設計/計測境界を確定しないまま一括実行しない。C1にはI3完了とI5残gateの集約が必要であり、Lだけの成功では到達しない。旧OS5/PSSA、外部実機要求、設定変更、実録音/API、自然音声精度、同梱/自動取得/GPL配布判断、製品配置/公開は対象外である。

本plannerは読取照合・本書作成・参照/文書検査のみを行った。usage開始/終了counter・週枠・実行model/effort metadataは未取得であり、親子包含未確認として親へ欠測を返す。指定モデルを実行値の証明にしない。
