# 固定2入力の反復検査

**Managementの明示読込みを実装した。反復検査の受入は未達である。** [実行結果](../../tasks/PSSA-EXPLICIT-001/results.md)のとおり、AがCollectorCopyのBaseで9秒に達し、Bは未実行である。

対象は[保全した2入力](../../tasks/PSSA-PRESERVE-001/README.md)の次版Collectorと固定Assertionsである。[旧版Aの期限停止とB未実行](../../tasks/PSSA-REPEAT-001/results.md)は基点 `76c7ddf` の結果として保持する。製品やCIには組み込んでいない。

## 実行条件

- Windowsの承認済み端末で元リポジトリをcwdとし、既存manifestで特定したPython 3.14.3を `-B -E -S` で使う。公開cloneだけでは実行用の固定資料は揃わない。PowerShell 7.6.11 Core、ja-JP、PSScriptAnalyzer 1.25.0と元の設定探索を要求する。
- 各入力は新規pwshで開始する。Managementと対象2コマンドの登録が各0件であることを確認してから、固定したマニフェストを明示的に1回読み込む。コマンドの型、所属、DLL、現在地と結合結果も検査する。自動読込みへの切替や別の実体での再試行は行わない。
- 同じ子でBase 49規則、PSProvideCommentHelp、PSReservedCmdletCharの順に別スコープで解析し、保存と監督の許可を各段階で確認する。作業9秒、入力の保存後照合10秒、集合と外側30秒はすべて未満を要する。明示読込みの費用も含む。

## 操作

[実行前の固定と停止条件](../../tasks/PSSA-EXPLICIT-001/pre.md)、[明示版の試験](../../tasks/PSSA-EXPLICIT-001/tests.md)、[既存の配置・受領設計](../../tasks/PSSA-REPEAT-001/design.md)を参照する。検証に使ったIDを再利用しない。

1. `repeat.py prepare` で新ID・新期限を指定し、`target/pssa-runs/<id>/` を新規に予約する。発行したmanifestのSHA256を別に保持する。
2. `review` に同じID・期限とSHA256を渡し、未使用状態と依存を確認する。独立した実行前確認を経てから進む。
3. `run` を1回だけ実行する。実アクセス拒否または終了4・5は追加の照会・保存も行わず即時停止する。その他の非成功も部分保存のまま打ち切る。
4. 成功時だけ `audit` で保存物・受領・時刻を再計算する。独立した事後確認の成立まで次の枠を起動しない。

出力には端末固有のパスを含む。公開する記録は識別用のハッシュと検証結果に限定する。
