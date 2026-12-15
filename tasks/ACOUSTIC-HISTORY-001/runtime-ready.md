# I3-C0-S・1H と復元予約の境界

2026-12-15 / ACOUSTIC-HISTORY-001 / 基点 `d46153c` と進行中の1R差分。親受領の第1〜5段階承認、[実行計画](stages-1-5.md) の設計 X（gpt-6.3-astra/high）、[仕様](spec.md) AH-AC09/15/16、[境界設計](design-i3-runtime-boundary.md) §2・6〜9、[I3設計](design-i3.md) §8 を前提とする限定追補である。以下の追加APIは提案である。1Rの作業中スタブを完成した証拠には使わない。1SはQwen再生だけ、1H最終単位で初めてhost全体を判定し、第2段階で初めて画面から適用する。

## 1S　C0-01/02/03/05　Qwenの原音再生

### 所有と署名

1R返却後、`src/media/speech.rs`（実体・合成seam）→ `src/media.rs`（crate内再公開）→ `src/app/backup_ui.rs`（台帳）→ `src/app/qwen_reading_ui.rs`（実操作）の4本である。各末尾の独立cfg(test)を作者が先に所有し、本体と同時編集しない。

```rust
// media から pub(crate)。Attempt は非 Clone、Identity は Clone + Eq + Hash。
impl SpeakerAttempt {
    fn new() -> Self;
    fn identity(&self) -> SpeakerIdentity;
    fn witness(&self) -> SpeakerWitness;
    fn play_wav(self, wav: &[u8], rate: f64) -> Result<Speaker, String>;
}
impl SpeakerWitness {
    fn identity(&self) -> SpeakerIdentity;
    fn observation(&self) -> SpeakerObservation;
}
impl Speaker {
    fn tracked_identity(&self) -> Option<SpeakerIdentity>;
    fn stop_and_release(self) -> Result<(), String>;
}
// backup_ui の RestoreRuntimeEvidence 内、pub(super)
fn register_speaker(&self, owner: u64, generation: u64, witness: SpeakerWitness);
fn retire_speaker(&self, owner: u64, id: &SpeakerIdentity);
```

- identityは1R同様に生存中のArc割当を比較し、再生を開始するたびに新規発行する。台帳はowner・開始generation・identity・採用状態（開始中/保持中/引退）・最終観測を保有する。開始成功は `note_qwen_transition` の専用 `SpeakerStarted(SpeakerIdentity)` で同keyを照合する。未完だけにwitnessを保持する。再生の内容やCOM参照を台帳へ移さない。
- `SpeakerObservation` は読取専用で、開始結果（未確定/失敗/再生開始）、stop結果（未要求/成功/失敗）、player（生成前/未生成確定/保持中/Close成功/Close失敗）、handlerの解放、Rust側player/source/stream保持終了、証拠喪失を独立に返す。同じ証拠に単調な終端を書き、別ownerの成功で失敗を上書きしない。失敗したstopは履歴に残る。正常Closeまで観測できてもstop失敗を当該試行の成功・再開許可に変えず、C0-03の負例はUnknownに保つ。
- 現物の `Speaker::stop` はpendingのCancelとPause/巻戻しであり、engineを保持する。再開できる共用stopの意味は維持する。追跡再生は毎回新たなSpeakerを使い、既存のWAV検査・メモリstream・再生構築本体を共有する。1回使った追跡Speakerへの別のstartを拒否する。新たなplayer生成直後、最初のfallibleな設定より先に同一のClose担当を置き、構築途中の失敗も覆う。現在の `SpeechPlayback::drop` のCloseをこの一箇所にまとめ、明示解放とDropで二重実行しない。Closeの戻りと所有参照の解放後を区別する。単なるDrop開始やpanicは成功にならない。
- `MediaFailed` が実際に保持するclosureに1R型の寿命guardをcaptureし、最後のclosure解放を記録する。未登録であることが確定した経路も区別する。通知時刻・イベント解除要求・無音・自然終端・`!playing` は解放証拠にならない。旧handlerが書けるのは旧player専用のfailureだけである。UIは解放を待たない。OSの物理的な消音時刻を保証しない。

### 実経路

1. `dispatch_frame(Play)` は読込中/原音なしなら従来どおり開始しない。旧Speakerがあれば既存の停止経路へ通し、停止失敗で新規再生を開始しない。旧keyの解放待ちと新keyの開始を同時に保持できる。新Attemptを作り再生呼出し前にbind済み台帳へ登録する。失敗時は同keyを引退させ、成功時だけ同keyのSpeakerを保持する。失敗通知・raw_audio・送信確認内容を保つ。台帳記録不能はsticky lossである。
2. StopPlayback、選択/録音/送信前停止、snapshot Err、target失効、close/Dropは共通helperへ集める。実Speakerからkeyを取得し、take後に `stop_and_release` で既存stop失敗時もengineを外して解放を試み、同keyの採用先が外れた事実を `retire_speaker` に渡す。Err時の通知・false返却を維持する。Dropでの再停止や次の再生で旧障害を消さない。通常の表示poll以外で `Speaker::snapshot(&mut self)` を使わない。
3. 現在/初回引退DTOに `speaker_identity: Option<SpeakerIdentity>` を加える。close先頭のDTO凍結、controller.close、媒体終了の順を維持する。1R/Dと同様に、present・実key・同ownerの保持中1件が一致する場合のみ従来の一律lossを避ける。登録漏れ、別owner/別key、二重登録、矛盾終端、借用で遷移を落とした場合はUnknownを固定する。開始generationは開始時に検査して保存する。controllerの取消しでgenerationが変わっても旧key自身の解放を回収できる。他の世代の現再生には適用できない。
4. `collect_finished` は引退済み、開始結果確定、未生成確定または正常Close＋参照解放、handlerなし/解放済み、必要なstop成功をすべて同keyで満たして初めて当該成分をQuiescedにする。開始失敗時もplayer生成済みならClose証拠が要る。通常の未完はBusy、証拠喪失・失敗はUnknownである。親taskの採用失効が先でも媒体成分は残す。無関係な旧media loss・decoder・runtimeの扱いは1Sでは変更しない。

作者は実 `Play → StopPlayback/Play/close/check_target` を通し、native境界のみを置換する。実構築と同じClose担当、handlerと同じguardの保持/解放、生成前失敗・設定/Play失敗・snapshot障害・Pause/Close別々の失敗、旧callback遅着、二重close、非破壊観測を検証する。既存共用stop後の再開・音量・repeat、通常/early-trialの媒体とQwen回帰、実closureのcaptureと途中Errの独立確認が必要である。

## 1H　実装を分ける境界

表の順で担当を返却する。同じファイルの試験は各行の作者が先行する。行ごとの完了条件は当該成分のみであり、最後まで全体の暫定Unknownを外さない。以下の `app/` は `src/app/`、`app.rs` は `src/app.rs` である。

| 単位・受入 | 所有順 | 個別の完了証拠 |
| --- | --- | --- |
| H-D　C0-01/03 | `tools/qwen-audio/src/{audio_backend,audio,audio_jobs}.rs` → `app/{backup_ui,qwen_reading_ui}.rs` | 実decoderの未生成/全waitとDの受信・終了を独立に照合 |
| H-Q　C0-01/02/03 | `app/{backup_ui,qwen_reading_ui}.rs` | 同ownerのruntime解放・task終了・閉じた理由。既存 `src/qwen_reading.rs` のwitnessを再利用 |
| H-W　C0-01/03/05 | `src/codex.rs` → `app/backup_ui.rs` → `app.rs` → `app/notifications.rs` | WordApp直下6箇所のpending、親workerと配下の終了、受信/破棄、起動失敗終端と取消しepoch |
| H-P　C0-01/03/05 | `app/{chat_media,control_settings,run_history,vocabulary_ui,qwen_settings}.rs` | 残る4箇所のpending、設定用probeの終了。H-Wのhelper使用 |
| H-R　C0-01/03/04 | `app/backup_ui.rs` → `app.rs` → `app/{chat_media,audio_controls}.rs` | 学習・会話の実録音2経路とcallback解放、保存失敗保全 |
| H-S　C0-01/03/05 | `src/media/speech.rs` → `src/media.rs` → `app/{audio_controls,qwen_reading_ui}.rs` → `app.rs` | 共用TTSと保存WAVの開始・置換・閉鎖・停止後再開を区別 |
| H-A　C0-01〜05 | `app/backup_ui.rs` → `app.rs`、必要時に専用試験1本 | 全開始点の再検索、実constructorから通常idleのReady、全拒否、予約の照合 |

### H-D　decoder

- `AudioInput::decode` のRIFFはparseだけである。非RIFFは同一loadからprobeを含む複数の `audio_backend::supervise` に入る。現 `stop_child` はwait結果を捨てる。拡張子・結果のOk/Err・cancel・worker終了のどれからも子の終了を推定しない。
- 一つのloadごとにprivateな `DecoderTrace` を作り、追跡版read_audio→decode→run→superviseへ参照を渡す。既存直接利用の署名はthin wrapperで維持する。実spawn成功直後から同じchildのwait成功までを数える。pipe生成失敗の `stop_child`、timeout、kill、panic途中も含め、未照合、wait失敗、overflowは記録する。job closureが正常に戻る時だけ同じloadの証拠へ結果を確定する。先行cancelでloadを呼ばない正規経路も未生成確定である。任意closureやpanicから未生成を推定しない。
- lib境界は `AudioLoadSnapshot::decoder_stopped(&self) -> Option<bool>` の読取追加だけとする。Some(true)は追跡経路の未生成確定または全wait成功、Some(false)は処理中、Noneは不明である。scoped pipe回収を含む外側workerのFinishedは別途必須である。Dのcollectorが同一identityの終端をwitness解放前に凍結する。Dのthread/receiver/dispositionのquiescedとdecoder証拠を別に判定する。最終Unknownが後続jobの成功で消えることはない。audio cleanup警告・エラー優先順、既存timeoutを保つ。

### H-Q　runtimeと揮発内容

- 本番のruntime生成成功で `RuntimeCreated` と同時に一度だけopaqueなruntime keyを同じownerへ登録し、dialogにも保持する。既存の生成のみの通知、未bind、後付けruntimeは追跡成功扱いにしない。初回DTOに存在/keyを固定する。正常登録時はLive→引退待ちとし、既存の未観測lossを立てて後で解除する操作を避ける。
- `close` の既存順序の末尾で、追跡済みruntimeを専用の短命threadへ一回だけ渡し、そこで通常の `drop(runtime)` の復帰まで待つ。UI側は先に容量1のchannelと受信threadを作り、spawn成功後に所有権を送る。spawn/送信失敗時にUIでruntimeを同期破棄しない。所有が残る時は従前の `shutdown_background` に戻し、未移管・未登録・panic・取違えをUnknownに固定する。台帳は `(owner,key,JoinHandle<()>)` を保持し、collectorだけがis_finished後のjoin成功を採用する。終了要求、送信完了、taskのabort/終了だけでは許可しない。未完のthreadをUIでjoinしない。台帳を失えばUnknownである。専用試験の `finish_egress_test` は既存の同期回収を維持する。
- `ReadingRuntimeWitness` のTasksFinished＋最終世代照合による採用失効、D/R/S、runtimeを毎回合成する。先にtaskを回収しても他成分を回収し続ける。全成分が終端ならQuiesced、追跡中ならRetiring、いずれか喪失ならUnknownである。無効化されても保持されているdialogをReadyにしない。遠隔停止やNotSentを推定しない。
- 初回DTOは過去の事実として保持する。現行の `qwen_reading_ui.rs` はfooterで「この画面を閉じると録音と結果を破棄します」、設定移動前にも破棄を告知している。この表示に対応する明示Close/有効なGoToSettingsのdispatchだけで、同owner・初回世代に `ExplicitDiscard` を記録する。実際の既存clearと採用失効、解放の全確認後に限り過去分を現在の未保存数から外す。明示操作前のtarget失効、直接None、viewport終了、Drop、単なるclose関数呼出しには付与しない。初回に内容ありで処置不明なら履歴を残しUnknown、後続の空closeで補わない。初回内容なしには処置証拠不要である。今の録音破棄はその録音だけ、Restartは再評価準備だけに効く。I6導入後はAH-AC08に基づく保存確定/明示破棄のみ有効で、詳細画面closeはこの既存経路を継承しない。

### H-W/P　pending・接続確認

- `RestoreRuntimeEvidence` にhost内のchecked epochで採番したworkerごとの未完表を追加する。`spawn_host_worker(&self, work: impl FnOnce() + Send + 'static) -> std::io::Result<()>` が開始を記録し、実JoinHandleを保有する。spawn失敗は開始失敗終端、開始後の記録失敗はsticky lossである。既存Pendingのliteralやrx型を変えず、pending保持を独立にBusyとする。起動前の二重pendingを許さず、通常のtickで受信/不採用/切断を処理した時にもepochを進める。結果の採用中は同一UI呼出し内で処理を終える。送信済みでもworkerが未終了、worker終了でも未受信ならどちらも拒否する。
- H-Wは `app.rs` のStudy、同期PlaySoundWを呼ぶ録音再生、batch、接続/生成、会話、教材生成の各spawnを置換する。H-Pは表の4本のpendingも同じ経路へ接続する。`run_history` は現在pending代入がspawnより先であり、失敗時に待ちを残さない。設定用 `QwenConnectionEditor` はproduction生成直後に同じ台帳をbindし、`start_probe` の実threadも追跡する。既存の最初のearly-trial拒否を動かさない。probeのcancel/receiver破棄・editor閉鎖とworker内runtimeの通常Drop後のthread終了は別である。未bindの稼働やprobeを失った記録はUnknownである。設定値・鍵・送信先を台帳へ入れない。
- `tick` 末尾はpendingなしでbatch_runningなら毎回 `launch_next_word` に入り、`reserve_generation` がspawn前にai_callsを加算・保存する。全pending経路でspawn成功後だけ当該pendingを設置する。spawn Errではその呼出し内で自分の予約を失敗終端にし、pendingなし、batch_running=false、fetch_then_generate=falseを確定してエラーを通知し、後続の開始表示・自動再開へ進まない。別の既存pendingは入口で拒否して保持する。queue先頭、保存済みqueue、入力・draft、既に保存した当日の予約数を維持し、再開は利用者の操作に限る。probe専用の失敗は既存probe内で終端にする。
- H-Pの `vocabulary_ui.rs` の取得後自動生成の開始と、H-Wの `notifications.rs` の「生成・通信の中断を要求」「取得後の自動生成を取り消す」は実遷移時にepochを進める。後者は取得自体を継続する。取消し要求ではpendingや実handleを回収しない。作者はspawn境界にErrを注入し、実tick→batch予約→spawn失敗と実取得起動失敗の両方で、直後の両flag・pending・通知・queue/draftを確認する。さらに複数tickで再spawn、ai_callsの追加加算、追加の予約保存、送信が各0であることを確認する。2種の取消しでepoch差・実処理終了前の拒否も確認する。
- `src/codex.rs::Server` はstdout/stderr readerをdetachし、Dropでchild.waitの失敗を捨てる。外側workerだけで全停止を主張できない。libの小さな読取証拠 `CodexWorkerWitness` と同期処理を包む `run_tracked` に限定し、host workerのclosureをこの範囲で一度実行する。既存の同期呼出し列に沿い、thread-localの有効範囲をRAIIで戻し、別worker/再入時の混同を拒否する。scope内spawn成功時に子の未回収を記録し、同じServerのwait成功だけで回収、構築途中失敗で未照合ならUnknownである。両readerの実handleを証拠に残し、終了後collectorが回収する。scope終了、worker終了、全子wait、reader終了の積を使う。切断・取消し・readerの送信失敗を成功扱いしない。子を生成しないworkerも自然に完了できる。既存のVolta、認証、PATH、送信経路、実行期限に触れない。UIから終了操作を追加せず、遠隔サービスや外部プロセス全般の終了は主張しない。

### H-R/S　共用媒体

- 学習・会話の両 `Recorder::start` を同じhost開始helperに集める。1Rの `RecorderAttempt` とwitness、終端照合を再利用し、host用slotをQwen ownerと分離する。stop_recordingで実keyをHandlingにし、既存の `wav` 保持、会話保存または `unsaved_chat_audio` 退避、失敗通知まで終えてから終端にする。cancel_recordingとon_exitのtakeも照合する。両callbackとDrop復帰を待つ点は1Rと同じである。
- 共用Speakerは起動時から存在する。内部にchecked世代と未完保持を置き、`restore_observation(&self)` が世代、pending/engine有無、旧世代の解放待ち・lossだけを返す。初期の空engine＋空pending＋未開始は既知idleである。`say_at_rate` と `play_wav` が新しいoperation/playerを作る時点から追跡し、旧停止Errで新しい一時ownerを失う経路も含める。playerは1Sと同じ解放担当を使う。cancelした合成operationを引退列へ移し、通常の更新周期でだけStatusを確認する。Startedの間は保持し、Completed/Canceled/Errorを確認して結果採用なしで解放する。Status不能で証拠を落とせばUnknownである。
- `speech.rs::play_wav` はengine格納後にPlayを呼び、`chat_media.rs::play_asset` は成功時だけパネルを表示する。Play Errではその場で当該新keyのengineだけを外して共通解放担当へ渡し、元の再生エラーを返す。別key、旧引退列、音量等の設定には触れない。UIの `speech_controls` は非表示時に即returnするため、`app.rs::update_ui` 冒頭の遷移側で表示に関係なく引退列を回収する。合成結果を採用する `snapshot` を非表示時に呼ばない。作者は非表示からのWAV実開始でPlay Errを注入し、当該engineなし、Close一回、旧key不変、handler保持中は拒否、非表示frameで解放後回収、Close失敗ではUnknown維持を検証する。
- panel内停止は再開可能なのでloadedの間はBusyである。パネルを閉じる `stop_speech` と `open_qwen_reading` の既存非表示化だけは、stop成功後、再開先を外す `release_current(&mut self)` でengineを明示解放する。音量・repeat・voice一覧は維持する。自然終端、pause、表示flagだけでは許可しない。表示中のpoll、エラー、置換の回帰を確認する。復元操作からこのhelperを呼ばない。

## H-A　C0-02/04/05　全体判定

既存 `WordApp::observe_restore_runtime(&self) -> RestoreRuntimeSnapshot` に集約する。遷移側だけが登録・回収・epoch更新を行う。read側は純粋な値の比較だけで、poll、join、clear、保存、取消し、engine、送信、再登録を行わない。

| 観測対象 | 判定 |
| --- | --- |
| 同一scopeのQwen、D/R/S、runtime、全host worker、共用媒体 | 各表で実ownerと照合する。live dialog、設定editor/probe、保持中、未採用、解放待ちはBlocked。未知・矛盾・取りこぼしはUnknown。過去の初回DTO、喪失理由、未完表は別々に保持する |
| session、batch_running、fetch_then_generate、pending、recorder、chat_recording_id、pending_import、pending_restore、backup_restore | 保持中はBlocked。停止中の永続batch_queueだけでは処理中にならず、既存の未収録範囲に残す |
| pending_chat_file_send/drop/delete/rename、media_preview、file_preview、色編集、設定離脱/破棄確認、録音確認 | 旧対象へ遅れて作用できる確認・編集中はBlocked。閉じていないchat用の添付・教材編集等、復元時のresetで失う編集状態も拒否する |
| unsaved_chat_audio、wav、answer、draft_text、教材作成中のmaterial_base、provided_words、replacement_phrase/meaning/conditions、変更中の設定 | 退避されない実入力が残ればBlocked。設定は `settings_changed()` を使う。表示専用の検索・選択・キャッシュや未変更の設定タブ表示のみでは妨げない |
| 学習ink、注釈 | `!ink.empty()`、`annotation.frozen()`、textあり、`annotation.strokes.iter().any(非空)` の論理和でBlocked。点1個・文字なし・未固定を拾う。空strokeだけでは妨げない |
| Progress内の会話draft、日本語下書き、material_draft、ai_calls | 現メモリ値をP-Aが退避し、最新の保存済み履歴rootを用いる。dirty単独では妨げない。ユーザーに保全範囲を示す。教材登録の同意には転用しない |

全理由を集めてUnknown優先、次にBusyまたは未保全内容ありでBlocked、残りだけReadyである。constructorの単一生成点で全開始経路をカバーした台帳、空の実owner、初期Speakerを照合すれば未起動の通常idleはReadyとなる。storageなし、読取失敗、復旧中等の保存側の可否は別の検査であり、runtime Readyだけで適用を許さない。I6未搭載は対象集合から明示除外し、搭載時は実job、未保存report、保存再試行、取消し、採用五要素を同じstampへ結ぶ。搭載して観測接続なしはUnknownである。

同一scopeは `Rc::ptr_eq` で確認する。登録、起動失敗、開始/置換、失効、初回終端採用、sessionのstart/finish_session、batch開始/終了、予約開始/終了を含む実遷移で既存checked epochを進める。共用Speakerの独立世代もstampに含める。読取中の借用競合はその回だけUnknown、遷移を落とした場合・上限到達はsticky Unknownである。新たな正常事例で初発lossを解除しない。UIだけが変更する入力と確認には下記の排他的な予約を使い、予約期間中に同じ画面を再実行してABAを許さない。ownerの開始終了をframe前後の件数差だけで検出しない。

## 第2段階への接点　AH-AC16

画面には `Prepared::is_legacy(&self) -> bool` で選択元の検証済み形式を伝える。v2にも履歴なしの形式があり、Progressやsummaryの有無だけでv1と判断できない。下表はビルド時の `feature = "early-trial"` で分ける。同featureの通常constructorからも試用制約を迂回させない。

| 構成 | export | 予約成立条件と適用 |
| --- | --- | --- |
| 通常版 | `backup::export_v2(storage, dest, &deck, &progress)` と `ExportV2Report.omissions` | v1/v2とも `Prepared::preview(storage, &progress)` に成功しsummaryがあるものだけを予約する。適用はPのsource/target再読、seal/CAS、退避、intent、metadata確認を通す。preview失敗を直接復元へ回さない |
| early-trial | 従来のv1 `backup::export` と既存の履歴拒否 | `backup::prepare` 後に検証済みv1、入力・現在とも履歴なし、未previewを要求する。既存の教材・会話・原本件数と置換/退避の確認後だけ同じPreparedを試用画面専用の `restore_trial_v1` へ渡す。履歴の有無を問わずv2を拒否し、履歴付きv1も拒否する。previewは呼ばない。両形式を容量照会前に拒否する既存のpv16を維持する |

**試用画面の追補（BU06、BU17–23）**　選択後の入力差替えと、メモリに反映されていない保存先の履歴を検出する。予約時には復旧を伴わない `Storage::read_progress` でも履歴なしを確認する。適用時には書込み権を一度だけ取得し、`backup/restore_prepare.rs` で選択時の内容と公開フィールドを再照合する。`backup.rs` で現在の保存状態を再読し、履歴があれば退避前に拒否する。退避、原本の確認とコピー、`commit.rs` での保存完了まで同じ書込み権を保つ。更新記録の発行前にも旧値・候補のどちらかに履歴があれば拒否する。汎用のv1復元は既存の保存先の履歴を保持する。外部からの強制変更を退避後に検出した場合、作成済みの退避や原本は消さない。

1. 履歴は保存確定済み、非履歴値は既存candidateの範囲である。進行中/未保存の音声履歴、処理そのもの、資格情報等の未収録範囲を示す。通常版の `RuntimeObservation::NotObserved` は件数未確認と明示し、0件や観測済みに変換しない。現hostの観測結果とbackup内情報は分ける。既存exportの制限を保ち、復元Readyを得るためにexportから自動保存・停止しない。
2. `WordApp::reserve_restore(&mut self, prepared: backup::Prepared) -> Result<(), String>` がReadyを確認し、表の予約成立条件を検査して前後の観測を照合する。失敗/衝突時は理由だけを表示し適用不可とする。成功時のみ `backup_restore: Option<RestoreReservation>` に非Cloneの当該Preparedとprivate stampを一体で保持する。stampは予約開始で進めたepoch、scope、全ownerの識別子と世代・状態、共用媒体世代、I6接続状態を含む。予約作成直後に復元を実行しない。
3. 通常観測は予約ありを必ずBlockedとする。`recheck_reserved_restore(&self) -> Result<(), String>` だけがselfに現存する同一予約自身の占有を除外して観測し、他の理由なし、同一stamp、表の当該構成の条件を要求する。呼出側が任意の予約を無視できるboolを渡さない。確認の有効化時とクリック/keyboard受理直後の両方で検査する。変化が一度でもあれば予約を失効させ、元の件数に戻っても再選択と当該構成の確認のやり直しが必要である。再びReadyになっただけでは自動実行しない。
4. `update_ui` は予約中、通常の `tick`（20秒自動保存、pending採用、batch開始を含む）や背面window、ショートカット、native drop、zoom入力を動かさない。予約画面と取消し/閉鎖だけを処理してreturnする。`raw_input_hook` も対象である。予約作成frameも残りの画面処理へ進めず、確認は次の描画から行う。予期しない実ownerが現れれば適用を拒否し、予約を失効して通常の処理へ戻れるようにする。取消しは予約だけを消費する。未確認の処理を保留したまま適用しない。
5. 最終再確認、予約の取出し、同じPreparedの同期適用（通常版は `restore`、試用版は `restore_trial_v1`）を同じ排他的なUI呼出しで直結する。間にpoll、通知、保存、callback、非同期待機を挟まない。成功時だけ返却deck/Progressを採用し、既存のdirty/fatal処理と `reset_chat_view_after_restore` を行う。失敗時は記憶中の値を残し、pendingが残れば既存fatalと再起動復旧へ渡す。予約は使い切りである。確認前・取消し・再確認拒否はwriter 0、全復元経路はengine/POST 0である。
6. 通常版は `restore_summary()` の教材追加/変更/削除、履歴追加・重複・trash・必要容量、未収録情報を日本語で示す。通常版の旧形式は「音声履歴は含まれない。現在の音声履歴は保持する」とする。両構成とも既存 `Button` / `UiControls` で可視字形を両軸中央に保つ。本文を縦スクロールし、狭幅では件数を縦積み、折返し後の高さを確保して確認/取消しを画面内に残す。disabledの理由を本文で読めるようにする。長い日本語、大きい件数、標準と拡大、focus/keyboard、raw button迂回を検査する。実画面/DPI、IME・支援技術は別受入である。

## 独立作者への移管

暫定判定は、対応する実経路の正例と証拠不足の負例を同時に置ける単位でのみ移管する。共通assertを弱めて全事例を通さない。以下は行番号の変化を避けて既存のtest名または一意な接頭辞を記す。

| 所在・既存事例 | 移管条件と残すoracle |
| --- | --- |
| `app/qwen_reading_ui.rs` の `c003_shutdown_background_never_becomes_a_runtime_stop_ack`、`c005_failed_send_records_runtime_creation_but_never_a_successful_send` | H-Q。前者は未登録runtime注入なのでUnknown維持。後者は実登録・送信不成立・POST 0を残し、解放threadをラッチして完了前拒否と回収後のruntime終端を分ける。shutdown_background自体をackにしない |
| 同fileの `c003_real_decoder_close_retains_same_load_completion_without_legacy_loss` と `assert_discarded` を使う `d03_replacement_and_other_owner_keep_distinct_real_identities` | H-D。存在しないファイルやRIFFで実未生成が確定し、D終端・採用失効が揃う場合だけdecoder_unknownとowner非Quiescedの暫定期待を移す。旧key/他owner/receiver/初回DTOの検証を保つ |
| `app/backup_ui.rs` の `d04_registered_completion_preserves_legacy_media_runtime_and_decoder_unknown`、`r03_old_media_loss_and_decoder_unknown_survive_recorder_completion` | H-D。通常の未生成確定例とは別に、decoderの未証明を実際に注入したfixtureでUnknownを維持する。旧media loss、未登録RuntimeCreated、別の録音終了で解消しない検証は維持する |
| `app.rs::c0_app_lifetime_tests` の `initial` を使う `c005_real_storage_constructor_success_failure_and_loader_paths_initialize_evidence`、`c005_early_trial_constructor_initializes_its_own_qwen_scope` | H-A。空の実hostならruntime Ready、別scope、epoch初期値、NeverStartedを検証する。open/load失敗時のfatalと保存側拒否を独立に確認する |
| 同moduleの `c003_update_cycle_collects_but_read_only_observation_does_not`、`c005_p2_bound_owner_frame_and_close_do_not_invent_coverage_loss` | H-A。空ownerは回収前Blocked、回収後Readyとする。反復観測で回収せず、frameの回収でだけepochが進む |
| 同moduleの `c004_observation_preserves_disk_ledger_unsaved_bytes_drafts_and_positive_busy_reasons`、`app/backup_ui.rs` の `r03_wordapp_observation_preserves_drafts_ink_storage_and_recorder` | H-A。実worker喪失なしならBlockedと個別理由を検証する。別途busyと本物のUnknownを併発させ両理由を確認する。保存tree、録音呼出し数、筆跡、draftの不変を残す |
| `app.rs::c0_app_lifetime_tests` の `c003_viewport_on_exit_and_direct_none_keep_owner_evidence_after_dialog_lifetime`、`c005_unbound_live_dialog_is_unknown_without_silently_registering_it`、未bindのP2群 | 初回raw_audioありで明示処置なし、未bind、遷移lossはUnknown維持。告知付き明示Closeの正常例を別に作る |
| `app/backup_ui.rs::tests` の `feedback_ui_palette_blocks_media_restore_confirmation_and_pending_restore_blocks_editor`、`backup_confirmation_cancel_restore_restart_and_corruption_preserve_boundaries` | 第2段階。直接Prepared代入を実予約へ移す。配色中は予約拒否、予約中は配色開始拒否。未保存設定minutes=23のまま成功した旧経路を、拒否とdraft保持→利用者の既存取消し/保存→新予約で成功に分ける。Progress内の未保存会話と設定11の退避、復元後7、媒体、再起動、破損拒否を残す。通常版はv2出力、v1/v2両previewと適用、v1既存履歴保持、v2全版unionを確認する |
| `app.rs` の `et04_backup_confirmation_cancel_and_approved_restore_keep_history_none`、`src/backup/restore_prepare.rs` の `pv16_early_preview_refuses_before_capacity_observer_and_releases_guard` | early-trialの実予約でv1出力・履歴なしv1確認/取消し/正常復元・録音0を確認する。履歴付き入力と履歴なしを含む全v2の拒否、ledger・メモリ不変、writer 0を独立検証する。pv16は両形式とも容量照会0、observer 0、guard再取得を維持する |

全体試験は実constructorから開始し、一つずつ実ownerを置く負例、同数別owner・開始終了ABA・overflow・別scope・未接続、予約中のtick抑止、最後の再観測直前の変更と確認重複を含める。合成fixtureと同期ラッチを用い、実学習データ、実送信、物理デバイスを使わない。通常/early-trial、qwen-audioの該当試験、独立Pre/Postと全体gateは計画どおりである。本書の証拠は静的照合だけであり、実機解放、実装と試験の成否は未検証である。
