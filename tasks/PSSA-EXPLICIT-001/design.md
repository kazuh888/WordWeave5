# PSSA-EXPLICIT-001 差分設計

2026-12-13。状態：独立設計レビューの指摘2件を反映済み。[承認済み仕様](spec.md) PEX-S01〜S06、先行登録各0件を要求する確定追補、今回の実行前計画 に基づく。親の確定指示に従い規則は全51件＝Base49＋Help1＋Reserved1、停止条件は実アクセス拒否または終了4/5である。旧[REPEAT設計](../PSSA-REPEAT-001/design.md)のCLI、schema、状態・保存・時計・独立Pre/Postを継承し、本書では差分だけを定義する。

所有は本書のみである。AGENTS.md、開発体制、KPIと `agent-skills:api-and-interface-design` 全文を確認した。UI変更はなく、日本語入力、両軸ボタン中央揃え、拡大・狭幅表示は非該当である。日本語を含むパス・JSONは既存UTF-8/argv配列の契約を継承する。

## 最小変更とコード上の根拠

本体の変更対象は次の4件、新版の本体全体は既存 `supervise.py` を含む5件である。旧snapshot・台帳・旧テスト・期待・証拠を編集しない。旧版は親確認済みのHEAD `76c7ddf` と旧別配置に保持する。

| 対象 | 責任・内部契約 |
|---|---|
| `tools/pssa/management.py`（新規） | Management固定属性とPSの純粋変換 `instrument(source: bytes) -> bytes` を所有する。FS読書き・process起動をせず、各変更spanが期待回数でなければValueErrorとする。固定長さ/SHAを生成binderへ渡すための定義もここへ集約する |
| `tools/pssa/render.py` | 既存 `render(files, baseline, key, until) -> dict[str, bytes]` を保持。ID差分の適用後にManagement変換を呼び、生成 `job.py` / `job_serial.py` に終了5の即時伝搬だけを追加する |
| `tools/pssa/bindings.py` | `generate(source, baseline, key, extra)` の旧referenceを不変にし、今回の `official.binding()` へ固定Managementの2依存と固定属性照合を追加する。cfgから再構成できる絶対パスを使い、生成時の実体探索をしない |
| `tools/pssa/repeat.py` | `PROGRAMS` にhelperを追加し、requestのprogram hashとADDITIONALへ自動的に含める。`dispatch` の捕捉済み終了4/5を出力・読取り・保存より先にそのまま返す |

根拠は [render.py](../../tools/pssa/render.py) の純粋生成と `_replace_once`、[bindings.py](../../tools/pssa/bindings.py) の旧103実体/97pins検査と追加束縛、[repeat.py](../../tools/pssa/repeat.py) のPROGRAMS→request→check→dispatchである。Management検査は 準備計測PSSA-MGMT-002の `v2/instrument.py` の属性別照合、追加依存は 同計測の `v2/prep.py` を参照するが、これらを実行時importしない。

正式PSの `Invoke-SerialPass` はmanifest検証・Utility読込み・JSON変換・`Assert-SerialSelection` の次に `Assert-AnalysisLaunch` を呼ぶ。同関数内に最初の `Get-Location` がある。この呼出し直前がManagement初期化の挿入点である。`Assert-AnalysisBindings` は各回の解析前後に呼ばれるため、再照合の既存seamとして使う。捕捉・集計・Permit・保存・receiptの本体は変更しない。

## 固定実体・データ所有

新しい外部引数や結果フィールドは設けない。`FilePin` は既存の `{length: int, sha256: uppercase-hex}`、`BoundRun` は既存cfgのままである。Managementの識別値はv2で固定された次の値を継承する。

| 属性 | 固定値／導出 |
|---|---|
| 名前・GUID・版 | `Microsoft.PowerShell.Management`、`EEFCB906-B326-4E99-9F54-8B4BB6EF3C6D`、`7.0.0.0` |
| psd1 | 固定 `g.HOST.parent / Modules/Microsoft.PowerShell.Management/Microsoft.PowerShell.Management.psd1`、16052 bytes、`E824426633C295ED111B69702F1D91B76294F2802DBD1D5409F8F7EB1C9322A9` |
| DLL | 固定 `g.HOST.parent / Microsoft.PowerShell.Commands.Management.dll`、1124120 bytes、`31A8FEAE2ED0C94F75C7973B7EA57A29F56C1FFA6300FFF82564C81EB71AB115` |
| cwd・検索 | `g.APP`／旧cfgのcwd、旧cfgの `modulePathHash`。旧固定値との一致を保ち、現在環境から期待値を再採取しない |
| 実読込み後 | Module.Path＝固定psd1、ModuleBase＝固定PSHOME、psd1親＝PSHOME配下のManagementディレクトリ、両コマンドAssembly.Location＝固定DLL、DLL親＝固定PSHOME |

今回binderはまず既存 `reference.bound` で旧97pins・別個の6入力を照合する。その後、既存ADDITIONALとManagement2実体を同一 `seen/cache` で `g.pin` する。重複path・実体alias・reparseを拒否し、2実体の取得pinを上表と完全一致させる。psd1隣の同名DLLの存在を拒否する。旧pinsを置換・削除しない。

旧138pinsにhelper1件とManagement2件が加わり、今回141pinsである（旧97＋既存追加41＋新規3）。新版の生成物集合は従来どおりであり、helperをruntimeへ別コピーする必要はない。helperは生成器の依存としてrequest.programsとmanifestのpinsへ入り、PS文字列・binderへ埋め込んだ固定属性は生成物hashでも拘束される。生成runtimeが追跡外のv2資料やtoolsディレクトリから追加importする経路を作らない。

PS側では検証済みmanifestのhost/cwdを読み、既存固定Utility DLLの親とも一致させたhost親からManagementパスを構成する。Importより先に、(1) `[Environment]::ProcessPath == $config['host']` の実行ファイル完全一致、(2) `$PSHOME == parent($config['host']) == parent(固定Utility DLL)` のディレクトリ一致を分けて検査し、cfg内の必須2pinsも照合する。同じディレクトリにある別の実行ファイルは(1)で拒否する。任意の `$PSHOME` へ追従せず、cfgの変更もmanifest SHA・旧binderで拒否する。公開ソースには端末固有絶対パスを埋め込まない。

## 各解析子の状態と順序

新たな永続状態は不要である。既存 `$FirstPass` を初回境界とし、状態は各解析子内だけで保持する。

1. **未読込み**：既存時計とmanifest/Utility/選択検査の後、Managementの固定パス・pin・PSHOME、PSModulePath hash・先行候補不在、PATH上の両コマンドの外部候補不在、psd1ディレクトリ内容と隣接DLL不在を照合する。v2のCore修飾・`-ListImported`・wildcard名による検索を用い、検査自体が自動Importしないようにする。
2. **初回Import直前**：`$FirstPass` の場合だけ `Get-Module -All` のManagement登録、Get-Location定義、Join-Path定義が各0であることを要求する。正規版の先行読込みも拒否する。既存定義を削除して回復しない。この検査の直後にCore修飾 `Import-Module -Name <固定psd1> -RequiredVersion 7.0.0.0 -Scope Global -ErrorAction Stop -WarningAction Stop` を1回実行する。
3. **読込み済み**：Management1件、両コマンド各1件とCmdletInfo型、実装型名、ModuleName、GUID・版・Module.Path・ModuleBase、Assembly.Locationと固定ファイルを照合する。型名は `Microsoft.PowerShell.Commands.GetLocationCommand` / `Microsoft.PowerShell.Commands.JoinPathCommand` である。競合・誤実体をコマンド利用前に拒否する。
4. **利用・各回照合**：検証済みのGet-Location結果がPathInfo/FileSystemかつ固定cwdであり、Join-Pathによるcwd＋`target` が `[IO.Path]::Combine` の期待結果と完全一致することを検査してから、既存 `Assert-AnalysisLaunch` へ進む。各回の既存 `Assert-AnalysisBindings` でも固定ファイル・module・両コマンド・cwd/結合結果を再照合する。2回目以降は0件条件とImportを実行せず、読込み済み同一性を毎回要求する。読込み解除・差替え後の再Importは禁止である。
5. **失敗**：同一性・Import・cwd・競合の失敗は既存の解析異常経路へ渡し、次回を許可しない。拒否は既存bootstrap/Denial判定へ渡し、通常失敗の保存へ落とさない。新しい診断ファイル・段階番号・準備専用早期returnを追加しない。

ModuleBaseの比較だけはv2どおり完全修飾を要求し、`TrimEndingDirectorySeparator` による末尾区切り1個とOrdinalIgnoreCaseを用いる。複数区切り・マニフェスト親へのOR条件・別版は受け入れない。他属性の比較強度もv2を保持する。PSModulePath先行候補・PATH外部候補の検査では存在しないディレクトリだけをv2どおり扱い、アクセス拒否を候補なしへ変換しない。

## 終了5・非同期・取消し

現正式版は終了5を意図的に生成しないが、子が5で終わる場合を通常失敗として保存してはならない。生成 `job.py` と `job_serial.py` の通常終了取得／Job停止後取得の各2箇所で、既存4判定直後に5なら `SystemExit(5)` とする。両ファイルとも取得箇所の期待数を検査して変換する。`on_error` はenrolledかつ `SystemExit(5)` なら追加stop/wait/status照会をせず戻り、既存ExitStackによる所有handle解放とkill-on-closeへ委ねる。4と5を同一コードへ潰さず、最外層へ5を伝える。

`SystemExit` は既存の `except Exception` に捕捉されない。したがって `g.measured`、official、report、record、superviseはその5を通常process結果として保存しない。CLIの `dispatch` も4/5をstderr/stdout出力・counter・observe・read/storeより前に返す。prepare/reviewの既存直接returnも維持する。実4/5後は親/runnerもaudit・Post・git照会・追加保存を実行しない。合成4/5対照には専用識別を与え、本物の拒否を捕捉して試験継続しない。

旧 `serial.binding()` の `job derivative` は、旧HEREの `job_serial.py` と旧stage3-nextを読む `derive_job.derive()` の比較である。renderは既に旧HEREを固定しているため、この旧照合は変更不要である。新runtimeのJobはGeneratedSet/request/pinsで拘束し、独立試験で「旧復元bytes＋上記の5対応だけ」を検査する。旧deriveの固定SHAや期待生成物を更新して通す方式は採用しない。

通常の期限・取消し・通常失敗では既存Job回収と両EOF/active検査を保持する。未回収を成功としない。初回Importも全回の再照合も入力9秒・保存後10秒・集合/外側30秒未満の既存時計内である。時計の再起算、予熱、資源/量上限変更、並行化はない。実際に時間へ収まるかは未検証である。

## 保存・A/B・回復

request/生成物→manifest→独立Pre→claim/reserved→回別raw/result/receipt→process/入力/集合→既存外側証跡→observed→audit→独立Postの順を保持する。CreateNew・flush/fsync・読戻し・保存後tickは変更しない。新規状態ファイルは不要である。失敗済み/部分生成IDを消さず、補完・再開・再試行しない。

親指定の別配置 `target/pssa-verify-explicit-001` に新版本体5件と固定82件を置き、元cwdから既存CLIで実施する。別配置も同じ固定元cfgを検証し、原入力を匿名化コピーで代用しない。新IDは `explicit-001-a` / `explicit-001-b`、期限は `2026-12-13T17:21:47+09:00` である。独立Preで両枠の候補/試験SHA、未使用出力、完全argvを固定する。A全成功＋audit＋独立Post成立までBは運用gateで禁止し、新しい常駐制御や自動Post承認機構は追加しない。A非成功はB NotRun、B非成功はAの証拠を保持して受入未達となる。

## 受入対応・独立試験への引継ぎ

| 受入ID | モジュール・状態／独立seam |
|---|---|
| PEX-S01 | managementの純粋変換、PS初回0件→Import→同一性。先行正規版・別版、片方だけ既存定義、Import欠落/順序逆転、重複span、再Import、Import失敗、競合・PATH候補を陰性対照にする。Base→Help→ReservedでImport1回、各回/前後照合は維持 |
| PEX-S02 | bindingsの固定2pinsとPS属性検査。パス/長さ/SHA/GUID/版/型/ModuleBase/Assembly親/Provider/cwd/結合結果を各独立に変える。ModuleBaseの大小文字・末尾1個は陽性、旧マニフェスト親・末尾複数は陰性。未検証の候補を探索して救済しない |
| PEX-S03 | Request/BoundRun→Pre→A→audit/Post→B。共通SHAの同一性は本体5件・固定入力・共通依存について照合する。生成物とmanifestのSHAは枠固有であり、A/Bで同じSHAを要求しない。生成18件はA/Bの承認済みID置換後に全bytesを比較する。出力別、A非成功とPost欠落でB実行0を確認する。実runはrunnerだけが各1枠行う |
| PEX-S04 | renderの許容差分と旧collect/receipt/permission/保存の不変比較。2子6回4許可、全51規則、Full0、同時1、9/10/30境界、量/Job上限、保存後tick欠測を継承する |
| PEX-S05 | 合成Job/APIで両Job×2終了取得点の5を注入し、観測後status/wait/stop/FS保存/出力0、5伝搬、既存handle解放を確認する。dispatchも4/5でobserve・store・clock・stream出力0。通常期限/取消しの回収経路と通常診断/解析異常の停止位置を維持 |
| PEX-S06 | PROGRAMS/request/追加pins、旧reference。helper改変/欠測、生成Job改変、旧97pin変更、2追加実体alias、旧/使用済みID・非上書きを拒否。端末絶対パスと追跡外importが公開本体にないこと、旧保全集合不変を独立確認 |

テスト作者は本体を変更せず、新作業の `test_explicit.py`、必要なPS合成fixtureと `tests.md` を所有する。生成bytes、PowerShell Parser、抽出した関数の隔離対照とfake Job/FS/clockが主seamである。実PSSA解析や本物拒否を回帰の準備として起動しない。旧REPEATのテストは旧期待を保持し、今回の明示Import・新依存・5の期待は新試験へ記述する。旧対照の全実行可否と選択根拠は独立作者が確定する。

実装者は上記4件だけを変更し、pure変換・binder・新規終了伝搬を実装する。段階計装、phase.bin、A自動/B明示切替、PREP_ONLY、v2診断用例外出力を移植しない。reviewerは初回前提、旧/新束縛の分離、5の伝搬全経路、生成許容差分を優先して確認する。helper追加による件数/来歴の漏れと時間超過が主要リスクである。既存helpersを再利用し、性能改善を理由に検査を省かない。

設計検証は現行コード・仕様・参照先・所有範囲の静的確認までである。生成・試験・実解析・アプリbuildは未実施であり、成功証拠を主張しない。開始/終了usageカウンター・週枠・provider実行model/effortは未取得、起動指定は計画どおりである。親へ本書と欠測を引き継ぎ、独立設計レビュー・計画精緻化の後に実装/テスト作者へ渡す。
