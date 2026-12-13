# 固定2入力の反復検査

**正式検証で入力ごとに最大48地点の時刻を保存する。反復検査の受入は未達である。** [今回の実機検証](../../tasks/PSSA-PHASE-001/results.md)では、CollectorCopyのBaseで9秒に達し、呼出し直前までの19地点を確認できた。[明示読込み版の結果](../../tasks/PSSA-EXPLICIT-001/results.md)では、AがCollectorCopyのBaseで9秒に達し、Bは未実行である。

対象は[保全した2入力](../../tasks/PSSA-PRESERVE-001/README.md)の次版Collectorと固定Assertionsである。[旧版Aの期限停止とB未実行](../../tasks/PSSA-REPEAT-001/results.md)は基点 `76c7ddf` の結果として保持する。製品やCIには組み込んでいない。

## 実行条件

- Windowsの承認済み端末で元リポジトリをcwdとし、既存manifestで特定したPython 3.14.3を `-B -E -S` で使う。公開cloneだけでは実行用の固定資料は揃わない。PowerShell 7.6.11 Core、ja-JP、PSScriptAnalyzer 1.25.0と元の設定探索を要求する。
- 各入力は新規pwshで開始する。Managementと対象2コマンドの登録が各0件であることを確認してから、固定したマニフェストを明示的に1回読み込む。コマンドの型、所属、DLL、現在地と結合結果も検査する。自動読込みへの切替や別の実体での再試行は行わない。
- 同じ子でBase 49規則、PSProvideCommentHelp、PSReservedCmdletCharの順に別スコープで解析し、保存と監督の許可を各段階で確認する。作業9秒、入力の保存後照合10秒、集合と外側30秒はすべて未満を要する。明示読込みの費用も含む。

## 操作

[実行前の固定と停止条件](../../tasks/PSSA-PHASE-001/pre.md)、[途中時刻の仕様](../../tasks/PSSA-PHASE-001/spec.md)、[既存の配置・受領設計](../../tasks/PSSA-REPEAT-001/design.md)を参照する。検証に使ったIDを再利用しない。

1. `repeat.py prepare` で新ID・新期限を指定し、`target/pssa-runs/<id>/` を新規に予約する。発行したmanifestのSHA256を別に保持する。
2. `review` に同じID・期限とSHA256を渡し、未使用状態と依存を確認する。独立した実行前確認を経てから進む。
3. `run` を1回だけ実行する。実アクセス拒否または終了4・5は追加の照会・保存も行わず即時停止する。その他の非成功も部分保存のまま打ち切る。
4. 成功時だけ `audit` で保存物・受領・時刻を再計算する。独立した事後確認の成立まで次の枠を起動しない。

## 時刻の確認

`run` は入力別にBase 24地点、HelpとReserved各12地点を記録する。各点で9バイトを書き出し、直ちにFlushする。記録と照合の費用も期限に含める。正常な受領ごとにその時点までの長さ・SHA256と時刻を検査し、成功時の `audit` でも再照合する。

通常の期限停止または正常終了で、プロセスの回収を確認できた場合に限り、同じ引数で次の操作を行う。変数は元の `prepare` と `review` で使用した値である。元の期限を過ぎても読める。実アクセス拒否・終了4・5の場合は行わない。

```powershell
python -B -E -S tools/pssa/repeat.py timing --baseline $baseline --id $id --until $until --sha256 $sha
```

- 保存先は `target/pssa-runs/<id>/stage3/<id>/run-01/` 配下の `<CaseId>.phase.json` と `<CaseId>.phase.bin` である。ファイルを補修・再生成しない。
- `timing` は時刻と記録状態をJSONで表示する。経過時間は入力開始から、区間時間は直前の記録点からのミリ秒である。最後の観測点から停止した命令や原因は断定できない。初回受領前など、まだ受領に結び付いていない部分の変更を完全には検知できない。
- 表示の終了0は途中記録や欠測も含む。正式な合否は `run`、成功時の `audit`、独立事後確認で判断する。旧版の証拠への追記や移行は行わない。

実行ファイルや保存物には端末固有のパスを含む。公開する記録は識別用のハッシュと検証結果に限定する。
