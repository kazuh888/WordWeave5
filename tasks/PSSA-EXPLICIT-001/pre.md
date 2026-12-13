# 明示読込み版の実行前記録

2026-12-13 JST。対象はPowerShell 7.6.11 Core（ja-JP）、PSScriptAnalyzer 1.25.0、Python 3.14.3である。基点は `76c7ddf900a2e09f0a9b4e2b905c2b81a395ccc7`。前回の[反復検査](../PSSA-REPEAT-001/results.md)とは別に、同一の明示版を2枠まで検証する。

## 実行条件

- 新IDは `explicit-001-a`、`explicit-001-b` の順とする。各1枠、同時1件。Aの正常終了、保存物の再計算、独立した事後確認がすべて成立してからBへ進む。非成功なら残りは未実行とし、再試行・予熱・Full・Verboseは行わない。絶対期限は `2026-12-13T17:21:47+09:00` である。
- [既存の固定2入力](../PSSA-REPEAT-001/spec.md)をCollectorCopy、AssertionsCopyの順で処理する。1入力1新規pwsh、同じ子の中でBase 49規則、Help 1規則、Reserved 1規則を別スコープで順に実行する。各枠は2子6回、許可4件。全規則、Stop、全フラグ、診断の出現数、例外、設定探索、Job上限512 MiB、記録上限256件・2 MiB・失敗記録64 KiBを維持する。
- 1入力の作業9秒、入力別の保存後照合10秒、集合と最外側30秒の全条件が未満であることを要求する。明示読込みを時間内に含める。通常診断は入力統合後に次入力を止め、異常・欠測・期限・回収不明では次の解析を開始しない。実アクセス拒否または終了4・5なら、所有ハンドルの解放を除き、証跡の照会・保存や昇格も含めて全操作を停止する。

## 保全と独立確認

着手時は23区分を照合・記録した。表はその一部である。oldは過去20領域をリポジトリ相対名のWindows Path順、それ以外は各区分の相対POSIX名順とする。行ごとに `相対POSIX名|大文字SHA256` とし、末尾改行なしのLF連結をUTF-8でハッシュ化した。変更対象のpssaは変更前の指紋であり、旧本体は基点のGitオブジェクトと前回の別配置に保持する。

| 区分 | ファイル数 | SHA256 |
|---|---:|---|
| old | 1082 | `91EF68882DA906002BC16F3038708B743A2D2E39F1DAA5160C33D33D6458DF6C` |
| PSSA-PRESERVE-001 | 91 | `576387F7985689CFB99D246A1225EF4C287E44E1F0B91E3D124FD873C28205A8` |
| PSSA-REPEAT-001 | 7 | `77171AF3F5DC1326B5DA663C98ED50C1F9CF4EFD32AAE3C6637AC923F9912210` |
| pssa-verify-u2-01 | 86 | `177CB332E5607A6751D42464860AE729F6534D9F3A79DBF2F5010E1F93BE8DBF` |
| pssa | 5 | `119C3B048EF8C62CA5D082BBE927189CF44E769AD4DC7A3673BCF7FC3B677EBB` |
| PSSA-MGMT-002 | 28 | `5795C2E8626A016C1B11B6742A301BE4992A6286A3C94C96E0AD2021733FA3F5` |
| mgmt-002-v2-a | 26 | `70503FFCA55321C8CEAC4FD5AAD7CCA83F8F768927D3F33DF437FC4C785B90E7` |
| mgmt-002-v2-b | 26 | `B136D6BE4B2F1FF5BDD95C12D2BCDCFCB329AEE76DE7B55F2D23853BE5794DE4` |

仕様レビューで、正規版でも先行して登録済みなら明示Importを実証できないとの指摘があった。各子でImport直前にManagement登録、Get-Location、Join-Pathの既存定義をそれぞれ0件と確認する条件を追加し、再確認を終えた。

## 候補の固定

設計レビューの指摘2件を反映した。実行ファイルは固定hostと照合し、PSHOMEはhostの親および固定Utility DLLの親と照合する。A・Bの共通資料を同じSHAで確認し、ID依存の生成物とmanifestは枠別のSHAで確認する。

本体の初回引継ぎ時には、管理用関数のImport引数の準備を登録確認前へ移す変更との行き違いがあり、SHA相違を検出した。起動は0件であった。該当ブロックをメモリ上で元の位置に戻すと先行SHA `3BA2C0E200161656D94C218210979D4BE18972B506F05D3682EE07C5704419E3` に一致した。最終位置は独立レビュー済みであり、以下のSHAで固定した。[従来の回帰](../PSSA-REPEAT-001/tests.md)は同じ最終版に対し1回、22件成功、終了0であった。

元の作業ツリーで本体5件、台帳1件、snapshot 81件をGit索引のblobと照合し、`target/pssa-verify-explicit-001/` へ同じ87件を新規展開した。集約はリポジトリ相対のPOSIX名順である。この別配置の本体を用い、元のリポジトリをcwdとする。

| 対象 | SHA256 |
|---|---|
| 別配置87件 | `8917939870E1DAE31E3B3568AEEB7436F5A36AD3AA558CC69209CFE71BC78A47` |
| 本体5件 | `F9545D3A749FB40FA9BAF808B892A9AD6FDF3D71436D1B62492D69E6826C63A6` |
| [bindings.py](../../tools/pssa/bindings.py) | `5A5A8337EE3B2284FF4E66739EA78639A287162C7469F915120DE81F770ADF4B` |
| [management.py](../../tools/pssa/management.py) | `6C0C320094DEC933EDE6834D5D28F4DBB1F0CC98EFE064948DE8AA02986460A5` |
| [render.py](../../tools/pssa/render.py) | `8257E6F30F23247799AA78B028427EA14B5147E2C967456B29602697FA987573` |
| [repeat.py](../../tools/pssa/repeat.py) | `29937F10D694A013F263BA71680AC22F704D8FF0981E019920C6C3CC74F52760` |
| [supervise.py](../../tools/pssa/supervise.py) | `81886D3F7C483C78E20B4A8314D8BD1AC365AD9D80250167E328E3FB1A47C5B0` |

## 独立対照

- [Python試験](test_explicit.py) と [PowerShell試験](test_management.ps1) は[試験手順](tests.md)に従う。作成途中で合成時計の変更を検知し、起動せず確定を待った。レビューに基づき、2コマンド片側の型・実体・所属・競合と大小文字差、先行モジュール、外部候補の拒否を追加した。構文木で両探索の呼出しと初期化におけるImport前の順序も検査した。
- 初回Pythonは8件のうち6件成功、合成Jobの2件で計10サブケースがTypeErrorとなった。初回SHA256は `BB371DF10B9F3922D768DD672158155E58F5C9BAE8748BFA2E92A487AF3AB5C7` である。合成構造体にネイティブの参照渡しを適用していた。合成の参照引数に統一し、通常のパイプエラー時の回収も追加した。成功済み6件の試験本文は同じである。影響2件に限定して実行し、2件成功、累計で8件の期待が成立した。生成対象をメモリで渡したPowerShellの合成試験も終了0であった。実Jobでの手動取消しは別途未検証である。
- 最終SHA256はPython `394A2B4287D31C8EE5FD9AF1D9111B8AB8BF0B99EC28526BBA40788BD4539077`、PowerShell `DE0AFF20502A54F3D761036147189322031963B34081A5008AF886D2833283C4`、合成生成PS `CE7CA186000B4CCF12D295FE79BDE79104DD8244E14C03EF60298982BCDC823F`。本体と合成試験のレビューで指摘された箇所の確認を終えた。

## 独立した実行前確認に渡す2枠

両枠でそれぞれprepareとreviewを1回ずつ実施し、141件の依存、未使用20ファイル、生成18件、対象2入力、設定8か所、規則51件、上限と旧97件の一致を確認した。従来の138件に新helperとManagementのpsd1・DLLを加えた。各生成PSは54,165 bytes、構文エラー0件。生成物18件はIDを正規化すると全バイトが一致した。

| 項目 | explicit-001-a | explicit-001-b |
|---|---|---|
| manifest | `9340243E67AFB1F30F5E8E3F050E54923B177A0BC56D3F9705FA86DB0FE15A4F` | `B285C9EBAE1D40AC3002FEB19D54081489F3CA77F1FB1F03D09656846064F758` |
| request | `AF9CE98C9FAFF8990E826E4188E9EC48C4B3DC16BFEA6403E83670AF9639882C` | `BF53FA188EACC67D11C33CE07B9E30A4744B17F6AA954C3C4B8C76E86D632326` |
| powershell | `C6CC24625A2F6FFA21B21E30A45535CF7550226ECDFB52F7024088BCFDE9E062` | `17A3AADE6C7B646399F0F2B79E8712889BFD145425CFAC3DB21F4E10D4ED5FB6` |

元リポジトリ直下で実行する。`$python` は旧formal-r2 manifestで固定された唯一のpython.exe、`$id` は上表の実行ID、`$sha` は対応するmanifestのSHA256である。ローカルで実体と完全なコマンドを独立照合する。端末ごとのパスと生証拠は公開しない。

```powershell
$baseline = Join-Path (Get-Location).Path 'tasks\PSSA-PIPELINE-V2-001'
$entry = 'target\pssa-verify-explicit-001\tools\pssa\repeat.py'
& $python -B -E -S $entry run --baseline $baseline --id $id --until '2026-12-13T17:21:47+09:00' --sha256 $sha
exit $LASTEXITCODE
```

実行担当だけが許可された1枠を起動する。成功時だけ親が同じ引数で `run` を `audit` に変更して再計算する。各枠の起動直前と全枠終了後には、以前の探索範囲110件のマニフェストと追加モジュール1件の静的照合を行う。実行中の他プロセスによる瞬間的な差替えと動的エクスポートの網羅は保証範囲外である。
