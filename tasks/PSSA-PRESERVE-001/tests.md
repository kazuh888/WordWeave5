# PSSA-PRESERVE-001 U1 独立テスト

2026-12-12。対象は `test_preservation.py`。根拠は承認済み外部仕様 PPS-S01、PPS-S02、PPS-S10 と `inventory.json` の固定81項目である。`verify(directory: Path, originals=False)` の失敗は例外とする。正常・改竄・不足・一覧外・重複・相対逸脱・非POSIX表記・公開hash/長さ・placeholder件数・来歴欠落・未知schemaを検査する。

fixtureは実際の `inventory.json`、`evidence.json` と `snapshot/` を各テスト専用の `TemporaryDirectory` へ複写する。変更するのは複写物だけである。各拒否例は保存ファイルの前後SHA一覧が一致することも確認する。正常例は一覧81件と検証前後の全ファイルSHA一致を確認する。余分な空ディレクトリとJSON重複キー、固定台帳pinへの変更、CLIの旧証拠改変も拒否する。各異常は狙った拒否理由を照合する。台帳本文の公開SHA/長さとtoken件数を試す際だけ、隔離importしたmoduleの `INVENTORY_SHA` を複写台帳に合わせる。実物のpinと期待値は変更しない。拒否時は `ValueError` を期待し、`PermissionError` を合格扱いしない。`originals=False` なので原本33入力の解析や復元は行わない。リンク・ジャンクション、実アクセス拒否・exit 4を発生させず、旧PSSA・PowerShell・製品も実行しない。

runner用コマンド（Python 3.14、標準ライブラリのみ）：

```powershell
python -B -E -S -m unittest -v tasks/PSSA-PRESERVE-001/test_preservation.py
```

作者の確認は `ast.parse` による構文検査のみである。独立runnerが上記を実行し、失敗がfixture欠落・import不能・構文誤りではなく `verify` の動作差であるか区別する。`verify.py` が未設置の段階では動作REDを観測できない。作者は本体の修正、旧検証の再実行、期待値緩和を行わない。
