# 途中時刻保存の連携検証条件

2026-12-13 JST。変更前のGit基点は `ed0f3bffc1e1178639db067cca903c37c7c291e7` である。[仕様](spec.md)に従い、正式工程での記録と、回収後の読取りを評価する。

## 回数・停止条件

- 合成試験は新規の各対照と関連する旧回帰を固定候補で各1回行う。変更・不成立に関係する範囲だけを修正後に再確認する。実アクセス拒否の誘発は禁止する。
- 正式工程を通す今回の統合検証は新ID `phase-001-a` の1枠限りである。独立事前確認の成立を要する。開始からの絶対上限は `2026-12-13T17:21:47+09:00` のままとする。旧版A/Bと旧調査の枠は使用しない。再実行、予熱、Verbose、Fullは行わない。
- 固定したCollectorCopy、AssertionsCopyの順で、入力ごとに新規のPowerShell 7.6.11 CoreでPSScriptAnalyzer 1.25.0のBase 49規則、PSProvideCommentHelp、PSReservedCmdletCharを順に検査する。同時1件、最大2子・6回・継続許可4件とする。
- 各入力の作業9秒、同起点から保存後照合10秒、集合・外側30秒はすべて未満を要求する。採取も時間内に含める。全照合、出現数、例外、設定探索、Job 512 MiB、256件・2 MiB・失敗64 KiBを維持する。
- 通常診断は入力の統合後に次入力を停止する。異常、期限、欠測、回収不明なら後続解析を止める。実アクセス拒否または実終了4・5では所有ハンドルの解放を除く全操作を即時停止し、証拠照会・追加保存・事後確認・昇格を行わない。
- 成功時だけ `audit` を行う。回収を肯定できる場合に限り読取専用で観測済みの点を検証する。期限停止でも取得済み部分と後続停止を評価できる。診断結果や正式完了の代用にはしない。今回の1枠だけで旧版の反復受入を満たしたとは判定しない。

## 保全の基点

[前回の保全区分](../PSSA-EXPLICIT-001/pre.md)のうち変更対象のツールを除く22区分を照合した。過去20領域1,082ファイルを含む。下表は追加保全の代表値である。区分内の相対POSIX名順に `相対名|大文字SHA256` をLFで連結し、末尾改行を付けずUTF-8でSHA256を求めた。重なる区分の件数は合算しない。

| 区分 | 件数 | SHA256 |
|---|---:|---|
| explicit-001-a | 29 | `77348B106EFF43735106DE0B278293684A8C24AA9B51C37E50F515D5BBC7C1BA` |
| explicit-001-b | 20 | `E23170FF1F0817B8895BAE20199ADB9478B0B6257881F4708804675865A0159B` |
| pssa-verify-explicit-001 | 87 | `8917939870E1DAE31E3B3568AEEB7436F5A36AD3AA558CC69209CFE71BC78A47` |
| explicit-001-ticks | 28 | `0849DCBE0C62BF1C36DB91B03FF6426E43CA8F53C8D3980C91B6518079D528FF` |
| explicit-001-serial | 25 | `3DC18FED79F7AC8B7FD7800443D1B287794307381B5B814C9A76DE979B98CA96` |
| explicit-001-startup | 32 | `C1CF45A83C09D0F8CEAD9592D2D464FBEB654B49235ACD82AB0204A0AF701648` |
| PSSA-EXPLICIT-001 | 39 | `109AB593125CF4EAB76103C513F43643F5619FE338F206BDFC483CBBC3A065B6` |

## 実行環境と入口

元リポジトリをcwdとする。実体の絶対パスは非公開の固定manifestに従う。次のSHA256は既存の固定値と実体で一致した。

| 対象 | bytes | SHA256 |
|---|---:|---|
| Python 3.14.3 | 106328 | `CCE21C0E8710E304273E98AC4B2B0F5ACEB639ACBCD2343CBAA5C4E81619C45B` |
| pwsh 7.6.11 Core | 301344 | `D654A4B483453F5DDE56C8529100387E3996023DCE1C4B414156FDC0CC44B734` |
| PSScriptAnalyzer 1.25.0 manifest | 17822 | `2B219F688BCDD67101040F845E530B22907D39BBF49089B4B5B2AFABA7996791` |

固定済み本体6件と保全資料82件を `target/pssa-verify-phase-001/` に専用配置する。配置前にGit indexの実体と照合し、準備後に生成物、旧依存97件、新規を含む143件と別照合6件、設定8か所の不在、探索対象を検査する。[設計](design.md)にある各コマンドの実行ファイルを専用配置の `tools/pssa/repeat.py` とし、下表の引数を使用する。

| 引数 | 固定値 |
|---|---|
| Pythonのオプション | `-B -E -S` |
| 操作 | `prepare` → `review` → 独立確認後の `run`。成功時のみ `audit`、回収確認後のみ `timing` |
| `--baseline` | 元cwdの `tasks/PSSA-PIPELINE-V2-001` の絶対パス |
| `--id` | `phase-001-a` |
| `--until` | `2026-12-13T17:21:47+09:00` |
| `--sha256` | `prepare` では省略し、他の操作では同じ発行値を指定する |

## 合成試験に渡した候補

相対POSIX名を文字コード順（Ordinal、`.` が `_` より先）で並べ、上記と同じLF連結で集約した。最初の照合はPowerShellのカルチャ依存順で `A6A654E3…` となったため、試験前に停止した。11件の個別値に変更がないことと、記号の順序だけで差が再現することを確認し、当初の固定値 `D02F49127A3B2FE317BDC8AC396A8E7049F792F5FAD597253EE219434E1E1897` に独立照合で一致した。

| ファイル | SHA256 |
|---|---|
| `tasks/PSSA-PHASE-001/test_phase.ps1` | `5D92BBF101CF84D489A4793A7B1B314C23FC894E90B9A65605F86BB7C1681B86` |
| `tasks/PSSA-PHASE-001/test_phase.py` | `9C40F17A56C11221A156B2578521C5C6697E5AF7B670F9D7068C00DC903D8DBC` |
| `tasks/PSSA-PHASE-001/test_phase_live.py` | `00981F14EBB6EAB0959EE0595A10C9B02C02CD518EAF7D03A1774EC62E23B5FA` |
| `tasks/PSSA-PHASE-001/test_phase_replay.py` | `A9B3D4BA5E68D57A0C463FABEF5193A8C904DB4C8DE77D3F23AC09AD9AA1CF93` |
| `tasks/PSSA-PHASE-001/test_phase_timing.py` | `BCFE297D5323C3607B730E7B6319B67697E39F258004D5A72516871587E69A65` |
| `tools/pssa/bindings.py` | `5A5A8337EE3B2284FF4E66739EA78639A287162C7469F915120DE81F770ADF4B` |
| `tools/pssa/management.py` | `6C0C320094DEC933EDE6834D5D28F4DBB1F0CC98EFE064948DE8AA02986460A5` |
| `tools/pssa/phase.py` | `4C4F9C8AB078D3A4A5240720F8F3232AAF49743974FBD54F77A533B324CCDBA0` |
| `tools/pssa/render.py` | `8257E6F30F23247799AA78B028427EA14B5147E2C967456B29602697FA987573` |
| `tools/pssa/repeat.py` | `9F14743E6C3A11FBF7D4046221787039ED1E79AE4C6829792B408DA28701E3C3` |
| `tools/pssa/supervise.py` | `E524858D56CBCB06B53927411A242DF779ED7B19BE53731B2E1816138979D94E` |

## 追加対照と再確認範囲

初回の8コマンドは全て終了0。新規18、旧8、旧22の計48件と、生成PowerShellの記録・回収、明示読込み、書込み中の216/324 bytes実読・中断後の不変を確認した。試験後の独立レビュー指摘4件と読み取りハンドルの同一性検査を反映した候補を別途固定する。実機の解析枠は未消費である。

変更のあるPython本体・監督・記録読取りと、これらを通る回帰・追加対照・実ストリーム試験を修正版で各1回行う。生成PowerShellは初回の合成入力と同一かを確認する。変更があれば該当のPowerShell試験も再確認する。追加で、回収済みの旧正式版2件に対して `timing` のみを各1回、旧ID・旧期限・元のSHA256で実行し、時刻記録がない旨の表示と非書込みを確認する。旧版での解析は行わない。

| 旧ID | 元の期限 | manifest SHA256 |
|---|---|---|
| repeat-u2-a | `2026-12-13T04:30:00+09:00` | `154AD768B55CA44F4946929ED35235A191941E8FD49870C95B2326DF77E860BF` |
| explicit-001-a | `2026-12-13T17:21:47+09:00` | `9340243E67AFB1F30F5E8E3F050E54923B177A0BC56D3F9705FA86DB0FE15A4F` |

## 修正後の固定

本体6件と試験6件の同じ集約は `56990B4CE101BA562EA90E580C1C0E8B20138F118FD4F1C2AD5673F192106A8F` である。変更・追加したファイルのみ示す。

| ファイル | SHA256 |
|---|---|
| `tasks/PSSA-PHASE-001/test_phase_timing.py` | `62E9A908FAFB5481FE9EB11BC725B2FB06129ABE4F63ACD054ADEE76FFA3F959` |
| `tasks/PSSA-PHASE-001/test_supervise_phase.py` | `A89B2BC7E6A965DBF6CD423EA0602190CE0B3C1B8E85E32091E2D172A0685407` |
| `tools/pssa/phase.py` | `D5D9E70326A577B1326B9B31D432A71D210DFD2DD5F1248B623EDAE8D359E993` |
| `tools/pssa/repeat.py` | `31C3C3C37BA9742C2A53F635A3B31B49D93875639284CA4CB365F90B87F89B91` |
| `tools/pssa/supervise.py` | `A0929CF9AB5C417E119B2E987BFD4B47BE3678281F1BF7E5C533D89DD27BC2CD` |

Git indexと一致した本体・保全資料を排他的に専用配置した。配置ルート相対名での本体6件の集約は `CB2DEEB315036650EEF36B40975A6AF468A1840AA9CB2C78C2F6C6CB5DEDBA3A`、全88件の集約は `62391E66C3FB569C3FDFD63744ABD59A59F4A757ACF630FCFA1D140E62B02E80` である。

## 解析直前の照合

修正版のPython試験は新規20件・監督等7件・旧8件・旧22件が全て成功し、skipは0件である。合成の生成PowerShellは初回と61,513 bytes全て一致した。更新した読取り関数でWindows実ファイル共有と中断後の不変を確認した。独立レビュー4件を是正し、再確認で追加阻害点はなかった。

`prepare` は終了0、`review` も終了0で `PV2-phase-001-a unused 143` と返った。発行値は下表のとおりである。専用配置からの生成物19件にrequestとmanifestを加え、予約ディレクトリ内の21件を固定した。正式候補のPowerShellは固定ホストで構文エラー0、Managementの明示Import 1か所、規則呼出し1か所、許可前の時刻記録検査1か所を確認した。構文検査でPSScriptAnalyzerを読み込んでいない。

| 対象 | SHA256 |
|---|---|
| manifest（`--sha256`） | `6ED3F26B3801B12A49DA226EB47C9CA421BED4B44AB99BAA5D3D562D73F576CA` |
| request | `70A1E4C8A785B08A98A7EFB1F5CE2EE7B602B0BEF088510CE1A49569052B85AB` |
| Invoke-Serial.ps1（61421 bytes） | `3B82A6B171A85F18E14922A4CDE9DF5E7753ADC8482648350DD7C2A9F266706D` |
| 予約21件（予約先相対POSIX名のOrdinal順） | `DB7137932F4A7855751749360C4E11C4C3F2F1A6487D8266BC7564428D5801D9` |

旧照合97件を含む143件と別照合6件は長さ・SHA・重複なしで一致し、固定設定8か所と隣接DLLは不在であった。依存・旧証拠の保全、探索対象照合と配置の独立確認が全て成立した時のみ、上記の専用配置・ID・引数で1回実行する。

11時57分台（JST）に独立した実行前確認が成立した。旧22区分・明示版関連10区分、探索manifest 110件とワイルドカード指定モジュール、配置88件も一致した。上記の条件で実行を1回に限る。
