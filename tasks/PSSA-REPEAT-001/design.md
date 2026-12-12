# PSSA-REPEAT-001 固定2入力の反復入口 — 内部設計 V1

2026-12-12。入力は親が承認した[仕様 V1](spec.md)、[計画 U2](../PSSA-PRESERVE-001/plan.md)、[PPS-S04〜S10](../PSSA-PRESERVE-001/spec.md)である。親から仕様承認とCLI・配置の確定を受領した。設計者指定は gpt-6-astra / high、実行provider値とusage開始/終了カウンターは未取得である。U1保存点は親報告 `bba962b`。本書だけを所有し、実装・テスト・旧資料・設定を変更しない。親の設計確認を反映した。独立Preは実行前に行う。

## 結論と根拠

元97件と固定入力は、元の絶対パス・固定hashを持つ読取専用の監査対象として維持する。実行するPython/PowerShellは追跡した入口と公開snapshotから機械派生した新規ファイルに限る。未追跡旧ディレクトリを `sys.path` に加えず、そのPythonをimport/execせず、そのPowerShellを起動/dot-sourceしない。元入力2件の本文も静的解析だけに使う。これは同端末の反復入口であり、未追跡の監査対象データを不要にする移植ではない。

読取で確認した根拠は次のとおりである。リンクは公開snapshotを指し、元資料は同じ相対配置のローカルbaselineにある。

- [official.py](../PSSA-PRESERVE-001/snapshot/stage3-formal-r2/official.py) の `binding` はserial-realの84 pinsに前manifestと12 localを加え、97 pinsを構成する。`collect`、`recompute`、`verify_witness`、`review_run` が保存物・許可・時刻・実終了を接合する。
- [scan.py](../PSSA-PRESERVE-001/snapshot/stage3-formal-r2/scan.py) は旧manifestを読んで終わらず、原本→承認コピーの差分、別個の6入力実体、設定探索、Utility DLL、fixture manifestまで再構成する。`seen` とdirectory cacheは一回の照合内に限る。
- [gate.py](../PSSA-PRESERVE-001/snapshot/stage3-next/gate.py) の `plain`、`pin`、`read_bound_input`、`check_settings`、`store_new` は既存の経路・別名・設定不在・CreateNew/fsync/読戻し境界である。
- [Invoke-Serial.ps1](../PSSA-PRESERVE-001/snapshot/stage3-formal-r2/Invoke-Serial.ps1) は配置から実行rootと依存4点を決め、manifest全pinsを各回照合する。[job_serial.py](../PSSA-PRESERVE-001/snapshot/stage3-serial/job_serial.py) はsuspended起動→Job所属→再開、許可通信、終了・両EOF・稼働0、拒否優先を担う。
- [report.py](../PSSA-PRESERVE-001/snapshot/stage3-formal-r2/report.py) と [record.py](../PSSA-PRESERVE-001/snapshot/stage3-formal-r2/record.py) はlaunch保存後の再照合とreport実終了を分離して保存する。旧recordの固定SHA・保存先を今回値へ束縛し直す必要がある。

旧97件を追跡版97件に置き換える案は採らない。保護対象そのものと実行対象を取り違え、PPS-S10の前後照合を縮めるためである。旧コードの直接importも採らない。別checkoutの入口が未追跡コードで動く暗黙依存を残すためである。監督や解析器を全面再実装する必要はなく、承認済み採取・統合・Job・外側証跡を再利用する。

## 公開入口と配置

親確定のCLIは次である。実行するPython実体は旧束縛と同一の3.14.3を必須とする。`<...>` は説明用であり、独立Preでは完全な実値を固定する。

```text
python -B -E -S <checkout>/tools/pssa/repeat.py prepare --baseline <absolute-baseline> --id <id> --until <ISO-offset>
python -B -E -S <checkout>/tools/pssa/repeat.py review  --baseline <absolute-baseline> --id <id> --until <ISO-offset> --sha256 <prepared-manifest-sha>
python -B -E -S <checkout>/tools/pssa/repeat.py run     --baseline <absolute-baseline> --id <id> --until <ISO-offset> --sha256 <prepared-manifest-sha>
python -B -E -S <checkout>/tools/pssa/repeat.py audit   --baseline <absolute-baseline> --id <id> --until <ISO-offset> --sha256 <prepared-manifest-sha>
```

`baseline` は元 `tasks/PSSA-PIPELINE-V2-001` の正規絶対パスを明示する。親repoは旧manifestのcwdと同一でなければならず、入口のcheckoutをcwdと取り違えない。自動探索・別候補fallbackはない。起動時cwdも元repoに一致させる。入力指定・任意out・規則・資源上限を変える引数は設けない。

IDは `[a-z0-9]+(?:-[a-z0-9]+)*` に完全一致し、`PV2-` を付けたrunIdが既存の128文字制限内であることを要求する。旧stage2/3のID・Windows予約名・末尾ドット/空白・区切り・大小文字同一視・別名衝突は拒否する。ISO期限は日時・秒・UTC offsetを必須とし、日付のみ、naive日時、非有限値、期限切れを拒否する。正規化した時刻を予約へ保存し、後続コマンドは同一値を要求する。新規実行期限を旧manifestの過去期限へ戻さない。今回Preでは2026-12-13 04:34:44 JST以下に固定する。恒久入口に今回の作業期限を新しい恒久期限として埋め込まない。

```text
<元repo>/target/pssa-runs/<id>/       # mkdirによる排他的な一回限りの予約
  request.json                       # baseline、ID、期限、元cwd、候補識別
  claim.json                         # 実行権と最初の照合前の時計
  finish.json, saved.json             # record実終了・その保存後時刻
  observed.json                       # CLIが観測したsupervise実終了と受領のSHA
  runtime/                           # 機械派生したPython/PSと来歴
    *.py, rules.txt, Invoke-Serial.ps1  # 全Pythonを同じ階層に置く
    terminal.json                      # report実終了の一回保存
  stage3-next/                         # PS依存4点
  stage3/<id>/                         # 今回AREA
      manifest.json
      reserved.json
      run-01/                        # 回別raw/result、process、入力、集合
      outer.json verified.json final.json witness.json launch.json

```

runtime直下に全Pythonを置く。旧監査用のreference.pyと今回用のofficial.pyの名前空間を分ける。PS依存4点は `Denial.ps1`、`Add.ps1`、`Seal.ps1`、`seed.txt` である。生成先を元baselineへ戻すpathは許容しない。監督processのcwdは元repoのままであり、ソース配置だけの変更で設定探索は変えない。`review` と `audit` は読取専用で、後者は実行せず既存の完全証跡を再計算する。`run` 自体もreview相当の検証を再実施し、事前reviewの結果を使い回さない。期限後の読取auditは、記録された実行時刻を検査するのであって実行の追加許可ではない。

## モジュール境界・型・所有

実装本体は次の4ファイルに限定する。独立レビューで外側の実終了と保存後時刻を検査する責任を分けた。生成物を本体ソースとして手修正しない。将来の分割は責任の不足が判明した場合だけ計画へ返す。

| モジュール | 入出力契約と責任 | 変更しない機構 |
|---|---|---|
| `tools/pssa/repeat.py` | CLI→`Request`、予約、prepare/review/run/auditのdispatch、exit伝搬。外部入力をここで検証 | 解析・判定を実装しない。ループ再試行なし |
| `tools/pssa/render.py` | 復元済みsnapshot→生成bytes。一意な置換のみ。入力復元、生成物hash記録とCreateNewはrepeat.pyが担う | policy、Job、採取・統合・許可schema・各上限の意味 |
| `tools/pssa/bindings.py` | `Request` +旧固定manifest+生成来歴→`BoundRun`。旧束縛再構成、今回実体追加、前後検査、正規manifestの再構成 | 旧97件と追加前の固定期待、元6入力実体の別名検出 |
| `tools/pssa/supervise.py` | 検証済みruntimeに複製。recordのJob監督、実終了と保存後の時計、監査 | recordまでの多段検査・終了条件 |

型はPythonのdataclass/明示的辞書schemaで足りる。新しいREST層・DB・プラグイン機構は不要である。

- `Request`: action、baseline、id、runId、untilのoffset付き正規値とepoch、sourceCheckout、元cwd、runRoot、manifestSha（prepare以外は必須）。読み取り後は不変である。
- `FilePin`: canonical absolute path、正のlength、uppercase SHA256。ファイル実体IDは検査時だけ保持し、前後検査を省く永続cacheにしない。
- `BaselineIdentity`: 元formal-r2 manifest SHA `B4D615EAF72BCB716D244A1FD4DCABA9E79CB585F0B1EB6567EA40065ABA339E`、旧97 pins、認定原本・コピー・fixtureの別個の6実体、旧設定探索、元runtime識別、旧期限。過去結果のaccepted値は今回の判定入力にしない。
- `GeneratedSet`: 追跡4ファイル、使用snapshot項目、公開/復元hash、許可された変換、生成後pin、出力一覧。絶対端末値を含む記録はrun内だけに保存する。
- `BoundRun`: schemaVersion 2の既存manifestを継承し、今回のID/root/argv/期限、旧pinsと追加実行pinsの和集合を持つ。旧97件の値は同一であり追加分と件数を区別する。生成来歴もpinへ束縛する。
- `ProcessEvidence` / `PassReceipt` / `Permit` / `TerminalPacket`: 既存schemaを維持する。Pythonのboolとintの同一視を避ける `g.exact` と厳密JSON decodeを再利用し、stdout/外部JSONは未検証データとして扱う。

CLIが予約を所有し、generatorがruntimeを一度だけ所有する。解析子は割当済み回のraw/resultだけを保存する。controllerがprocess/入力/集合、verifyがverified/final、launchがwitness、reportがlaunch、recordがterminalを各一回所有する。同じファイルを別processが追記・上書きする経路を作らない。

## 旧束縛と新規実行の分離

旧 `scan` / `official.binding` の検査を機械派生して維持する。ただし旧データ用contextと今回実行用contextを明示して分離する。旧contextのROOT/HERE、旧期限、旧command、旧serial manifest・source hashは元値であり、これによって旧manifestのcanonical全bytesを再構成・比較する。今回contextは生成先、今回期限、今回commandを持つ。共有moduleのglobal値を一時的に書き換えて前後させる方式は、再入・例外時の混線を作るので使わない。独立namespaceまたは引数を持つadapterで境界を保つ。

旧contextが実行する関数の由来も追跡snapshot/本体に限る。旧pathは読取データ用でありimport解決先にしない。旧deriveの検査が読む原素材もデータとしてhash検査し、旧deriveを起動しない。復元値は検証済みbaseline manifestからROOT/PWSH/PYTHON/MODULEを一意に得る。公開台帳と使用snapshotのhashを照合し、定義されたplaceholderだけを復元し、原本hash/長さへ一致させる。未解決・衝突・曖昧な置換は停止する。台帳の固定hashは保全READMEの値と照合する。

生成変更の許可範囲は、ID・出力配置・期限・import先・旧/今回context接続・追加pinだけである。各置換は期待原文の出現数を検証し、任意文字列の一括置換にしない。`collect`、receipt/permission、policy、Job、PS採取/保存/許可driver、外側replayの関数本体は維持する。差分と不変部分のhash/比較は独立Preの確認対象とする。

各 `bound` 呼出で旧束縛を再構成し、今回4ファイル・使用snapshot・生成物・来歴のpinを照合する。旧97件+6入力と追加実行依存を共通の実体ID集合で検査する。path一致・hardlink・reparse・case aliasの衝突を拒否する。入力と同じパスを新規pinとして重複登録しない。原本2件の関係はCollectorの承認済み型宣言1行追加、Assertions全bytes同一を維持する。77件等の下位束縛を現在hashから期待値へ再固定せず、旧固定manifestへの推移的な一致で検証する。

設定探索は旧 `check_settings` と同じ元cwdと入力各親からrootまでの `PSScriptAnalyzerSettings.psd1` 不在一覧に一致させる。原本・fixtureの探索も旧binderどおり確認する。生成先の設定を採用したり、新しいcwdを設定探索へ混ぜたりしない。modulePathHash、Utilityの配置・DLL、PowerShell/Python/PSSA実体の不一致は停止する。同一照合内のdirectory cache以外、prepare→run、前→後、回→回、枠→枠の検査結果共有はない。

## 状態・保存順・回復

```text
未予約 → 予約済み → 生成済み → manifest保存済み → Pre確認済み
                                                    ↓ run再照合
                 実行予約済み → Collector(Base→Help→Reserved)
                              → Assertions(Base→Help→Reserved)
                              → collection → verified/final
                              → witness → launch → terminal → finish → saved → observed → audit → 独立Post
```

Pre確認済みは運用gateであり、ファイルの存在だけでは独立承認を表さない。正常returnの6 flagsとraw/result、受領、独立読戻し、束縛、残量を照合してから次回Permitを送る。通常診断だけなら同入力の3回を終えて統合し、次入力をNotRunとする。Parser/例外/未知型・規則/欠測/誤所属/不正許可/保存失敗では次回を開始しない。

保存順は既存の `raw → result → receipt → supervisor readback → permit`、入力process→入力summary→collection読戻し→verified→final→witness→launch→terminalを維持する。各保存はCreateNew、flush/fsync、実長/hashと読戻しである。循環参照を避け、後の記録だけが前の保存物hashを持つ。自分の最終hashを自分に入れない。生成来歴はmanifest前に保存し、manifest hashは予約後の外部引数と後続証跡へ渡す。

CLIは最初の照合前のQPCを記録し、子起動前に `claim.json` をCreateNewで排他的に確保する。競合敗者は子を起動せず保存物を変更しない。内部の `reserved.json` も一回限りである。事前 `exists` だけで二重runを防いだことにしない。prepareの途中失敗もIDを消費する。失敗・取消し・期限・終了不明から準備状態へ戻らず、部分保存を保持する。同じIDで補完・再開・自動retryしない。新IDでの別検証には原因・修正・影響・独立確認を要し、今回の第3枠はない。

実アクセス拒否・exit 4は最優先の終端状態である。新規failure保存、post照合、再読、追加試行を行わずexit 4を親へ伝える。既存Job所有ハンドルの解放以外の追加照会/操作を足さず、kill-on-closeと既存例外処理を保持する。通常失敗でも回収を証明できなければ未完了であり、後続枠を開始しない。

## 時計・非同期・取消し境界

実行は同期CLIだが、解析子と外側監督は既存のJob/pipe非同期境界を持つ。入力開始tickはその入力の最初のboundより前、集合開始tickは集合最初のboundより前である。prepare/reviewは追加の事前確認であり、実行中に必要なboundの代替ではない。1入力内の3回、import、Parser、許可待ち、保存、process実終了、統合、後照合を作業9秒未満へ含める。入力summary保存後10秒未満、最初の集合照合から外側保存・完了確認30秒未満である。

全体の起点はCLIで引数・依存を照合する前のQPCである。そこから30秒未満にrecord実終了、証跡の再照合、finish保存後のtick、savedの保存読戻しと再照合を要求する。savedはfinishの参照と保存後のtickを保持し、CLIはsuperviseの正常終了と標準出力、保存後の30秒未満を確認して外側の受領observedを保存する。auditは新しく再計算した出力とこの受領を照合し、欠測時には不成立とする。独立PostではCLIの実終了・受領と突き合わせる。旧 `record` の外側計時、`report` 開始、`launch` のbatchを区別して保持する。外側の必要な照合を時計外へ移動しない。record保存後の確認も実測し、保存前tickを最終完了時刻と扱わない。旧値を新runへコピーしない。manifestの今回期限を全監督へ伝え、旧 `launch` の残り31秒確認を保持する。JobのQPC cutoffは既存9秒/30秒と今回絶対期限の残りから得る上限を越えない。単調時計の起点・周波数・観測順の条件を変えない。

Ctrl+C/KeyboardInterruptと期限は後続開始を止め、既存Jobの停止→直接子終了→稼働0/両EOF確認を通す。既存 `on_error` 経路だけで両EOF証拠まで得られない取消しは未完了として扱い、成功・完全回収を推定しない。正式な取消し確認は合成Job対照で行い、対照のcancel_at/cancel_treeを本番CLIの上限変更引数として露出しない。

512 MiBはJobツリーのコミットであり物理常駐量ではない。残量は入力の3回合計256出現・raw 2 MiB・失敗要約64 KiBのまま引き継ぐ。文字列8192 UTF-16単位、受領128 KiBも保持する。境界時刻一致は非成功、量は超過時に非成功である。起動回数は2解析子6回・許可4件・同時1・retry0・予熱0・Full0である。

## 要件対応・テストseam・引継ぎ

| 受入ID | 主担当境界/状態 | 独立確認の焦点 |
|---|---|---|
| PRP-S01/PRP-S03、PPS-S05/PPS-S10 | bindingsの旧/今回context、GeneratedSet | 別checkoutから元cwd/入力を維持。97件+6実体の改変・欠落・alias、匿名化入力のみ、設定出現、runtime/module driftを開始拒否 |
| PRP-S02、PPS-S04/S08 | Request→予約→manifest→reserved | 同ID、使用済み/部分出力、競合prepare/run、旧領域/reparse/case alias、期限/manifest引数不一致で解析起動0。既存bytes不変 |
| PRP-S04、PPS-S04/S06 | Pre→run→audit→Postの各枠 | 同一候補・2新規ID/出力、枠1不成立で枠2 NotRun。成功の合算なし、外側実終了と最終保存後時刻 |
| PRP-S05、PPS-S05/S06/S07 | collect/receipt/permission/recompute/Job | 6 flags、全出現・残量、順序/PID/hash/残量の不正許可、9/10/30境界、量境界、2子6回4許可と旧判定の不変 |
| PRP-S06、PPS-S08/S09 | 各途中状態→停止/未完了/拒否 | 通常診断と解析異常の停止位置差、EOF/stderr/active、保存短書き、取消し、期限、実拒否の追加操作0 |

テスト作者は `tasks/PSSA-REPEAT-001/test_repeat.py`、`tests.md` と必要な隔離fixtureだけを所有する。本体4ファイルと同時編集しない。純粋seamはRequestのdecode、限定置換、旧/今回contextの分離、manifest構成、pin集合とファイルidentity照合、コマンド組立である。clock/FS/runnerを合成対照へ差し替えられる境界を持たせるが、本番CLIにテスト用skip/許可/上限緩和スイッチを作らない。

テスト期待は旧採取・許可・終端対照を継承し、実装結果から作らない。合成拒否と実拒否を区別し、実PermissionErrorを捕捉してテスト継続しない。旧snapshot対照は原本や使用済みrunを書き換える実行を含めず、必要なものを隔離fixture/生成物に対して実施する。`audit` の偽成功、古いterminal、欠けた保存後tick、失敗後再run、別manifest/別run参照を独立に否決させる。

実装者へは4本体ファイルと機械派生差分、テスト作者へは上表と失敗seamを渡す。runnerはPreで固定した完全コマンド・候補版で2枠まで逐次実施する。第1枠はauditと独立Post成立後だけ第2枠へ進む。実行ログ・前後保護対象・pin内訳・生成来歴・各時間と結果をrun別に保存し、自動公開しない。親/計画者が具体的ID・期限・コマンドとreview対象版を確定する。

残る実証リスクは追加pinsと生成照合の計時費用である。過去の7.545秒等から新入口の9秒成立を推定できない。時間に収まらなくても前後照合・旧97件・独立Postを削らず、失敗を保持して親へ戻す。UI変更はなく、日本語入力・ボタン中央揃え・拡大・狭幅表示は非該当である。日本語を含む端末path/JSONはUTF-8と既存UTF-16長制限で扱い、shell文字列連結ではなくargv配列で渡す。

設計作業の検証は参照先・要件ID・所有範囲の静的確認までであり、生成・動的試験・旧証拠再実行・アプリbuildは行っていない。仕様を変える未解決点は検出していないが、旧/今回contextの分離が既存検査を完全に保持すること、追加依存込みの時間成立、取消し時の観測範囲は実装・独立レビューで確認すべき事項である。
