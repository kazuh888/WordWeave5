# PSSA-PRESERVE-001 U1 保全設計

2026-12-12 JST。設計対象は選別保全のみである。[計画](plan.md)の U1 指定は gpt-6-astra / medium、実行メタデータは未取得である。[仕様](spec.md) V1 の PPS-S01～S03、S10 と拒否条件は親のレビュー承認を受領した。U2 の恒久入口・33入力・ET3は本設計に含めない。設計者の所有は本書のみであり、保存版・台帳・検査・git操作は親へ引き継ぐ。

## 境界と受入対応

本単位はファイルの保全契約である。製品UI、REST、非同期サービスを追加しない。api-and-interface-design の契約・境界検証・入出力分離を適用する。UI、日本語組版、両軸ボタン中央寄せ、倍率、狭幅ウィンドウは製品変更がないため非該当である。

| 受入ID | 所有データ／境界 | 状態・確認点 |
| --- | --- | --- |
| PPS-S01 | 親の `snapshot/`、`inventory.json`、公開用判定要約 | 選別一覧と保存物の集合一致、必要な推移依存、内容検査、staged対象一致 |
| PPS-S02 | 原本は読取専用、公開コピーと無記名トークン、非公開の復元対応 | 原本hashと公開hashを分離し、逆置換の全bytes一致をローカルで確認 |
| PPS-S03 | 判定要約、`evidence.json`、親のcommit/push記録 | 独立review後に固定差分をstage。ローカル保存とremote反映を別状態にする |
| PPS-S10 | 親の保護対象前後照合、独立review結果 | 保全の成立を恒久化や新しい解析成功へ拡張しない |
| PPS-S09の拒否条件 | 全操作の中止境界 | 実アクセス拒否またはexit 4で追加保存・再照会・迂回なしに親へ連絡 |

## 保存単位と型

`snapshot/<原本基点からの相対名>` に stage1-full、stage2、stage3-r1/inputs、stage3-next、stage3-serial、stage3-formal、stage3-formal-r1、stage3-formal-r2 の選別物を置く。具体的allowlistの正本は親の `inventory.json` とする。全ディレクトリの一括コピーを契約にしない。生結果、実行ログ、実端末値の復元対応は公開保存物から除外する。

台帳は親指定の `schemaVersion: 1`、`sourceBase: "tasks/PSSA-PIPELINE-V2-001"`、`files` 配列である。各要素は `path`、`source:{sha256,bytes}`、`public:{sha256,bytes}`、`tokens:{token:count}`、`purpose`、`acceptance` を持つ。`path` は基点内の一意の相対名、hashはSHA256、bytesと置換回数は非負整数として境界で検査する。絶対名、親参照、重複名、保存域外へ解決する名前を拒否する。`source` は原本の実bytes、`public` は公開コピーの実bytesであり、相互代用しない。

公開コピーだけに端末ルートの可逆置換を適用する。原本内に既に同じトークンがある場合、複数対応が同じ表現へ潰れる場合、置換回数または逆置換hashが不一致の場合は候補を受理しない。変換の実値は公開台帳へ入れず、親が既存ローカル対応から検証する。公開検査だけではこの逆置換確認を再現できないことを結果に残す。

BOMは全件で保持する。公開用の `stage1-full/spans.json` と `stage1-full/bound-spans.json` は元の改行がそれぞれ99件と29件すべてCRLFであった。Gitの空白検査に合わせ、公開側のこの2件のみLFで記録し、逆置換時に全LFをCRLFへ戻す。親は `core.autocrlf=false` を確認済みであるが、属性による変換の有無も含め最終的なgit内容と公開hashの一致を検査する。LF化だけを理由に原本全bytes一致を宣言する方式は採らない。

`evidence.json` は旧証拠の相対名・SHAと公開用判定要約の参照である。証拠のhashは内容の同一性識別に限られ、非公開の生証拠の内容・判定を公開側だけで独立再検証した証明にはならない。保存物一覧と証拠索引を別データとして扱う。

## 既存コードから確認した依存と実行境界

| 保存対象／既存入口 | 依存と保全時の扱い |
| --- | --- |
| stage2/test_gate.py、test_flow.py | 同じstage2の `gate.py → job.py, policy.py`。合成データ、メモリ上の差替えで契約を確認する候補である |
| stage3-formal-r2/test_formal.py | `official.py → stage3-serial/serial.py → stage3-next/gate.py, policy.py, job.py` と `job_serial.py, derive_job.py`、同段の `scan.py` を必要とする |
| stage3-formal-r2/test_chain.py | 上記に `report.py` を加える。`job_serial.run`、`g.measured`、保存・読取りを模擬実装へ差し替える。正式入口に似た呼出名だけで実起動を許可しない |
| stage3-formal-r2/test_load.py | 同じ依存と `official.py`、`report.py` の実ファイル読取り。メモリのみではなく、読取専用の葉・祖先検査である |
| stage1-full/Test-Wire.ps1、Test-Receipt.ps1 | 前者はGate/Wire、後者はInvoke-Seriesの関数抽出とexpectations/Gateに依存する。今回の自動実行候補には加えない |
| stage2/Test-Budget.ps1、stage3-serial/test_serial.py | 前者は実PSSA import、後者は模擬子起動を含む。ファイル名だけでインメモリ対照と分類しない |

job系はimport時にWindowsの `_winapi`、`msvcrt`、kernel32、QPCへ依存する。解析子の実起動なしでもWindows実行環境が必要であり、汎用OSでの実行を保証しない。同名 `gate` / `policy` のPythonモジュールキャッシュが段階を混ぜないよう、stage2対照とformal-r2対照は別の検査processで行う。bytecode保存を抑止し、依存の欠落を旧原本から補う検索パスを加えない。

`official.binding` / `scan` は旧manifest、固定hash、消費済み出力先を参照し、`gate` は固定絶対期限と旧環境条件を持つ。これらの履歴上の束縛は変更せず保全する。選別保存は履歴の全ランタイム依存を配布することではない。許可する検査入口に必要な依存閉包と、起動不可の歴史入口を区別する。恒久入口へ転用する設計はU2へ戻す。

## 保存順序、停止、回復

状態は `選別中 → コピー照合済み → 独立確認済み → commit済み → remote確認済み` とする。前後の保護対象照合・公開内容検査の不成立時は次状態へ進まない。先に原本識別と公開コピーを作り、公開hash・台帳・証拠索引を照合し、独立reviewを経て、親だけが確定した対象をstageする。review後の修正は影響する確認を更新してからcommitする。

この順序はgit公開の手順であり、履歴上の解析raw→result→読戻し→許可の保存手順を置き換えない。保全中は解析子、Job、旧 `prepare/launch/execute` を起動せず、並行する解析の取消し機構も新設しない。保全検査の取消し・期限時は新規工程を止め、途中物を合格扱いしない。

通常の照合失敗では原本を修正せず、不一致を担当へ返す。commit後にpush不成立ならcommit済み・remote未確認と記録し、確認できるまで完了としない。remote到達が不明な状態から別内容のcommitを作って成功扱いしない。実拒否・exit 4では通常の障害記録より即停止を優先する。作業期限は2026-12-13 04:34:44 JSTである。

## 独立確認と引継ぎ

実装担当は `verify.py` に公開物・一覧・hash・相対配置の機械照合を用意する。runnerは作業木の原本参照だけで済ませず、stage済みまたは確定commitから取り出した内容の検査対象識別を記録する。公開hashとの一致、Python/PowerShellの構文、実行候補5入口の推移依存と副作用境界を確認し、許可されたインメモリ／読取対照のみを実施する。構文解析は本文実行/importの代替ではなく別の検査である。

テスト作者／reviewerへの反例は、一覧からの欠落・余分・重複、公開bytes/hash不一致、トークン衝突・残存端末値・逆置換不一致、旧原本からの暗黙import、stage2とformal-r2の同名module混入、公開対象に生結果混入、push失敗の完了誤記である。期待値を保存コピーに合わせて変更しない。構文成功と旧実行再現、合成対照成功と新PSSA解析成功を区別して報告する。

公開要約は旧C06 primaryIdentity FAIL、独立入力A起点のR2、旧Partial/NotRun、正式初回・訂正1の期限失敗を保持する。正式訂正2の成功は固定2入力だけである。保全検査の合格を旧失敗の解除、原例外解消、元33入力適用、ET3復帰と称しない。

設計根拠として既存のstage4判断、上記ソースと対照、計画・承認対象仕様を読取り確認した。設計者は試験・解析・git変更を実施していない。公開用の具体allowlist、非公開復元対応の利用可能性、公開内容の最終検査、git内容に対する対照結果と独立reviewは親とrunnerへの残作業である。開始・終了usage、週枠、provider実行model/effortは未取得であり、親のタスク測定へ欠測として引き継ぐ。
