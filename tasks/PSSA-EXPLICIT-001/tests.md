# PSSA-EXPLICIT-001 独立合成回帰

[承認済み仕様](spec.md) PEX-S01〜S06と[差分設計](design.md)を期待値の根拠とした。旧固定期待は [REPEATの22回帰](../PSSA-REPEAT-001/tests.md) を使用する。テスト作成の計画指定は gpt-6.2-sol / high である。実行モデル・effortのメタデータ、週枠、開始・終了usageは未取得である。

| 受入条件 | 試験と期待結果 |
| --- | --- |
| PEX-S01 | [PowerShell対照](test_management.ps1) は生成構文から初回の選択→初期化→起動と全回の解析前後照合を確認する。合成登録、Get-Locationだけ、Join-Pathだけ、Importの合成失敗はそれぞれ後続利用を止める。正常初期化後は一度しかImportせず、別インスタンスへの差替えを拒否する。PATH上の両名の外部候補および先行PSModulePath候補を個別に拒否する |
| PEX-S02 | PowerShell対照はModuleBase大小文字変更・末尾区切り1個を許容し、旧manifest親・末尾2個・相対パスを拒否する。GUID・版・名前・manifestパス・固定cwd・結合結果と同親の別host・別Utility親を対照にする。両コマンドの型ガード、競合、実装型名、所属、誤DLL・親、大小文字だけ異なる実パスの再照合を検査する |
| PEX-S03 | [Python対照](test_explicit.py) は2合成枠に共通の候補5件SHAと、異なる出力先・request・生成PS SHAを確認する。独立Pre・正式A/B・独立Post・A失敗時B NotRunはrunnerの運用証拠で判定する |
| PEX-S04/S06 | 生成PSから設計で許可された追加だけを取り除いて元bytesと比較し、Jobは追加ガードを取り除いて元ASTと比較する。変換境界の欠落・重複を拒否する。旧97pinsの保持、141pins、固定2実体の長さ・SHA・設定探索、欠損・alias・隣接DLLを合成binderで対照にする。旧22回帰は固定入力、収集・許可・時間・保存・非上書きを確認する |
| PEX-S05 | 生成Job2種の通常・停止後の終了取得点それぞれに合成4/5を返す。観測後に許すのは所有handle解放だけである。CLIの4枝で同じ終了値が返り、観測・時計・ファイル・出力が0であることを確認する。通常取消しはEOFと回収が必要である |

## Runnerへの引継ぎ

元repoをcwdとする。候補を固定し、以下の順に実施する。各実行を終えて終了値を確認する。実終了4/5または実アクセス拒否を観測したら全操作を停止し、既知情報で親へ通知する。

```powershell
python -B -E -S tasks/PSSA-EXPLICIT-001/test_explicit.py -v
python -B -E -S tasks/PSSA-EXPLICIT-001/test_explicit.py --emit-ps
pwsh -NoProfile -NonInteractive -File tasks/PSSA-EXPLICIT-001/test_management.ps1
```

2行目のstdoutをメモリまたはrunnerの隔離領域に保存する。終了0を確認した後、そのテキストを3行目の標準入力に与えてEOFを閉じる。2行目と3行目を直接のパイプで同時起動しない。Python新規試験は実processとファイル書込みを監査hookで遮断する。PowerShellは解析入口を実行せず、生成構文の一部を解析して列挙・Import・ディレクトリ・PATH取得を合成境界へ置換する。型ガードは元構文で確認し、モジュールとコマンドの属性比較に使う値は合成する。実環境の設定や学習データを変更しない。

旧22回帰は [旧実行手順](../PSSA-REPEAT-001/tests.md) どおりである。元の固定Windows Pythonを使用し、既存の期待を維持する。旧回帰内のprepare/reviewは子プロセスを生成せず、隔離IDに書く。実Jobと解析子はspawn遮断済みで、5の注入は新規対照に限定する。

旧版で反証すべき挙動は、Jobの合成5後に通常回収へ進む点、run/auditで合成5のstderrへ書く点、明示初期化と固定3依存を生成しない点である。比較基準は旧HEAD 76c7ddf とし、欠けた関数/依存の試験と、旧コードが観測後も操作する振る舞いの試験を区別する。例外や構文エラーは振る舞いのREDに数えない。作者による実行範囲はPython/PowerShell構文の静的確認までであり、runnerがRED・GREENの動的判定と実解析の証拠を担当する。
