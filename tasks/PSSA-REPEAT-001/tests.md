# PSSA-REPEAT-001 U2b 独立回帰

対象は [test_repeat.py](test_repeat.py) である。期待値は親承認済みの [PRP-S01〜S06](spec.md)、[設計](design.md)、[PPS-S04〜S10](../PSSA-PRESERVE-001/spec.md) に基づく。テスト作成の計画割当は gpt-6.2-sol / high である。実行モデル・effortのメタデータ、週枠、開始・終了usageカウンターは未取得である。

| 受入条件 | 回帰と期待結果 |
| --- | --- |
| PRP-S01・S03 / PPS-S05・S10 | Collector→AssertionsのID・長さ・固定SHA、旧97 pins、元cwdと設定探索を照合する。候補入口の複製でも束縛先を保持する。相対・未解決baseline、公開snapshotでの代用、固定入力の同長改変、設定の出現、生成ファイルのreparse・実体別名を拒否する |
| PRP-S02 / PPS-S04・S08 | 新ID2件のmanifest SHAと保存領域を個別に確認する。旧ID、同ID、途中保存済みID、Windows予約名、区切り・親参照・大小文字別名、ID長超過を拒否する。prepareの競合では排他的mkdirの直後に敗者を差し込み、書込みがないことを確認する |
| PRP-S02・S06 / PPS-S08・S09 | 不正・期限切れ・異なる期限、異なるSHA、manifest改変へのSHA再計算、生成物改変・不足・追加を拒否する。保存途中の合成エラーや割込みでは既存bytesを保持する。runの競合はclaim確定後に敗者を差し込み、敗者の書込み・子dispatch・再開がゼロであることを確認する |
| PRP-S04 / PPS-S06 | claim、finish、saved、observedと記録された実終了・保存後tickを検査する。欠測、別参照、異常終了、EOF不足、旧terminal、保存物改変、再計算出力との差、保存後または最外側実終了の30秒境界一致を拒否する |
| PRP-S05・S06 / PPS-S05〜S09 | 公開snapshotのテスト対照を生成版に接続する。正常2子相当6回・許可4件、hash違反と子異常終了の停止順、重複完了、逆転tick、古い参照、形式・重複出現と9/10/30秒境界を確認する。統合済み通常診断1件の合成対照ではCollector要約の保存、Assertionsの3回すべてのNotRun、accepted false、終了2を確認する。合成exit 4の追加照会・保存・起動がゼロであることを確認する |

## 実行の引継ぎ

元repoをcwdとし、baselineで固定されたWindows Python 3.14.3の実体を使う。以下の `python` はその実体を指す。

```powershell
python -B -E -S tasks/PSSA-REPEAT-001/test_repeat.py -v
python -B -E -S tasks/PSSA-REPEAT-001/test_repeat.py -v RepeatControls.test_ordinary_stops_before_second_input
```

`prepare` / `review` の子コマンドはargvの照合後、同じプロセスの生成済み `official.main` に渡す。解析監督・解析子の実spawnは監査hookと `_winapi.CreateProcess` で遮断する。固定入力や旧証拠は読取り、テストの予約・改変・合成証拠・失敗物は `target/pssa-runs/u2b-<UUID>` に保持する。実PermissionError・実exit 4は追加操作をせず終了するため、runnerが即時に親へ通知する。

恒久CLIは新設であり、導入前の振る舞いを同じCLIで再現できない。第1回の独立実行で見つかった合成拒否テストのスコープ不備は修正済みであり、そのエラーを振る舞いのREDには数えない。修正後の試験結果は独立runnerが記録する。2枠の実解析、通常診断の実採取・統合、量境界全数、実Jobの取消し回収、独立Pre/Postは本ファイルの対照で未検証である。
