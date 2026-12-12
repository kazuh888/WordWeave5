# 反復検査の実行前固定

2026-12-12 JST。[仕様](spec.md)と[設計](design.md)に基づく。独立Pre、各回の実終了と独立Postの実績は結果に記載する。本書単独では実行を許可しない。

## 版と識別

保全版は `bba962bfe56830f591cc0493279d1fdeff3c5661`。候補はGit索引の本体4件、保全版の台帳1件とsnapshot 81件を未使用の `target/pssa-verify-u2-01/` に展開した。全86件の索引・作業ファイル・展開先bytesを比較し、元のcwdからこの別配置の入口を使う。元の作業ツリーと同じ端末にある固定監査資料が必要である。新規clone単体、異なるPowerShell環境や別端末を実証するものではない。

本体と展開先のSHA256集計は相対POSIX名の昇順、旧1082件は開始時と同じWindowsのPath順である。各行を `path|大文字SHA256` とし、LFで連結、終端改行なしのUTF-8を用いる。

| 集合・ファイル | SHA256 |
| --- | --- |
| 全86件 | `177CB332E5607A6751D42464860AE729F6534D9F3A79DBF2F5010E1F93BE8DBF` |
| 本体4件 | `F004799873A4D482B2032B9D41CF391CE4B02791CFD18AC5FDF72DE1AB0844FB` |
| [bindings.py](../../tools/pssa/bindings.py) | `C950090BD0E515E280C331EF4D9E50C7C985F273E6F636D37C4CAF40F0B27A48` |
| [render.py](../../tools/pssa/render.py) | `8721F80976A06D03AA7C58172911730AFA1C4C6C51CF0D260F072722DE43190D` |
| [repeat.py](../../tools/pssa/repeat.py) | `370D549248679C5281AA3B50612AB4860FFF55F54697D8E930FE2AB58DDC0327` |
| [supervise.py](../../tools/pssa/supervise.py) | `81886D3F7C483C78E20B4A8314D8BD1AC365AD9D80250167E328E3FB1A47C5B0` |
| 保護対象20領域1082件（開始時） | `91EF68882DA906002BC16F3038708B743A2D2E39F1DAA5160C33D33D6458DF6C` |

## 実行枠と停止

2枠とも同一候補・同じ承認済み2入力であり、実行順はA→Bで固定した。prepare/reviewで各138件の依存と旧6実体を照合済み。追加41件は旧manifest、台帳、復元元16件、本体4件、生成18件、requestである。旧入力・規則・下位manifest・原本差分・設定不在を再構成した上で各回も照合する。旧証拠や別枠の結果は合否に使用しない。

| 枠 | ID | 期限 | manifest SHA256 |
| --- | --- | --- | --- |
| A | `repeat-u2-a` | `2026-12-13T04:30:00+09:00` | `154AD768B55CA44F4946929ED35235A191941E8FD49870C95B2326DF77E860BF` |
| B | `repeat-u2-b` | `2026-12-13T04:32:00+09:00` | `674401170DE7394827AC7A3FF2F69F9890062D08EDB19AA3C1953F11B56960EB` |

実施担当は元repo直下で実行する。`$python` は既存の固定Python 3.14.3であり、元manifestのpins中でファイル名がpython.exeの唯一の絶対パスを照合する。今回の具体的実体はローカルのPre引継ぎで固定し、個人パスを公開しない。PowerShell 7.6.11 CoreとPSScriptAnalyzer 1.25.0は同じmanifestの実体を用いる。ID・期限・SHAは実施枠の行をそのまま代入する。枠を自動で連続実行しない。

```powershell
$baseline = Join-Path (Get-Location).Path 'tasks\PSSA-PIPELINE-V2-001'
$entry = Join-Path (Get-Location).Path 'target\pssa-verify-u2-01\tools\pssa\repeat.py'
& $python -B -E -S $entry run --baseline $baseline --id $id --until $until --sha256 $sha
exit $LASTEXITCODE
```

正常終了かつ受領成立時だけ、親が同じ引数の `run` を `audit` に変えて再照合する。実アクセス拒否・exit 4なら即全停止し、追加の照会・保存・再試行・迂回・昇格を行わない。その他の非成功・証明不足は部分保存を残して打ち切り、Aの独立Postが成立するまでBはNotRunである。B不成立でも第3枠はない。総期限は2026-12-13 04:34:44 JST、予熱・Full・追加Verbose・再試行は各0。

各枠はCollectorCopy→AssertionsCopyを各1新規pwsh、Base 49→Help 1→Reserved 1の逐次、許可4件で検査する。作業9秒未満、入力保存後10秒未満、集合30秒未満を適用する。CLI最初の照合前からsupervise実終了までにも30秒未満を要求する。保存の途中で打ち切られた場合、過去に書かれた内側の合格だけで採用しない。Job 512 MiB、既存の量上限、全診断・6フラグ・欠測・終了・保存後読戻しは[保全仕様](../PSSA-PRESERVE-001/spec.md)を維持する。

## 独立レビューによる修正

設計時に、旧起動予約より先に外側の同時実行を止める必要と、保存後の時計を後日監査する必要が判明した。CLIのclaimを追加し、初回の照合前から計時する。実装の予備レビュー後に旧PV2 IDを予約不可とし、superviseの実終了・受領と保存後時計の照合結果をobservedへ分離した。最終受領のないrunは監査不成立である。
