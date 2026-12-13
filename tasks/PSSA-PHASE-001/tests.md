# PSSA-PHASE-001 独立試験

期待値の基準は承認済み[外部仕様](spec.md)のPPH-S01〜S09と[設計](design.md)である。入力別48地点の名称と順序、9 bytes/点、起点と周波数、正常受領に必要な各prefix長は、試験側に独立して記述した。試験作成時の基点は `ed0f3bf` である。

| 条件 | 刺激 | 観測する結果 |
| --- | --- | --- |
| S01、S05 | 最終生成PSを構文解析し、両入力のwriterをBase→Help→Reservedで呼ぶ。実際のcapture関数には正常応答、通常診断、合成の例外を与える | 24/36/48点、216/324/432 bytes。各点でWriteとFlushが各1回ある。操作開始・成功復帰・照合・許可との順序が仕様表と合う。解析器が正常復帰したときのreturnedは診断回復より前に保存し、throw時は保存しない |
| S01〜S03、S05 | 欠番、逆転、期限一致、Write/Flush故障を注入する | 最初の不正以降は件数・最終tickが進まず、後続書込み、正常受領が成立しない。writerがバイトを渡した後のFlush故障でも受領しない |
| S01、S02 | 別プロセスで最終生成PSのwriter、CreateNew/Write/Readの実ストリームを使う。Base、Help両段階で親が実際に参照する。Help後に合成終了2とする | 子がストリームを保持している間に、実運用のPython readerから216、324 bytesを読める。子終了・回収後も324 bytesと先行する216 bytesが同一である |
| S02〜S04、S07 | 未受領の16点を保存した期限停止の合成ファイル群で、期限後に通常のtiming入口を呼ぶ。もう一方の入力は未実行、または未実行の証拠欠落とする | 起点・区間ms、最後のBase.pssaStart、未実行と記録不在を区別する。第1区間はnull、正式判定はnull。証拠は全bytes不変で、生成・起動・audit・入力本文・例外本文の出力がない |
| S02〜S04、S06 | 外側回収を欠く事例、active/pipe/argv/時刻等の矛盾、親または子の合成終了4/5、内側の子の生存期間外の点、Base/Helpのproposedだけ・実sentの相違 | 回収不明ではphaseファイルを開かず終了2。合成4/5では当該記録の後に次の読取り・出力がない。子の生存期間外や根拠のない継続地点をlastとして報告しない |
| S03、S05、S07 | 不在・空、1〜47点、48点、同じtick、欠番・重複・逆順・範囲外・末尾断片・過長、起点・入力・周波数不正。旧5本のrequestと不完全な新候補を比較 | missing/partial/complete/corruptを区別する。破損後を復号しない。9秒と集合30秒の境界一致は不成立である。旧証拠は時刻なし、新候補の不整合は拒否する |
| S03、S05、S08 | 実生成controllerと成功review_runに合成2子6回4許可を通す。受領前の各段階で欠測・短縮・壊れたID・entry改変を与える。成功後に1 tickと複数tickを、点数・単調性を保って変更する | 不正段階で次許可を渡さない。両入力の実受領時のmetadataと216/324/432 bytesの参照を照合する。改変したファイルは復号できても、既存成功検証で拒否し、保存物・受領を更新しない |
| S05、S07 | 旧22件、旧8件、旧ManagementのPS対照、新候補のprogram/生成物/境界検査 | 各旧試験の独自条件、9/10/30秒の直前・一致、通常診断後の次入力停止、取消し後の同run再使用拒否を維持する。新候補は6 programs、44追加pins、143総pinsである |

## 実施単位

元cwdから固定Python 3.14.3の `-B -E -S`、固定PowerShell 7.6.11を用いる。新試験の生成・読取り・共有streamのデータは `target` または `target/pssa-runs` 配下の排他作成された新しい合成ディレクトリにだけ保存する。実解析・実拒否を誘発しない。PSのemitは独立コマンドで行い、終了0を確認した出力だけを次のPSの標準入力に渡す。

```powershell
& $python -B -E -S tasks/PSSA-PHASE-001/test_phase.py -v
& $python -B -E -S tasks/PSSA-PHASE-001/test_phase.py --legacy-explicit -v
& $python -B -E -S tasks/PSSA-PHASE-001/test_phase.py --legacy-repeat -v
& $python -B -E -S tasks/PSSA-PHASE-001/test_phase.py --emit-ps
& $pwsh -NoProfile -NonInteractive -File tasks/PSSA-PHASE-001/test_phase.ps1
& $python -B -E -S tasks/PSSA-EXPLICIT-001/test_explicit.py --emit-ps
& $pwsh -NoProfile -NonInteractive -File tasks/PSSA-EXPLICIT-001/test_management.ps1
& $python -B -E -S tasks/PSSA-PHASE-001/test_phase.py --live-writer $pwsh $pwshSha256
```

旧試験はそれぞれの監査hook、終了時の処理、原本SHA確認を保持する。旧8件には候補programの1件を追加する。旧22件では内部の旧chainにだけ、合成周波数、実受領に一致する仮想phase bytesと仮想読み口を加える。旧PSは従来のManagement生成段階を対象とし、新PS試験で正式な最終生成物を検査する。新しい監督再検証の対照は別の隔離候補を使う。

## 実施条件

テスト作成役の実施範囲は構文の静的確認までである。動的RED/旧不具合の実再現は未実施であり、旧候補には正式なphase出力・timing入口がない。実拒否、実終了4/5が判明した場合は、以後の試験・読取り・Postを即停止して親へ報告する。合成の4/5は試験内の固定した入力であり、OS拒否を発生させない。実行担当が固定候補・終了値・件数・最初の不成立を記録する。S09は[独立Pre](pre.md)の1回枠で別に評価する。

## R2の追加対照

S02・S04・S05・S06に対応して、実際のsupervise.runを隔離された時計・回収済み子・メモリ内保存へつなぐ。外側の時計確認が期限内でも、直後のQPCが30秒ちょうど、または1 tick超過なら、回収済みprocessと元claimを持つ失敗finishを1回だけ保存し、afterReadbackはnullとする。期限1 tick前で保存も期限内なら成功する。監査失敗、finish/savedの部分書込み故障、合成4/5について後続保存・再試行・出力の有無も検査する。

S07では旧4本体・138 pinsと旧5本体・141 pinsで「時刻記録なし」を要求する。本体数・pin数の混成、および新6本体・143 pinsでprogram/runtimeのどちらかのphase束縛が欠ける対照は読取拒否となる。

S02〜S04では外側Jobの期限・取消しでAssertionsCopyのjournalが保存されなかった場合を確認する。先行CollectorCopyの実終了を入力別の既知下限とし、その時刻以後の整合した部分列を読める。起点のみ、または起点と点が先行子の生存期間に入る合成例では、裏付けのないAssertionsCopyのms・lastを報告しない。

S03・S05・S08ではBase、Helpの各段階で、実送信が記録された正常受領を正例にする。正式受領の各必須キーを1個ずつ欠落させる対照、トップ・ticks・flags・countsの余分なキー、raw/resultのSHA異常、長さの型不正・範囲外を1件ずつ加える。不正受領の後のID25/37を表示しない。

```powershell
& $python -B -E -S tasks/PSSA-PHASE-001/test_supervise_phase.py -v
& $python -B -E -S tasks/PSSA-PHASE-001/test_phase.py -v
```

前者は追加7件、後者は初回18件と追加2件を含む。R2の動的確認は実行担当の範囲である。
