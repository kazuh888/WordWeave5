# 第3段階　Praat の取消し・回収・資源の測定設計

2026-12-15、ACOUSTIC-HISTORY-001、基点 `d46153c`。[計画](stages-1-5.md) 3/C1 の設計指定は `gpt-6.3-astra/high`。承認済み [仕様](spec.md) AH-AC01・05・06・09・10 と [I5設計](design-i5.md) §4–8 の範囲である。設計のみであり、以下の試験名・型は追加案である。

## 証拠と実行条件

- [最新の判定](m2-w1-gates.md) により、作成時の Job 所属、WAV の同長差替え検出とハッシュ中断、合成子・孫の取消しを再設計しない。過去の初回待機異常の原因は未確定のままとする。[直近の38件](praat-lease-results.md) は L01–03、M2、公開試験である。起動前の占有、通常・起動前中断後の解放、EXE 単体の書込・削除拒否、最大長の正常解析を重複立証しない。通知なしの既知メモリ不足・未知の異常終了は既存 `classifier_*` の入力試験であり、OS の通知配信率は示さない。
- 現物 `artifacts/praat-probe/praat7002-x64v1/Praat.exe` は 96,780,624 bytes、SHA-256 `22C8994FD9767A2A5C1F03F21B35E41BB5AC716C628965E5D437033EEDA8FFF4`。固定スクリプトは 570 bytes、`3616A00415149E0EF5791F5EA497CBF523468695FAA44FB059D911B6BCA0876E`。双方を読取照合した。通常権限、オフライン、コンソールなしでの前回実績がある。今回の実行可否は実行担当が同じ条件で確認する。試験内だけ既存 `WW_TEST_PRAAT_EXE` に絶対パスを渡す。新規取得・同梱・設定変更・照合の無効化は行わない。
- [持越し](praat-resume-plan.md) のうち、同期 OS 入出力・終了待ちの最悪時間は実行例から保証できない。現行 `ChildGuard::stop_inner` は無期限の OS 待機と Job の終了確認を含む。60秒の共通期限を維持し、停止要求から確認・後処理完了までを別記する。確認不能を成功にせず、上限変更が必要なら親へ戻す。

## 所有と最小の観測口

以下は `tools/acoustic-analysis` 配下である。新設分は `#[cfg(all(test, windows))]` に限り、呼出しごとに同期借用する。公開型、保存形式、`WavTestPoint` の網羅的な既存分岐、`FaultPoint` の通知列を変えない。大域コールバック、占有や停止失敗のリセット、別エンジンの注入は設けない。

既存の `extract_with_hook` は解析起動前が最後である。`supervise_with_hook` は BeforeResume の次が collect 完了後の BeforeCleanup であり、PraatBackend を通さず呼ぶと占有と作業回収を観測できない。そこで既存の独立試験から製品と同じ経路を通し、次の観測だけを加える。

1. 実装担当が `src/praat.rs` に `PraatBackend::new_with_probe(config, deadline, cancel, probe: &PraatProbe<'_>) -> Result<Self, AnalysisError>` と `extract_with_probe(&self, pcm, profile, deadline, cancel, probe: &PraatProbe<'_>) -> Result<PitchTrack, AnalysisError>` を置く。既存と同じ型・入口検査から内部の new/extract/run へ渡す。`PraatProbe<'a>` は既存 `wav: Option<&'a WavHook<'a>>`、`hash: &'a dyn Fn(HashPoint)`、`process: Option<&'a ProcessProbe<'a>>`。既存 hash の実読取直後の口に `HashPoint::{InitialExe, LaunchExe, Script}` を接続する。初回と毎起動前を区別し、取消し・期限は実 token と既存 checkpoint で判定する。
2. 同担当が `src/process.rs` に既存 `supervise` と同じ入出力に末尾 `&ProcessProbe<'_>` を加えた `supervise_observed` を置く。`ProcessProbe<'a> { observe: &'a dyn Fn(ProcPoint<'_>), withhold_first_reap: bool }`。通常経路と既存試験は追加引数なしで同じ `platform::run` に観測なしを渡す。観測のために起動や回収を複製しない。
3. `src/process_windows.rs` で `ProcPoint::Resumed { process, job }` は ResumeThread 成功直後・collect 前、`Stopped { process, job, output }` は末尾の child.stop 後・最終 checkpoint 前に通知する。各ハンドルは `BorrowedHandle<'_>`、output は成功時だけ `Option<&ProcessOutput>`。観測側は同期照会のみを行い、必要時に子の待機用ハンドルだけを独立保有する。Job を複製・継承させない。未起動・巻戻し時の通知を仮定しない。
4. 同ファイルの試験用 `ChildGuard` に要求された一回分だけ失敗指定を持たせる。`stop_inner` が実際の終了待ちと Job の稼働数0を得た直後、`reaped = true` の直前で一度だけ `Err(failure(ProcessFailureReason::Wait))` を返す。既存 `stop` が `REAP_FAILED` を記録する。再度の stop/Drop は通常どおり行い、再確認成功でもフラグを戻さない。終了処理の省略、壊れたハンドル、実際に生き残る子を作らない。実 OS 障害の再現ではなく、終了証拠を採用できない分岐の注入である。

## 独立試験と判定

試験担当は `tests/support/praat_unit.rs` 末尾の `stage3` と、下記 D の合成モードだけ `tests/support/praat_child.rs` を所有する。既存 `lib.rs` の接続を使う。A は監督処理の変更に先行できる。B・C は同じ観測口を使い、D は別の合成試験である。全件で日本語を含む専用一時領域、合成入力のビット列、他の作業領域と模擬原音の全バイトを前後比較する。競合操作は試験用に複製した固定版と自分の領域に限る。

| 組・受入条件 | 操作と独立した判定 |
| --- | --- |
| A　AH-AC01・09・10 | 事前作成した B に対し、A の初回 EXE 読取中に B.extract と別 new を呼ぶ。有効な入力でも両方が即時 ResourceLimit、作業不変。初回 EXE・解析起動前 EXE・script の実読取で個別に取消し／期限到達を起こし、後段未到達・元エラー・再試行成功を確認する。570 bytes の script は一回の読取直後であり複数塊の中断とは呼ばない。 |
| A　AH-AC01・10 | 既存 WavWriterClosed で同じ専用領域の script 一文字を同長変更し BackendUnavailable、BeforeAnalysisRun 未到達を確認する。LaunchExe 読取中に EXE・script の書込と改名、インストール親・作業親の改名を試し、拒否と正常解析、解放後の対照操作成功を確認する。親の削除共有拒否は対象ディレクトリへの DELETE 権限の開閉を同じ条件で前後比較し、子ファイル単体のロックと分ける。 |
| A　AH-AC01・06・09 | 既存の BeforeAnalysisRun で mono.wav に削除共有なしの独立読取ハンドルを保持し、実際の TempDir.close 失敗と残存を確認する。正常解析相当は BackendFailed、同時取消し／期限／同じフックの注入 Err(ResourceLimit) は元エラーを保つ。残存中も回収済みなら次の通常解析が成功し、警告はその後にも take が true→false。保持を解除し所有分だけ片付ける。後段到達と正常な対照例を照合する。 |
| B　AH-AC01・09 | 60秒の合成波を使い Resumed で所有子の待機が WAIT_TIMEOUT、Job 稼働数1を確認する。別実体の解析と新規構築が拒否され、再度生存を確認してその場で実 token を取消す。固定 sleep で稼働を推測しない。Cancelled、独立ハンドルの最初の終了確認、稼働数0、作業回収、警告なし、次の正常解析を要求する。要求→停止確認→戻りを記録し、生存を観測できなければ未成立である。 |
| B　AH-AC01・06・09 | 回収証拠の注入は通常終了と起動後取消しを別々の隔離プロセスで行う。実終了・稼働数0を独立照合し、順に ResourceLimit／Cancelled、報告なし、残存 script・WAV と親の保護、警告 true→false、別実体と新規構築の継続拒否を確認する。後続は有効な期限・入力で hash／WAV 到達0。拒否だけでは下層の停止フラグと区別できない。 |
| C　AH-AC05・09・10 | 下記の最大入力で実資源と時刻を測る。上限内かつ正常解析・全回収を要求する。 |
| D　AH-AC01・09 | 既存の合成子専用 `ProcessLimits` と `supervise` を使う。合成親から同じ fixture の孫2個を順に起動する。既存私用32 MiB 制約で、各孫単独の18 MiB 確保・全ページ書込は成功することを先に示す。1個目が保持を通知してから2個目が同量を試す。両者の起動と要求到達、同時成功なし、MemoryLimit または実割当拒否の記録と既知 OOM 分類、終了回収を要求する。起動失敗は証拠にならない。製品の512 MiB設定は不変である。 |

各隔離試験は既存の `current_exe --exact` 方式で一段のみ起動し、外側が所有する一時領域に完了記録を残す。内側の実行1件、記録、終了の全てを確認する。停止失敗の注入後は内側プロセスが終了してから外側が保護解除を確認する。期限付き同期と所有ハンドルによる回収を使い、初回失敗・観測不能・救済を合格へ変えない。終了不明なら領域を保持し、未知のプロセスや作業物に触れない。

## C の測定と引継ぎ

- 単独試験プロセスで 48 kHz・60秒・200 Hz・振幅0.4 の合成 mono を用意し、new 前から extract の後処理完了まで同じ絶対期限60秒を渡す。版確認と解析を別に記録する。1–6001フレーム、時刻有限・範囲内・厳密増加、有声あり、有限 F0 は195–205 Hz。標準出力は1,048,576 bytes 以下、標準エラーは空であり上限65,536 bytes。内容を記録しない。
- WAV 書込完了、起動直前、再開後、停止後の実ファイル名と長さを列挙し、返却後に消失を確認する。単調に生成して保持する既知2ファイルは `58 + 48,000 × 60 × 8 + 570 = 23,040,628` bytes、作業上限64 MiB。予算算式、観測した最大論理長、物理ディスク割当を混同しない。未知ファイルがあれば調査し、観測点間の任意の一時書込まで否定しない。
- 保有 Job を試験側から直接照会し、設定値、`PeakProcessMemoryUsed` と `PeakJobMemoryUsed` がそれぞれ正で536,870,912 bytes 以下、後者と `output.peak_job_bytes` の一致、終了時 ActiveProcesses=0 を確認する。物理メモリは [既存の試験例](../../src/backup/export_v2.rs) と同じ `GetProcessMemoryInfo` で親と子の PeakWorkingSetSize を個別に bytes で記録する。子は再開後と終了後の有効ハンドル、親は返却までの試験プロセス全体である。最終値の取得不能・0・矛盾は欠測とし、途中値や個別最大値の和で補わない。コア所有バッファ64 MiB とプロセス全体の物理量は別である。
- 保存順は原音・試行確定→解析→警告取得→結果保存を維持する。全体失敗は部分結果を発行しない。停止未確認なら作業物・占有を維持し、自動再開しない。残存容量の計上、復号を含む共通期限と両ホストの合計バッファ確認は I6 へ渡す。UI・配布・実音声精度は本設計の対象外である。
- 親が所有を確定し、限定独立設計レビュー後に試験作者→実装→独立実行→事後レビューへ渡す。`cargo test --manifest-path tools/acoustic-analysis/Cargo.toml --features praat --locked --offline --lib praat_unit::stage3:: -- --list` で実在名を固定し、末尾を `-- --test-threads=1 --nocapture` に替える。D は同 manifest・feature・locked・offline の `cargo build --bin acoustic-test-child` を先行する。変更前後の署名、実行件数と未成立、既存の関連回帰・整形・差分検査を記録する。
- 現 `process_unit.rs` は [A1 実行記録](process-cancel-a1-runner.md) と一致する。監督処理・合成子の差分では [更新後の M1 証拠](process-cancel-a1-user-green.md) を新しい実行ファイルの合格に流用できない。必要な再受入は通常ユーザーで既存の同名 exact 1件を別実行し、外側 Job なし等の既存条件が成立しない場合は未確認で親へ戻す。権限・環境・旧個別承認の変更や転用は行わない。C1 は第1・2段階の結果と接合して別途判定する。
