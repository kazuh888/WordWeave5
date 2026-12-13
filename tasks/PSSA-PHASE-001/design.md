# PSSA-PHASE-001 正式2入力の途中時刻保存設計

2026-12-13。基点 `ed0f3bf`、親承認済み[外部仕様](spec.md) V1、計画者の設計指定は `gpt-6.3-astra/high` である。独立設計レビューの指摘を反映し、親承認済みである。所有は本書のみ。対象は開発CLIであり、製品UI・日本語IME・ボタン配置・拡大・狭幅は非該当である。

## 生成と所有境界（PPH-S01,S05,S07,S08）

- [repeat.py](../../tools/pssa/repeat.py) の `PROGRAMS` に `phase.py` を加える。既存5本体と新規1本体、生成先 `runtime/phase.py`（新規本体と同じbytes）もrequestとmanifestに固定する。旧97 pins＋追加44件＋Management固定2件＝143件である。旧原本・旧request・inventory・入力・設定探索を変更しない。
- 新規 `tools/pssa/phase.py` に純粋な生成変換、地点表、復号・受領照合を集める。標準ライブラリだけに依存し、import時にファイル、時計、プロセスへ触れない。旧[render.render](../../tools/pssa/render.py)のManagement適用後に `phase.instrument(source: bytes, cwd: Path, key: str) -> bytes` を適用する。cwdは復元元baselineから導く元repoであり、候補checkoutを使わない。全挿入点・ID・明示Importが一意でなければprepare前に拒否する。
- 既存[bindings.generate](../../tools/pssa/bindings.py)で生成する現行 `runtime/official.py` にだけ `phase.instrument_official(source: bytes) -> bytes` を適用し、141件検査を143件に、collectとrecomputeを下記の通り拡張する。旧referenceは変更しない。追加ファイルはextraの列挙前、変換はrequest.generatedの算出前に確定する。旧生成関数は単独で本番への入口を持たせない。生成物の直接編集、過去の調査ファイルへの実行時依存、試験用の分岐は設けない。
- `repeat.py` が読取入口とパス検証、[supervise.py](../../tools/pssa/supervise.py) が外側回収証拠を担当する。実装者の変更本体はこの2件とphase.pyである。親が[README](../../tools/pssa/README.md)の手順・判定限界を担当する。生成用の一意置換には既存の関数を再利用できるが、runtime側に生成器の依存を追加しない。

## 入力ごとの永続化と停止（PPH-S01〜S03,S05,S06）

1. `target/pssa-runs/<id>/stage3/<id>/run-01` をRUNとする。入力順は `CollectorCopy`、`AssertionsCopy` の固定2件である。生成official.collectは既存input_summaryのstartedを継承し、初回bound後・子起動前に `g.store_new` で `RUN/<CaseId>.phase.json` を1回だけ保存・再読する。厳密なキーは `{version:1,runId,manifest,caseId,inputSha256,inputLength,start,batch,frequency}`。manifestはCLIの大文字SHA、startはstarted、batchは既存reserved.batch、frequencyはmanifest.frequency＝g.HZである。既存のcommandと同値な起点を保存し、保存後も既存の時間検査を通す。途中停止時に子のprocess.jsonが未保存でも起点を保持する。
2. 各新規pwshが自身の `RUN/<CaseId>.phase.bin` を単独所有する。既存のserialEntryTickを維持し、Base限定、固定CaseId、cwd・runtime・manifest・RUNの固定絶対位置と親を含む非reparseを.NETで検証してからCreateNew、Write、FileShare.Readで開く。管理コマンドを先行解決しない。読取共有は親の受領前検査に必要であり、他の書込みや削除を許さない。
3. [仕様の48地点](spec.md#48地点の番号順序採取条件)を唯一の対応表とする。PowerShellの `Write-AnalysisPhase([byte]$LocalId,[long]$Tick)` は既存調査のBaseローカル1〜24を順に `1,8,9,10,11,12,13,14,15,18,19,20,21,22,23,24,2,3,4,5,6,7,16,17` へ写す。Helpは1→25、6〜16→26〜36、Reservedは1→37、6〜16→38〜48のみである。global ID＝既保存数＋1、最大48、非減少tick、入力時計窓を**書込み前**に検査する。各点は `<Bq` の9 bytesを一度にWriteし、直ちにFlushし、成功時だけ件数と最終tickを更新する。ID2はID1の正常復帰直後の新tickである。書込み・Flush・検査失敗は永続的にfaultとし、再試行・後点・正常通知を禁止する。
4. 調査版の単純な挿入には落とし穴がある。既存Invoke-AnalysisCaptureはthrowを捕捉して戻り得る。Invoke-SerialPassはsetup失敗後もsealへ進み、Complete-PssaCaptureは保存失敗を状態に変換し得る。よって失敗で欠けた点の後は計測を打ち切り、元の例外回収・raw/result・失敗通知を維持する。returnedはinvokeReturned設定直後にだけ記録し、writer例外を解析器の診断として取り込まない。sealは正常な後照合と時間確認の後、afterSaveは既存のtickを使い両成果物の保存成功・savedWithinDeadline等を確認した正常経路に限定する。通常診断ありでも正常取得・保存なら記録する。診断0やgateStatus=PASSを採取の条件にしない。
5. 正常通知前の `Assert-AnalysisPhaseComplete([string]$Mode)` はfaultなし・モード・連続ID列・累積24/36/48点・対応する書込み長を確認する。後続entryは実Permit検証後の既存entryである。通常経路では最後の書込みを確定して破棄エラーも成功へ流さない。拒否は既存Stop-AnalysisOnDenialを最優先とし、拒否後にfinallyからFlush・照会・別保存をしない。

writerの状態は既存調査と同じscriptスコープに置く。`$script:phaseStream` は初期nullで、任意の `System.IO.Stream` 派生を渡せる。以下も同じスコープで `phaseMode` はnullから文字列、`phaseCount` はintの0、`phaseTick` はlongの0、`phaseFault` はboolのfalse、`phaseIds` は空の `List[byte]`、`basePhaseIds` は上記写像の `byte[]` とする。本番はFileStream、独立試験はMemoryStream・故障を発生させるStreamを用いる。

## 受領、実許可、成功audit（PPH-S03,S05〜S08）

- `phase.decode(data: bytes | None, start: int, batch: int, frequency: int) -> tuple[str, tuple[int, ...]]` はID順の有効tick列を返す。boolを除く正整数、batch≦start、`start ≤ tick < min(start+9*frequency,batch+30*frequency)`、非減少、ID＝1から連続を要求する。空/不在は `missing`、1〜47点は `partial`、48点432 bytesは `complete`。不正ID・逆転・末尾断片・超過は `corrupt` とし最初の不正直前で打ち切る。時計不正はcorruptで有効0点である。呼出側はregular・単一link・非reparse・長さ安定を確認し、過大ファイルは最大433 bytesで検出する。
- 生成official.collect.receiveは従来のreceipt、raw/result照合を維持し、permission・次slot作成・ready確定に先立ち同入力のmetadataと累積列を実読する。liveでは長さが厳密に216/324/432 bytesである。前回受領済みprefixの全bytesを維持し、当該段階のentry/parser/module/loaded/invoke/post/sealとafterSaveをproof.ticks及びproof.afterSaveTickと一致させる。既存のbefore〜received、bound・check_time、ready・実送信直前の期限検査を維持する。読取中は子が次の許可待ちまたは最終通知後であり、同時追記を前提にしない。
- journal `<CaseId>.process.json` の各events要素へ `phase={metadata:g.ref(metaPath,metaBytes),prefix:g.ref(binPath,prefixBytes)}` を追加する。refはpath,length,sha256である。受領時の値を保持し、終了後に再構成して受領済みにしない。既存のproposedと実sentを区別する。正常な子終了後、collectが返る前に全432 bytesと全3参照を再確認する。process証拠の既存の完全一致検査と入力要約→collection→verified/final→witness→terminal→finish/saved→observedの照合を残す。正式receiptと結果はschemaVersion 2のままである。
- replayでは同じreceiveを通し、最終432 bytesから各時点の厳密な先頭長を切り出して保存済み参照と全件一致させる。recomputeのRUN許可集合へ両入力の計4ファイルのみ追加する。metadataもmanifest・入力・report.start・reserved.batch・実argvと一致させる。単調な1点改変や別の正常列でも元のprefix SHAと一致しない限りauditは失敗する。許可再送や証拠更新はしない。
- 全費用を既存の作業9秒、入力保存後照合10秒、集合と外側30秒、絶対期限に含める。境界一致は失敗である。Base49→Help1→Reserved1、最大2子6回4許可・同時1、全flag、512 MiB、256件/2 MiB/失敗64 KiB、merge・診断保存後の次入力停止を維持する。

## 回収と読取り（PPH-S02〜S04,S06,S07）

実拒否・実4/5を観測したらその時点で全停止する。既存の両Jobの終了取得点とCLIの伝搬を維持し、新規境界でもPermissionErrorを一般例外より先に伝搬する。実行者は停止後にtimingも起動しない。停止を示すファイルを後書きする方式ではこの制約を守れない。

通常停止では既存Jobの停止・直接子回収・Job空・両pipe EOFを維持する。supervise.runはrecordの実終了を4/5優先で判定し、既存の失敗finish（afterReadback=null）・成功finishを保持する。正常なJob回収後にr.auditや時刻確認で非拒否失敗となりfinish未発行の場合も、同じ失敗finishを排他的に一度だけ保存できるようにする。失敗した保存をやり直さない。回収を証明できなければ読取りを許可しない。

`repeat.timing(root: Path, arg) -> int` はparse直後に分岐し、生成・restore・runtimeのimport・子起動・再解析・audit・ファイル変更をしない。audit同様、元の期限引数との一致を要求し経過後の閲覧を許す。以下の順で検査する。

1. 指定root配下のmanifest全bytesのSHA、runId、root、元cwd、stopAt、固定入力順・長さ・SHA、周波数、requestの同一性とmanifest内のrequest pinを照合する。証拠内の任意パスへ追従しない。旧正式requestに採取機能がない場合は「時刻記録なし」とだけ返し、時刻ファイルを探さない。新候補のpin欠落や不一致は旧版へ降格しない。
2. claimの厳密な同一性、finish.claimの実ファイル参照、finish.processの固定record argv・終了値・正のpidと時刻順、enrolled=true、active=0、eof=[true,true]、flags=8704、limit=512 MiB・peak範囲を検証する。外側のJobが配下全体を包含する。terminal、launch、witness、outer、入力別processの保存済み記録も時刻列より先に検査し、対応する固定argv・実終了・同じ回収条件・親子時刻順に矛盾があれば中止する。4/5は判明直後に伝搬する。外側の期限停止・取消しで内側の記録自体が未保存なら、当該ツリーを包含するJobの停止理由と回収完了を積極的に確認できる範囲に限る。成功を要求するg.receipt_ofで通常の期限停止を除外しない。未知・不足・矛盾なら「回収不明」で終了2、phaseファイルを開かない。
3. 回収後のみ各固定名のmetadataとbinを確認する。reserved、manifest、入力、起点、周波数、保存済みargv・受領参照と照合する。入力混同や時計根拠の不足なら時間と最後の地点を不明とする。記録不在だけでNotRunを推定せず、同一runのcollection.notRunと予約・起動証拠が整合するときだけ未実行とする。受領未到達部分のハッシュによる真正性は保証されない。破損時は根拠のあるprefixだけ「破損前の観測」として扱う。
4. **未受領の点も含めて**、decodeの入力時計窓に加え、当該解析子の `process.start ≤ tick ≤ process.end` と各包含Jobの証明済み生存期間の共通範囲に限定する。時刻順を保っていても子の開始前・終了後の点は破損である。内側記録が未保存の場合は手順2の回収証明と、同じ入力への束縛・包含Jobの確認済み時刻窓で裏付けられる範囲だけを使う。未知の子の起動・終了時刻は作らない。
5. ID25以降はBase、ID37以降はさらにHelpの正常受領が必要である。当該入力・pid・modeのstdout受領とeventsの受領時刻・prefix参照・ready順序を確かめ、受領と残予算から定まる次モードのPermitがeventsのproposedとprocess.sentの対応位置の両方に完全一致し、ready≦次entryであることを要求する。proposedだけでは実送信を証明しない。窓逸脱・許可矛盾の時点以降は表示しない。証拠欠落でも裏付けのない範囲は不明とし、確定済みprefixを越えてlastや時間を推定しない。
6. stdoutはUTF-8のJSONオブジェクト1個とする。`formalVerdict` は常にnull、`inputs` は固定順の2要素である。各入力に `caseId,status,count,last,points` と未観測範囲を含める。statusはdecodeの4種と、未実行を確認できた場合の `notRun` である。countは妥当点数、pointsは順に `{id,label,elapsedMs,deltaMs}` を持つ。labelとlastは `Base.pssaStart` 等の完全名とし、last不明時と初点のdeltaMsはnullとする。起点からの経過と隣接差はtick差×1000/周波数である。計測・保存費用を含み、停止命令位置や原因を断定できない旨と「正式判定は別途audit・独立Post」を明記する。旧版・読取不能は通常の2入力結果と分け、空のinputsと固定の理由を返す。入力・診断・例外本文・端末パスを出さない。表示成功は0（部分・欠測を含む）、破損・検証不能は2、拒否は4、実5は5である。4/5では追加出力もしない。0は正式合格を表さない。

## 独立試験・実施への引継ぎ（PPH-S01〜S09）

独立作者は `test_phase.py`、`test_phase.ps1`、`tests.md` を所有する。仕様表を直接期待値とし、PowerShellは生成構文とMemoryStream・失敗streamで両入力・全写像・正常復帰位置・Write/Flush故障を検査する。Pythonは独立構築した時刻列と合成processで各期限の直前/一致、途中停止、破損、順序を保つ改変と差替え、次許可0、成功replay、診断あり、回収不明時の時刻読取り0、拒否後の追加操作0、timingの非書込み・非起動・非漏えいを検査する。

未受領の部分列で入力窓内かつ単調でも、解析子・包含Jobの開始前／終了後、ID25/37に対するproposedだけの状態、実sentと受領の不一致を否定対照にする。別の `--live-writer` 試験では固定pwshで生成スクリプトのwriter部分だけを隔離実行する。解析子本体・解析器・実入力を使わない。24点と36点の各Flush済み通知後、子がstreamを開いたまま待つ間にPython親がそれぞれ216／324 bytesを実読する。合成の終了2で中断・回収した後も両prefixが一致し、後点が追加されないことを確かめる。この試験用の同期通知は本番に追加しない。

旧期待の変更は禁止である。旧8件は候補一覧・件数だけを6本へ対応させる。旧22件はtest_chainの合成jobにのみ各receiptと一致する累積列を仮想ファイルとして供給する（必要な合成frequency等を含む）。旧対照の全分岐・検査・停止順を残す。試験側のメモリ内変換は次の原本SHA256と一意spanを要求し、それ以外の差分を拒否する。明示版の旧単体binderは42 extras・141 pinsのまま、新たに本番44 extras・143 pinsと全生成物の対照を置く。

| 原本 | SHA256 |
| --- | --- |
| EXPLICIT/test_explicit.py | `394A2B4287D31C8EE5FD9AF1D9111B8AB8BF0B99EC28526BBA40788BD4539077` |
| REPEAT/test_repeat.py | `2C60956E1B9E431E65EC6E86C255BA33CD8A47C95CFE871D798F7AC93B01A3C5` |
| snapshot/stage3-formal-r2/test_chain.py | `21AB5FA066065424225651305D8043EE3E3D07D22EB0910C75245A273C66FE74` |

元cwd・固定実体で下記を個別に実施する。旧8件は書込み禁止、旧22件は隔離予約への書込み許可という監査hookの違いがある。両方のhookと起動遮断を保持するため、試験側の旧版対照は各別プロセスで実施する。各emitの終了0を確認してから直後のPowerShellへ保存済みstdoutを標準入力として渡す。同時パイプ起動をしない。各実拒否・実4/5は以後の全操作を打ち切る。

```powershell
python -B -E -S tasks/PSSA-PHASE-001/test_phase.py -v
python -B -E -S tasks/PSSA-PHASE-001/test_phase.py --legacy-explicit -v
python -B -E -S tasks/PSSA-PHASE-001/test_phase.py --legacy-repeat -v
python -B -E -S tasks/PSSA-PHASE-001/test_phase.py --emit-ps
pwsh -NoProfile -NonInteractive -File tasks/PSSA-PHASE-001/test_phase.ps1
python -B -E -S tasks/PSSA-PHASE-001/test_phase.py --live-writer $pwsh $pwshSha256
python -B -E -S tasks/PSSA-EXPLICIT-001/test_explicit.py --emit-ps
pwsh -NoProfile -NonInteractive -File tasks/PSSA-EXPLICIT-001/test_management.ps1
```

独立Preで従前10時間の絶対上限内の期限、未使用ID、元baseline絶対パス、固定実体、候補・試験・生成物・依存・保護対象のSHAと完全argvを具体化する。prepare発行SHAをreviewで照合し、承認後runは新IDの1回のみである。以下は分岐別の書式であり連続実行しない。auditは成功時のみ、timingは回収確認後のみである。

```powershell
python -B -E -S tools/pssa/repeat.py prepare --baseline $baseline --id $id --until $until
python -B -E -S tools/pssa/repeat.py review --baseline $baseline --id $id --until $until --sha256 $sha
python -B -E -S tools/pssa/repeat.py run --baseline $baseline --id $id --until $until --sha256 $sha
python -B -E -S tools/pssa/repeat.py audit --baseline $baseline --id $id --until $until --sha256 $sha
python -B -E -S tools/pssa/repeat.py timing --baseline $baseline --id $id --until $until --sha256 $sha
```

独立Postで機構の観測範囲、未到達点、正式判定と旧反復未達を分ける。追加負荷で9秒に達する可能性がある。予熱、再試行、期限変更、旧証拠への補記はしない。本設計の証拠はソース・原本SHA・仕様の静的照合である。実行、実測、受入は未実施。設計子のprovider実行値、週枠、usage開始・終了は未取得である。

## 独立レビューによる境界の補足

- 保存後の再照合が終わった時刻自体が集合30秒以上なら成功通知を行わない。監督側は回収済みの通常失敗を示す `afterReadback=null` のfinishを一度だけ保存する。実拒否・終了4/5と保存自身の失敗にはこの保存を追加しない。
- 旧正式版を識別する本体集合・依存数は、Management明示読込み前の4本・138件と、明示後の5本・141件である。指定SHA、requestと対応する依存の整合、phase関連ファイルがないことを要求する。
- 外側期限により解析子の記録が未保存の場合も、第2入力の開始は確認済みの第1入力終了以降でなければならない。保存済み受領は必須キー集合、型、上限、SHA形式を検証してから継続根拠に使う。
- 時刻ファイルを開く前後の検査に加えて、読取りに使ったハンドルの情報とも照合する。書込み側の共有モードとの両立を実ストリーム試験で確認する。
