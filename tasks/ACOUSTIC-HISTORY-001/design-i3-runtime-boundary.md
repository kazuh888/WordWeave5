# I3-C0：復元前の実行状態とowner寿命

2026-12-14。HEAD `8eed72b6e429420cc8aaa2f64615711c09296186`、designer指定 `gpt-6-astra/high`。入力計画 [save-resume-plan.md](save-resume-plan.md) 末尾I3-C0のSHA-256 `D8B6BF8229C577A83C9E8B6FF38FCFF197934FB81D924CF4AE2DB3CA9337A909` を照合した。入力は同節、[design-i3](design-i3.md) §6–8、[design](design.md) §6、[P-V/A](design-i3-restore-preview.md)、指定された現controllerの必要部分だけである。API/interface Skillを適用し、本書だけを所有する。画面描画は非該当であり、UI接続・新取消し・破棄・解析/送信・I6本体を設計範囲へ加えない。

**現在の判定：§7のC0-Oは4file所有が確定し、観測・Qwen owner追跡の限定Preへ進める。host全体のReadyは未成立である。** 初稿§5で返した不足のうちhost保持fieldの所有だけを解消し、媒体worker等の停止ackと全coverageは後続へ残す。C0-O本体はP完了/限定Pre待ち、C接続も未開始である。Unknownを常に返すstubをC0-O完成とは扱わない。

## 1. 現物で観測できる範囲

| owner / 現物 | 観測できること | 証明できないこと |
| --- | --- | --- |
| ReadingController / qwen_reading.rs | owner/generation/serial/phase、worker有無・handle.is_finished、保持reapersの各is_finished、audio/prepared/result/settings draftの有無 | phaseだけによるtask停止、remote送信取消し、永続Trial/Run採用 |
| 同controllerのpoll | 完了通知を受信し世代/tokenを照合してresult/errorを採用、handleをreapersへ移す。次pollでfinished reapersを除く | 観測関数がpollを呼んでよいこと。receiver.try_recvは消費でありread-onlyではない |
| 同controllerのclose/Drop | generation更新、cancel/abort要求、reapers保持、phase=Closed。Dropはreapersにもabortする | abortの完了、drop後の全taskの終了。Closed/worker=Noneは停止証拠ではない |
| QwenDialog / qwen_reading_ui.rs | recorder/audio_job/speaker/runtimeのowner有無、raw_audio/sent_preview等、借用controller | take/drop後の媒体worker停止、shutdown_background後のruntime終了 |
| 同dialogのcloseとwindow | audio_job=None、recorder.take().cancel、speaker.take().stop、runtime.take().shutdown_background。renderの返値後にWordApp.qwen_dialog=None | Noneが「未起動」か「閉じて未停止」か。stop_playbackのErrでもspeaker ownerは既に外れている |
| backup_ui/settings_ui | 現確認はcolor_editorだけを再確認。settingsのidleはsession/pending/recorderだけ | Qwen/復号/再生/未保存ink/遅延完了を含むhost全体のidle |

`finish_egress_test` の同期runtime dropはtest専用であり、通常closeのshutdown_backgroundに停止証拠を与えない。`original_audio_playing` のplaying=falseはloadingを除外した表示値であり、停止ackではない。`render` は録音finish、poll、prepareを起動するため観測APIとして呼ばない。

## 2. 状態を四軸に分ける

1. **local activity**：観測済みIdle、Busy、FinishedAwaitingAdoption、StopUnconfirmed、Unknown。is_finishedはその保持handleのローカルtask完了証拠であり、別worker/外部providerの停止証拠ではない。
2. **adoption**：旧generationの結果を今後採用できるか。workerのreceiverを保持する間は、handleがfinishedでも未受信結果をpollで採用し得る。世代不一致/token取消し/owner破棄は採用経路の失効であって、実行終了とは別である。
3. **unsaved content**：Progress内のdraft、現controller/dialogの揮発原音・結果・確認内容、その他未確認内容を区別する。P-Aが退避するのはcurrent Progressの非履歴値＋最新rootであり、raw_audio/result/設定editor draft/未登録inkまで保存する契約ではない。
4. **coverage/owner lifetime**：必要なownerが現在も追跡されるか、未起動の証拠があるか、終了まで追跡して回収済みか、ownerを失ってUnknownか。task数0とcoverage欠損を混ぜない。

復元用snapshotは表示・再確認用の値であり、所有権/送信同意/停止token/書込権限ではない。Known BusyとUnknownが同時にあれば理由を両方保持する。集約decisionはUnknownが一つでもUnknown、全coverage既知でBusy/未採用/停止未確認/退避対象外の揮発内容があればBlocked、全対象の停止と保全範囲が証明された場合だけReadyである。ReadyもPのseal/CAS、利用者確認、適用直前再観測を省略できない。

## 3. 限定APIと状態写像

libのqwen_reading.rsとbinのappは別crateであるため、controllerの観測値/メソッドだけはpubを要する。private fields＋読取getter、Clone可能な値、Deserialize/constructorなしとし、任意のReady値を作るpublic口を追加しない。byte本文・秘密キー・未検証応答をDTOへ複製しない。

```rust
// qwen_reading.rs。既存controllerを借用するだけ。
pub struct ReadingRuntimeSnapshot { /* 下記の観測値、field private */ }
impl ReadingController {
    pub fn runtime_snapshot(&self) -> ReadingRuntimeSnapshot;
}
// app/qwen_reading_ui.rs。render/poll/stopを呼ばない。
pub(super) struct QwenRuntimeSnapshot { /* controller値＋UI owner/揮発範囲 */ }
impl QwenDialog {
    pub(super) fn restore_runtime_snapshot(&self) -> QwenRuntimeSnapshot;
}
// app/backup_ui.rs。現物coverage不足も値で返す。適用操作は持たない。
pub(super) enum RestoreRuntimeDecision { Ready, Blocked, Unknown }
pub(super) struct RestoreRuntimeSnapshot { /* stamp、各軸、理由、coverage */ }
impl WordApp {
    pub(super) fn observe_restore_runtime(&self) -> RestoreRuntimeSnapshot;
}
```

ReadingRuntimeSnapshotのgetterは `owner() -> u64`、`generation() -> u64`、`serial() -> u64`、`phase() -> ReadingPhase`、`worker_present() -> bool`、`worker_finished() -> Option<bool>`、`reaper_count() -> usize`、`unfinished_reapers() -> usize`、`has_audio()/has_prepared()/has_result()/has_settings_draft() -> bool` とする。worker_finishedのNoneはこのownerにworkerが保持されていない意味だけである。各handle.is_finishedを一回ずつ読み、受信・retain・join・abortは行わない。taskは観測中にも進むため、取得値を過去時点の保守的な観測として扱う。既存SendDispositionは必要なら別の既存表示値を参照し、restore Readyの条件にせず、MayHaveBeenSentを停止後にNotSentへ書き換えない。

| controllerの実値 | local/adoptionへの写像 |
| --- | --- |
| workerあり、is_finished=false | Busy。generation/tokenが無効でもStopUnconfirmedでありIdleにはしない |
| workerあり、is_finished=true | FinishedAwaitingAdoption。観測中はreceiverへ触らず通常pollに採用/失効判断を残す |
| workerなし、unfinished reaper>0 | StopUnconfirmed。phase=Cancelled/Closedでも同じ |
| workerなし、全保持reaper finished | このcontrollerのローカルtaskはIdle。audio/result等が残ればunsavedは別にBlocked |
| phase=Runningなのにworkerなし等、保持構造とphaseの不整合 | Unknown。正常状態へ補正しない |
| controllerそのものを失った | 上表は適用不能。owner台帳の終了証拠がなければUnknown |

QwenRuntimeSnapshotはcontroller値に、recorder/audio_job/speaker/runtimeの「保持あり/なし」とraw_audio/sent_previewの有無を加える。Some recorder/audio_jobは少なくともBusy、Some speakerは停止ack未観測としてUnknown、runtime SomeだけではBusyとも停止済みとも断定しない。`Speaker::snapshot` は現呼出しが&mutであるため、指定入力だけから非破壊getterと認定しない。Noneは現在のfield不在として返し、過去ownerの停止済みへ投影しない。

hostの最低観測項目はpending、batch_running、session、recorder、Qwen、pending_import/pending_restore、未保存chat audio、annotation、media/file preview、settings/color editorである。指定入力で正に確認できる「あり」はBusy/揮発内容として理由にできる。一方、false/Noneから全ownerの停止を証明できない項目はcoverage Unknownとする。`annotation.frozen()`/textだけでink点列なしを推定しない。`qwen_dialog=None`も台帳なしではUnknownである。Progress内draftはP-A保全対象として別表示し、未保存という理由だけで自動消去/自動保存へ進まない。

## 4. close・遅延結果・再確認

現在の同controller内ではowner/generation/PreparedIdとtokenによる遅延結果拒否がある。`stop_worker`はreceiverを捨てるため旧workerの送信先が現UIに再接続されるわけではない。ただしローカルtaskやproviderが終了したとは限らない。closeでaudio/resultが消えた後の「空」を、保存済み/保全済みの証拠として記録しない。観測関数はclose前の内容を維持し、close/clear/stop/cancel/abort/cleanup warningのtakeを一切呼ばない。

後続Cは確認前と適用直前に新snapshotを取得する。全coverageが既知で同じowner集合・各世代・phase・未採用状態・保全範囲、かつ§5のlifetime epochが一致する場合に限り、Pのpreview再照合へ進める。Unknown/Blocked/世代変化は新apply0である。snapshot内の個数一致だけでは、処理が一度開始/終了したABAや別の未保存audioへの差替えを検出できないため、epoch未導入を0固定値で代用しない。

最後の再観測から同期P-A呼出しまでにpoll/render/dispatch・新job開始を挟まない。処理中/未回収ownerを残したまま新しいrestore用自動取消しを行わない。P-A開始後の新しい取消し操作も追加しない。現在のUI close挙動自体を本C0で変更するかどうかは、owner保持の別設計/所有確定後に判断する。

## 5. 初稿で返した不足と後続境界

**C0の3file案だけではowner喪失を解消できない。** getterを追加しても、QwenDialog破棄後に読む対象がない。qwen_dialog=Noneを未知にすることで誤許可は防げるが、通常idleのhost Readyを成立させたことにはならない。

| 不足 | plannerへ返す限定要求 |
| --- | --- |
| hostが閉じたQwen/媒体ownerの未停止を記憶できない | 初稿ではapp.rsが入力外/未読であった。§7のC0-OでWordApp保持field/全初期化を照合し、4file内の型・Qwen登録/引退接合を確定する。媒体ackまで解消した意味ではない |
| 開始→完了→owner破棄を個数比較で見逃す | 同evidenceにchecked単調epochとowner別状態を保持する。更新は実際のowner開始/採用/明示終了等の既存transition側、観測は読取だけ。overflow/未知の登録漏れはUnknown。Readyへ戻す手動reset/期限切れ/close回数によるclearは禁止 |
| shutdown_background後にtask/runtimeを追えない | runtime/workerを終了証拠が得られるまでhost寿命のretired ownerへ保持するか、終了ackを別ownerへ渡す設計が必要。closeが終わったというboolやDrop呼出しをackにしない。元controllerをただretainしてもaudio_job/speakerが既に外れるため、それだけでは不足 |
| AudioLoadJob/Recorder/Speakerの停止・失敗後のownerが不明 | qwen_audio::AudioLoadJobとcrate::mediaの実API/Drop/stop/cleanup寿命の限定調査・必要なack接合を別依頼する。指定入力外のため定義file/所有数/stopの同期保証は未確定。存在しないis_idle/await_stoppedを発明しない |
| pending/batch/session/ink等の全ownerと採用先が未確定 | app.rsの既存field型と、その実ownerの完了/破棄経路を限定照合してからcoverageを閉じる。UI boolだけでDetached=0を確定しない。新しい保存・破棄操作が必要なら外部仕様へ戻す |

RestoreRuntimeEvidenceの最低状態はNeverStarted（全開始点を覆った証拠あり）、Live、Retiring（owner/終了証拠を保持）、Quiesced（停止＋採用経路失効を照合）、Unknownである。失われたownerを後からNeverStartedへ戻さない。初稿時の所有不足に対するC0-Oだけの確定は§7であり、全worker改修や媒体固有ackは含まない。

## 6. I6との境界と独立受入

現ReadingControllerは保存済みTrial/Runのcontrollerではない。将来I6は同じhost境界へ、保存済み `(TrialId, RunId, input hash, generation, Active)`、未保存report、取消要求/実停止ack、遅延結果の採用失効を実観測として渡す。現owner/generationだけをこの五要素へ読み替えない。I6未導入は「現hostの対象集合に未搭載」という明示coverageであり、fake I6 backendのReadyではない。I6搭載後に接合が欠ければUnknownとなる。I3/I5/C1前にI6本体を前倒ししない。

| ID / 受入 | 独立oracle / 証拠 |
| --- | --- |
| C0-01 / AC09・15 | mock task開始、cancel/abort直後、保持handle未完、実is_finished後、finishedだがworker receiver保持を分離する。Cancelled/ClosedだけではIdleにならない。controller専用lib case |
| C0-02 / AC16 | audio/result/prepared/raw_audioがある観測前後でbytes・世代・phase・handle列不変。receiver消費0、cancel/clear/save/engine/transport/cleanup0。繰返しsnapshotも非破壊 |
| C0-03 / AC09・16 | close→qwen_dialog None、audio_job drop、speaker.stop Err、shutdown_backgroundでowner証拠が失われたcaseはUnknown。正常closeと実停止ackを別caseにする。host専用bin case |
| C0-04 / AC16 | pending/batch/session/recording、Progress内日本語draft、揮発音声/result/ink、settings draftを分離。未観測fieldを空と扱わず、ledger/未保存bytes不変 |
| C0-05 / AC15・16 | 同個数でowner変更、世代変更、開始終了ABA、epoch overflow、I6搭載だが未接続を拒否。明示的に全coverageが揃った通常idleだけReady。現3fileだけのmock Readyをhost統合合格にしない |

作者は追加所有/署名確定と限定Pre、P-M/I/H/V/A全Post後に既定lib/bin専用cfg(test)の実在名・非0件を固定する。mock停止は物理microphone/player/remote送信の停止実証ではない。既存controller/close動作の回帰を維持し、Ready未成立をC0/C/I3完了へ読み替えない。本書の確認は参照・現物の静的照合のみで、コード/試験/build/実送信・git書込は行っていない。usage開始終了counter、週枠、実行model/effort metadataは未取得である。

## 7. C0-O限定確定：4fileでの観測と寿命追跡

2026-12-14。計画追補SHA-256 `FB165F9AC1AB2F7152F565FEF705096962293AE4251845E45FDC65CA75F9A5C3` を照合した。所有はqwen_reading.rs、app/qwen_reading_ui.rs、app/backup_ui.rs、app.rsのみ。parent/scoutのAudioLoadJob Drop=cancel/別機会join、Recorder cancel=drop、Speaker Stop失敗可/Drop停止未確認の証拠を受領し、同調査は再実施しない。以下がC0-Oの限定Pre対象であり、§5の媒体/他ownerの未決を解決した扱いにはしない。

### 7.1 初期化と保持主体

app.rsの `new` / `new_with_storage` / early-trial側constructorは `new_with_storage_and_loader` の単一Self構築へ集約され、現在はqwen_dialog=Noneである。ここで `restore_runtime_evidence: Rc<backup_ui::RestoreRuntimeEvidence>` を一度生成する。新規WordAppのこの経路でのみ、**音声評価dialog由来のQwen owner領域**をNeverStartedとする。既存Speaker、Codex/session/batch、設定用Qwen controller、媒体全体は初期状態から別coverage Unknownであり、同時に0へ初期化しない。

QwenDialogに同Rcの任意保持、引退記録済みflag、初回引退観測の `Option<QwenRetirementObservation>` を追加する。既存new署名は維持し、productionの `open_qwen_reading` はnew成功後・WordAppへ代入する前に下記bindを呼ぶ。newは空のcontrollerを作りbegin/cancel_settingsだけを行うため、この時点にworkerが開始されていないことを照合できる。途中まで動いた未登録dialogを後からbindする場合はUnknownとし、NeverStartedからの正常登録に偽装しない。

```rust
// app/qwen_reading_ui.rs。新しい取消し/停止は行わない登録操作。
impl QwenDialog {
    fn bind_runtime_evidence(&mut self,
        evidence: Rc<super::backup_ui::RestoreRuntimeEvidence>);
    fn retirement_observation(&self) -> QwenRetirementObservation;
    fn record_runtime_retirement(&mut self); // close/Dropの共通・一回記録
}
// app内だけの値。各fieldもpub(super)、Clone可能。bytes/秘密/生ownerなし。
pub(super) struct QwenRetirementObservation {
    pub(super) controller: ReadingRuntimeSnapshot,
    pub(super) has_raw_audio: bool,
    pub(super) has_sent_preview: bool,
    pub(super) runtime_present: bool,
    pub(super) recorder_present: bool,
    pub(super) audio_job_present: bool,
    pub(super) speaker_present: bool,
}
// app/backup_ui.rs。field private。共有registryではなくWordAppごとの台帳。
pub(super) struct RestoreRuntimeEvidence { /* §7.3 */ }
impl RestoreRuntimeEvidence {
    pub(super) fn new_qwen_scope() -> Self;
    pub(super) fn register_qwen(&self, snapshot: &ReadingRuntimeSnapshot,
        witness: ReadingRuntimeWitness);
    pub(super) fn note_qwen_transition(&self, owner: u64, event: RuntimeTransition);
    pub(super) fn retire_qwen(&self, observation: &QwenRetirementObservation)
        -> RetirementRecordOutcome;
    pub(super) fn collect_finished(&self);
    pub(super) fn snapshot(&self) -> RuntimeEvidenceSnapshot;
}
pub(super) enum RuntimeTransition {
    ControllerChanged, SendStarted, ResultAdopted, LocalTaskCollected,
    MediaOwnerChanged { kind: MediaOwnerKind, present: bool, lost: bool },
    RuntimeCreated,
}
pub(super) enum MediaOwnerKind { Recorder, AudioLoad, Speaker }
pub(super) enum RetirementRecordOutcome { Recorded, AlreadyRecorded, Lost }
pub(super) struct RuntimeEvidenceSnapshot { /* private: scope/epoch/owner別成分/理由 */ }
```

registryがdialogを保持する循環は作らず、台帳は下記witnessと小さな記録だけを持つ。QwenDialogのclose内で同じ引退helperを呼ぶため、通常Close、GoToSettings、windowのNone化、app.rsのviewport close_requested/on_exit、Drop経由を覆う。app.rsの二つの明示終了経路もこのcloseを維持する。検索で見つかったqwen_settings.rsのdialog.take経路は同dialogのclose/Dropで覆い、当該fileを追加所有しない。debug synthetic/試験から直接挿入された未bind dialogはUnknownとし、旧constructor/testの期待動作を変更しない。

引退helperはcloseの最初、controller.close/stop_media/runtime.takeより前に呼ぶ。初回だけretirement_observationで§3のcontroller状態（owner/generation/serial/phase、worker/reapers、audio/prepared/result/settings draft有無）とdialog側の上記有無を読み、Optionへ保持する。このgetterはpoll/clear/take等を呼ばずbytesを複製しない。ControllerChangedはepoch通知であり、この引退前観測の代用品ではない。retire_qwenはDTOのcontroller.ownerを既存登録と照合し、DTO全体をowner記録へcloneしてからRecordedを返す。runtime_presentは既存shutdown対象の存在、各media_presentはこれから既存closeで外れるownerの存在であり、終了ackではない。既存の媒体喪失理由は合成して保持し、falseで消さない。

台帳は最初のDTOを保持し、同owner・同DTOの再記録だけAlreadyRecordedとする。別DTOでの上書き、未登録/owner不一致、借用不能、epoch overflowはLostとし、既存記録を保持してsticky coverage-lossを台帳の借用保護外のCell等へ必ず記録する。引退記録済みflagを立てるのはRecorded/AlreadyRecordedだけである。Lost後もdialogの初回DTOは捨てず、後のclose/Dropが再記録できる場合はその同じDTOだけを使う。再記録成功でもcoverage-lossは解除しない。未bindは正常記録扱いにしない。二回目のclose後の空内容やDrop後のgenerationで初回DTOを更新せず、採用失効/最終generationは§7.2の別成分に記録する。引退記録だけでは採用失効済みにせず、controller Dropのwitness証拠を待つ。既存closeの順序・回数は変えない。

### 7.2 読取専用witnessによるtask移管

lib/binを越える追加APIはopaqueな読取口だけとする。hostから任意task/Readyを登録する公開mutatorは設けない。

```rust
// qwen_reading.rs。全field private、Deserialize/公開constructorなし。
pub struct ReadingRuntimeWitness { /* Arc<private retirement evidence> */ }
pub struct ReadingRetirementSnapshot { /* owner/generation/state */ }
pub enum ReadingRetirementState { OwnerAlive, TasksPending, TasksFinished, Unknown }
impl ReadingController {
    pub fn runtime_witness(&self) -> ReadingRuntimeWitness;
}
impl ReadingRuntimeWitness {
    pub fn snapshot(&self) -> ReadingRetirementSnapshot;
}
impl ReadingRetirementSnapshot {
    pub fn owner(&self) -> u64;
    pub fn generation(&self) -> u64;
    pub fn state(&self) -> ReadingRetirementState;
}
```

controller生成時に内部retirement evidenceを作り、register時にhostへArcを共有する。**controllerが生存中はworker/reapersの既存所有を変えず**、現runtime_snapshotで観測する。controller Dropは既存close/abortを先に行い、receiver消失・採用経路失効を確定した後に、残るreapersの実JoinHandle列をprivate evidenceへmoveする。controller内reapersが空になっただけを証拠にせず、移管先で同じhandleを保持する。task/TransportへこのArcを渡さないため、循環によって完了が妨げられない。audio/response/credentialを別途コピーしない。

witnessのsnapshotはOwnerAliveまたは移管済みhandleのis_finishedを読むだけで、join/retain/受信/abortはしない。移管が未完/失敗、毒化、競合して読めない場合はUnknownであり空列を成功にしない。短い内部同期の取得失敗でcloseを待機させず、保持不能はsticky evidence-lostとして残す。このloss flagはhandle列を守るlockの外のAtomicBool等に置き、lock取得失敗時にも記録できるようにする。未登録利用者では従来どおりclose/abort後にownerが終わり、C0が新たな終了待ちを導入しない。

WordAppの既存update_ui開始点でcollect_finishedを一度呼ぶ。これは**遷移側**でありobserve_restore_runtimeから呼ばない。retire済みownerについてTasksFinishedかつ同ownerの採用失効済みという証拠を得た場合だけtask成分をQuiescedへ移し、epochを進め、完了済みwitnessを解放できる。Drop内closeでさらに進んだ最終generationを同ownerの終了証拠として採用し、古いgenerationのstampは再利用しない。OwnerAlive/TasksPendingは保持し、他ownerの状態を同時に解消しない。on_exitでは既存close後に非待機の回収を一度行えるが、未完了を待たずUnknown/Retiringのまま終了する。

**runtimeの寿命は別成分である。** QwenDialogはclose入口のDTOでruntime有無をretire_qwenへ渡し、従来のshutdown_backgroundを実行する。C0-Oにはそのruntime全体の終了ackがないためShutdownUnobservedをsticky Unknownにする。全Qwen taskがfinishedでもこのUnknownを消さない。runtimeを一度も作っていないownerで、全task終了/採用失効が確認できればQwen task領域だけQuiescedにできる。runtime保持への変更やUI待機は本単位へ追加しない。

### 7.3 epoch・Unknownの更新規則

台帳はprivateなowner別記録、checked u64 epoch、sticky coverage-loss、WordAppごとのopaque scope identityを持つ。scope identityは `Rc<()>` 等の一回生成値をpointer identityで照合し、snapshotに値としてコピー可能なReady tokenを発行しない。snapshotはepoch/owner状態/理由だけを複製する。内部借用取得不能時はUnknownを返し、変更記録を落とした場合はsticky coverage-lossを残す。observer内で台帳を修復しない。

owner別成分はlifecycle（NeverStarted/Live/Retiring/Quiesced/Unknown）、task証拠、採用失効、runtime生成/終了未観測、媒体kind別の現在保持/喪失理由、引退前の揮発内容有無である。taskのQuiescedをowner全成分のQuiescedへ昇格しない。台帳はbytesや生の媒体ownerを複製せず、現dialogの§3 snapshotと一致するownerをread-onlyで照合する。未bindの現dialog、台帳にない現owner、二重登録、別scopeへの再bindはcoverage Unknownである。正常bindはproduction factory直後の初期generation/serial・空worker/reapers/揮発内容を満たす一回だけであり、公開の既存newで自由に作った値を停止証拠へ変換する口ではない。

epochはregister成功、次表の実遷移、初回retire、task終了証拠の初回採用ごとにchecked_addする。同内容の再表示、snapshot、単なるis_finished読取、重複closeの再記録では進めない。overflow/登録漏れ/owner不一致/移管不能はUnknownを保持し、飽和値を正常なstampとして再利用しない。読取競合だけの一時Unknownは後の実読取で再観測できるが、失われたtransition・runtime終了未観測・媒体owner喪失のUnknownはfresh snapshotだけでは解消しない。

| 既存遷移点（qwen_reading_ui.rs内） | 記録する変化 |
| --- | --- |
| select_audio/accept_recording/poll_audio、clear_audio、prepare、settings/target変更、restart | source/確認/世代/揮発内容の変化をControllerChanged。prepareが新PreparedIdを作った場合だけ進める |
| human_send成功 | SendStarted。runtime新設成功は別のRuntimeCreated。失敗を送信成功へ記録しない |
| 通常controller.pollの前後 | 実result/error採用はResultAdopted、reaper除去はLocalTaskCollected。観測getter内でpollしない |
| recorder/audio_job/speakerの開始、take/drop、失敗後None化 | MediaOwnerChangedとowner存在/喪失理由を記録する。media ackは作らず、喪失後は当該成分Unknown |
| close/Drop、check_targetの失効 | close入口でclear前の揮発範囲とowner情報を捕捉して初回retireを記録する。既存cancel/abort/clearの実行を終了ackへ読み替えず、失われた内容を保存済みとは記録しない |

hostから見えない開始終了ABAを逃さないため、上表の各実遷移を発生位置で記録し、次frameの個数差分だけに依存しない。controllerのgeneration/serial/phase/worker/reapersの前後観測は遷移の確認に使えるが、単なるAudioLoadJobのNone→Some→None等をまとめて一回の未変化と扱わない。既存generationの上限到達も正常な再確認stampに使わない。返すstampはscope/epoch/登録owner集合と§3の観測値であり、後続Cの二時点比較用に限る。

### 7.4 Oで閉じる試験と後続へ残す試験

次のfilterは**追加予定名**であり、作成後に既存lib/bin targetの `-- --list` で実在・非0件を固定する。いま存在/実行済みとは扱わない。作者は各file末尾の専用cfg(test)を逐次所有し、既存qwen_reading_tests.rs/harnessを変更しない。

| 既定ID / O受入 | 実入口・予定filter |
| --- | --- |
| C0-01/02 | lib runtime_snapshotの非破壊、worker finishedと未採用、cancel/close直後未完、Drop後に同実handleがwitnessへ移りTasksPending→TasksFinishedになること。`cargo test --locked --lib qwen_reading::c0_runtime_observation_tests` |
| C0-02/03 | 通常close/GoToSettings/Drop、音声なし・runtimeなしの正常引退、runtimeありshutdown後Unknown、media owner喪失Unknown、二重closeの記録重複なし。下記引退DTOの非破壊/内容区別/初回保持を確認し既存Qwen操作は維持。`cargo test --locked --bin wordweave5 app::qwen_reading_ui::c0_qwen_owner_tests` |
| C0-04/05 | 台帳scope/epoch、別owner・同個数ABA、登録漏れ/overflow/保持不能、一時読取不能とsticky Unknown、collectorとsnapshotの責務分離。引退DTOの記録成否/冪等/上書き拒否を確認。`cargo test --locked --bin wordweave5 app::backup_ui::c0_evidence_tests` |
| C0-03/05 | 全constructor経路のQwen領域NeverStarted、viewport/on_exit/None後も台帳が存続、未登録dialogをUnknown、既存更新周期の回収。`cargo test --locked --bin wordweave5 app::c0_app_lifetime_tests` |

引退DTOの独立oracleは、内容なし／未保存音声あり（controller.audioとdialog.raw_audio）／結果あり（controller.resultとdialog.sent_preview）のfixtureを分ける。getter前後で各fixtureのbytes・phase・generation・handle列・台帳epoch不変を確認し、DTOには有無だけが入ることを照合する。その後close→二回目close→Dropを実行し、controller/dialogの内容が既存動作で消えても、台帳の初回DTOは三caseを区別し、初回generation/有無が上書きされないことを確認する。raw_audioだけ・sent_previewだけの有無も個別に照合し、controller側flagから推測させない。台帳借用不能をprivate試験で作り、初回flag=false・DTO保持・sticky Unknown、借用解除後の同DTO再記録、flag=trueでもUnknown維持を確認する。直接の同DTO再記録はAlreadyRecordedでepoch不変、異なるDTOはLostで元DTO不変をoracleとする。

終了境界は制御可能なmock task/channelで固定し、sleep競合でis_finishedを期待しない。observer試験前後のbytes/世代/台帳epochはworkerをlatchで止めて比較し、自律task完了と観測の副作用を混同しない。TasksFinishedだけでremote停止を主張しない。正常idleの正例は「初期化から追跡したQwen未起動領域」と「runtime未作成で実task回収済みの当該領域」であり、host全Readyの正例ではない。

C0-03の物理媒体停止ack、C0-04のink/他owner全coverage、C0-05の全host ReadyとI6実接合は後続に残す。src/app.rsでspeaker/ink等のfield存在は確認したが、その実owner/停止APIを今回改修しない。C0-O限定PreとP-M/I/H/V/A全Post・所有返却後に作者→最小API→行動RED→本体→独立runner/Postへ進む。C0-OのPostをC0/C/I3完了へ読み替えず、既存モデル・全gateは維持する。本更新は設計/静的照合のみで、実装・試験実行・委譲・git書込は行っていない。

## 8. C0-D限定追補：AudioLoadJobのローカル終了証拠

2026-12-15。対象HEAD `d4d968a9a319985be475125051a4f70866df77c2`。入力計画末尾I3-C0-Dの読取時SHA-256は `94C0A1FE869DB97BB63F29ADD27381C1E7A2940171687FD8800AA3EAFCA7F4CC`。designer割当は `gpt-6-astra/high`、API/interface Skill適用、実行metadataは未取得である。親からC0-O独立Post完了を受領した。旧節の着手前記録は履歴として保持する。本節は承認済みAH-AC09/15/16の内部観測だけを精緻化する。新画面・UI操作・永続化・送信・待機は追加せず、日本語表示、両軸button中央配置、拡大・狭幅の描画変更は非該当である。

**設計判定：本体は指定4fileで成立する。ただし既存C0-O試験1件の期待移譲が必要であり、§8.7の作者所有補足をplannerが確定するまで本体dispatch不可である。** 本節は設計提案であり、実装・停止・試験成功を証明したものではない。

### 8.1 実装根拠と停止保証の上限

| 現物 | 確認した根拠とDへの制約 |
| --- | --- |
| `tools/qwen-audio/src/audio_jobs.rs` の `start_with` / `try_take` / `Drop` / `shutdown` | registryが `(CancellationToken, JoinHandle<()>)` を所有する。次startでfinished handleをjoin、shutdownでcancel後にlock外joinする。jobはreceiverとcancelだけを持つ。送信の後にthreadが終了するため、try_take成功、Disconnected、cancel、job Dropは終了証拠にならない |
| `src/app/qwen_reading_ui.rs` の `select_audio` / `poll_audio` / `stop_media` / `close` / `Drop` | startはselect_audioの1箇所。None選択は即return。置換・poll・stop_mediaがjob=Noneとし、close/GoToSettings/check_target/Dropは既存close/stop_mediaへ集約される。pollはjobを外した後、phase・controllerの成否により採用を決める |
| `src/app/backup_ui.rs` の `retire_qwen` / `collect_finished` | 現状はAudioLoad有無をsticky media lossへ畳む。controller witnessの回収集合と履歴は別である。Dもこの構造を再利用し、controller終了だけからload終了を推定しない |
| `src/app.rs` の既存 `collect_finished` 呼出し | updateと終了時の既存呼出しを再利用できる。Dの編集所有にapp.rsは不要である |
| `audio.rs::read_audio` / `AudioInput::decode` | read_audioは同期read中の前後で取消しを照合する。RIFFはparseへ直接進む。他形式はbackendを呼ぶ。取消要求は進行中のOS readの物理中断を保証しない |
| `audio_backend.rs::supervise` / `stop_child` / `finish_cleanup` | 通常経路はchild.waitとscoped pipe workerのjoin、3GPではtemp closeを行う。一方kill失敗は無視、wait失敗はエラー化、stop_childはkill/wait双方の失敗を捨てる。panicでChildの明示kill/waitを必ず行うguardはない。temp cleanupも失敗し得る |

したがってDのFinishedは**同じload threadのローカル終了**だけを表す。scoped pipe threadはscopeから戻れば終了するが、child停止・temp削除成功を全正常/エラー/取消し/panicで証明するper-load情報は返らない。既存の「load returns only after cleanup」コメントやglobal cleanup-warningの有無を個別ackにしない。Dでは全開始loadについて別の `decoder_stop_unobserved` 理由を保持する。WAV／存在しないpathの試験も、公開証拠にbackend到達情報がない以上、この理由を解除しない。過度な停止主張を避けるための保守的範囲であり、decoder改修・追加保証は後続単位である。録音・再生・Tokio runtime・remote停止もDのFinishedからは導かない。

### 8.2 qwen-audioの追加読取契約

以下は採用する署名である。全structのfieldはprivate、constructor/Deserialize/任意終了値を設定するAPIは公開しない。`lib.rs` はこれらのre-exportだけを追加する。既存start/try_take/cancel/shutdown署名とエラー対応は維持する。

```rust
// tools/qwen-audio/src/audio_jobs.rs
pub struct AudioLoadIdentity { /* Arc<()>; Clone, Eq, Hash */ }
pub struct AudioLoadWitness { /* Clone; Arc<private evidence> */ }
pub struct AudioLoadSnapshot { /* Clone; private fields */ }
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AudioLoadThreadState { Running, Finished, Unknown }
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AudioLoadReceiverState { Open, Consumed, Dropped }
impl AudioLoadJob {
    pub fn runtime_witness(&self) -> AudioLoadWitness;
}
impl AudioLoadWitness {
    pub fn identity(&self) -> AudioLoadIdentity;
    pub fn snapshot(&self) -> AudioLoadSnapshot;
}
impl AudioLoadSnapshot {
    pub fn thread_state(&self) -> AudioLoadThreadState;
    pub fn receiver_state(&self) -> AudioLoadReceiverState;
    pub fn cancel_requested(&self) -> bool;
}
```

identityはload生成時に一度だけ割り当てたArcのallocation同一性で比較し、Hashも同じpointer identityを使う（`Arc<()>` のallocationは参照countを持つ）。cloneは同一load、別startは別loadである。参照を保持する限りallocationは再利用されず、path・thread ID・個数・時刻・controller generationをload IDに代用しない。raw pointerの数値公開、永続化、global連番は不要である。hostの履歴はidentityを保持し、過去loadとのABAを防ぐ。

既存registryのtuple形とprivate `start_with` は維持し、tuple第2要素をprivate `TrackedWorker` にする。これは既存呼出しと同形の `is_finished(&self) -> bool` / `join(self) -> std::thread::Result<()>` を持ち、**同じ実JoinHandle**を共有evidence内の `Mutex<HandleState>` へ保持する。job/witnessはこのevidenceへのArcだけを持つ。worker closureにはこのArcを渡さず、既存cancel cloneとsenderだけを渡す。新thread、常駐reaper、registry検索APIは追加しない。

`HandleState` は `Held(JoinHandle<()>)`、`Joining { already_finished: bool }`、`Joined` である。read-only snapshotはtry_lockしてHeldのis_finishedを読み、Joiningは回収前に実is_finishedを確認済みならFinished、それ以外はRunning、JoinedはFinishedを返す。joinは実handleをtakeしてJoiningを記録し、guardを外して既存の位置でjoinし、**joinがOkでもpanicのErrでも返った後**にJoinedを記録する。worker内の末尾flagやDrop guardをFinishedへ使わない。従来の次start回収／shutdown／private testの直接joinをこのwrapperへ集約するため、registryから除去された後もwitnessはJoinedを読める。witness読取はjoinもregistry lockも取得せず、UIを待機させない。

短いlockの競合は一時Unknown、毒化・handle移管/公開の不整合はlock外のAtomicBoolによるsticky evidence lossとする。観測はpoisonをUnknownとして返すだけで修復/flag更新をせず、移管・回収側がlossを記録する。既存join/cancelを省略する理由にせず、cleanup側はpoisonからhandleを回収して従来のjoinを行いながら、証拠はUnknownを保持する。join中に状態を公開できなかった場合も空状態をFinishedにしない。collectorが終端を確定した後は歴史値を保持できるが、sticky lossを消すAPIはない。

receiver状態は実所有遷移からだけ更新する。`try_take` がSomeを返すときConsumed、未消費receiverをDropしたときDropped、EmptyではOpenを保つ。Consumedの後のjob DropでDroppedへ上書きしない。cancel_requestedは既存tokenのis_cancelledを読む。成功をtry_takeしたjobのDropも既存どおりcancelを発行するため、trueを「結果は不採用」「取消しで停止した」という意味にしない。複数fieldは同時刻のtransaction snapshotではないが、receiver終端とthread Finishedは単調であり、両者の古い組合せは保守的な未完となる。実jobの唯一のreceiverは引き続きjobにあり、witnessは音声bytes・結果・receiverを所有/消費しない。

`start_with` の通常Err出口はregistry.closedによるspawn前拒否とBuilder.spawnの失敗だけである。この契約を明記し、spawn成功後に証拠登録失敗を理由とするErr出口を新設しない。hostはこの限定契約によってのみ「このstartではworker未生成」と記録できる。未知のErr一般を未起動と推定しない。後にspawn後Errが必要になれば本契約を再設計する。panic/プロセス異常終了は通常Err契約外である。

### 8.3 hostの型・所有・照合

`backup_ui.rs` の既存台帳へload別記録を追加する。新しいhost全体registryやWordApp fieldは作らない。履歴mapのkeyはopaque identity、valueはQwen owner、開始generation（履歴）、採用状態、最後にcollectorが確定したthread状態とする。未終了witnessだけを別mapへ保持し、Finishedを初回確定したらそこから除く。既存owner履歴と同じく小さな完了記録は残す。未採用だが終了済みloadはwitnessを毎frame再走査せず、採用イベントで状態を進める。

```rust
// src/app/backup_ui.rs。pub(super)、field private。
pub(super) enum AudioLoadDisposition { Awaiting, Handling, Adopted, Discarded }
impl RestoreRuntimeEvidence {
    pub(super) fn register_audio_load(&self, owner: u64, generation: u64,
        witness: qwen_audio::AudioLoadWitness);
    pub(super) fn note_audio_load(&self, owner: u64,
        id: &qwen_audio::AudioLoadIdentity, next: AudioLoadDisposition);
    pub(super) fn note_audio_start_failed(&self, owner: u64);
    // collect_finished / snapshotは既存署名のまま拡張する。
}
```

registerは登録済み・未引退の同Qwen ownerと未重複identityを要求し、witnessと履歴を同じRefCell借用内で保存する。jobをWordAppへ露出する前の同一UI操作で、witness取得→登録→job保持の順にする。短時間でthreadが先に終了していても正当であり、Runningを登録前提にしない。owner不在、他ownerへの同identity登録、二重登録、引退後start、generation上限、借用不能、epoch overflowはsticky coverage lossである。登録失敗を利用者向け新しい取消し/エラーへ変換せず、従来jobの処理は維持し、観測だけをUnknownにする。既存media_present[AudioLoad]は登録時true、Handlingまたはjob破棄によるDiscarded時falseへ更新し、当該ownerに同時に2個のAwaitingを作らない。古いterminal loadの完了で新loadのpresentをfalseへ変えない。

`QwenRuntimeSnapshot` と初回 `QwenRetirementObservation` には `audio_load_identity: Option<AudioLoadIdentity>` を追加し、現jobのwitnessから読む。既存audio_job_presentは保持し、None/Someとの一致を照合する。これにより引退前に、当該dialogに本当に保持されるjobと台帳のactive loadを照合できる。初回DTOは従来どおり不変であり、終了後にflag/identity/世代を書き換えない。過去DTOに新規完了値を追記しない。

採用状態は `Awaiting -> Handling -> Adopted | Discarded`、または `Awaiting -> Discarded` だけである。Handlingはtry_take後にlocal変数がまだ結果を保持する窓であり、receiver=Consumedだけでは採用失効済みにしない。Adoptedはset_validated_audio成功・raw_audio設定まで完了、Discardedはphase拒否/Err/設定失敗、またはjob破棄によるreceiver失効を確認した既存遷移を意味する。これらは一度のload処理の採用完了であり、保存済み/揮発内容なしを意味しない。terminalの同内容再通知は冪等でepoch不変、逆遷移/別terminalへの変更/owner不一致はUnknownにする。

### 8.4 実遷移への接合とepoch

| 既存の実経路 | Dの記録位置・順序 |
| --- | --- |
| `select_audio(None)`、recorder存在、controller.clear_audio失敗 | 現行returnを維持し、load開始/破棄を記録しない。None選択は全観測値も不変 |
| 選択変更 | 現行controller.clear_audio→raw_audio clearを維持。旧jobのidentity/witnessを確保し、現行job=Noneの直後に旧identityをDiscardedとする。その後stop_playback、label設定、startの順も維持 |
| start成功 | 即witness登録後にself.audio_jobへ保持。新identityだけAwaiting。旧loadの終了待ちは別記録に残る。成功登録でepochを1回進める |
| start Err | 旧load破棄は既に記録済み。上記spawn前失敗契約に基づくnote_audio_start_failedでepochを進め、今回の架空loadは作らない。既存noticeは維持。以前のloss/未完は解除しない |
| `poll_audio` のSome | 当該identityをHandlingにしてから現行job=None。現行phase判定・controllerへの採用を行い、全return経路でAdoptedまたはDiscardedを記録する。既存note_controller_changeも維持。Emptyは変化なし |
| `stop_media`、close、Drop | witnessはstart時から台帳所有である。現jobのidentity取得→現行job=None→Discardedの記録を行う。closeの初回DTO→controller.close→stop_media→raw_audio/sent_preview clear→runtime.shutdown_backgroundという順は変えない。新cancel/join/waitを呼ばない |
| `collect_finished` | 未終了loadのwitnessだけtry読取し、同identityのFinishedを初回採用するときepochを進めて履歴へ固定、未終了集合から除く。終端採用状態なら当該ローカルload成分だけQuiesced。それ以外はFinishedAwaitingAdoption |

各採用状態の実変化もchecked epochを1回進める。read-only snapshot、重複terminal通知、同じFinishedの再表示では進めない。collectorの借用不能はwitnessを残して次周期で再試行する。登録/採用イベントの借用不能は実遷移を失うためsticky lossであり、次snapshotで回復した扱いにしない。overflow時も証拠を成功確定/除去せずUnknownを残す。threadが自律終了しただけではepochを更新できないため、snapshotには実読取thread状態と採用状態も含め、後続の二時点比較でepochだけを比較しない。Dは新apply capabilityを発行しない。

snapshotは保持witnessと歴史値をread-onlyで投影し、try_take/poll/join/cancel/retain/clear/save/shutdownを実行しない。未回収Finishedを見ても台帳を更新せず、collectorの確定値と混同しない。jobがなくても旧loadのRunning/Unknown/Handlingを残す。旧loadの完了と新load・別Qwen ownerの完了は別keyで判定する。controller generationは採用中に変わるため「開始generationと現在値が違う」だけで正常loadを誤失効させず、identityと実採用経路を使う。I6のTrial/Run/generation契約への代用にはしない。

### 8.5 集約、回復、保全

既存 `media_owner_lost[AudioLoad]` は**未追跡/喪失のsticky成分として残す**。正しく登録されたloadの開始/破棄は新load記録を使い、従来の `MediaOwnerChanged(AudioLoad, lost=true)` を発行しない。`retire_qwen` はDTOのidentity、有無、同ownerのactive記録を照合できる場合だけ当該jobについて従来の一律loss付与を省き、tracked Retiringへ渡す。照合できなければ旧lossに加えてcoverage lossを保持する。台帳中の他の古いloadも独立に残す。generic MediaOwnerChangedによる過去loss、synthetic未登録ownerのlossをclearする処理は置かない。

ownerの集約はcontroller条件と全load条件の積とする。controllerが終わっても未終了load/Handling/AwaitingがあればRetiring、ローカルloadがFinishedかつAdopted/DiscardedならそのloadだけQuiescedである。evidence lossと `decoder_stop_unobserved`、Recorder/Speaker loss、runtime_shutdown_unobservedは別理由としてUnknownを残す。全load停止済みでもこれらをclearしない。現行の未保存audio/prepared/result/raw_audio/sent_preview、日本語draft、inkの理由・初回DTOも保持する。busyとunknownは併存できる。host全Readyは依然未成立である。

一時read競合は再読取、未終了threadは既存collectorで回復可能である。失われた登録/採用情報、毒化、不明なdecoder終了を「時間が経った」ことで解消しない。再表示から再解析/再送しない。Dに永続書込み順序はなく、ledger/原音/履歴/設定を一切変更しない。台帳はプロセス内だけで、終了時に保存/復元する実行状態ではない。再起動後に旧workerを自動再実行せず、旧プロセスの物理cleanup成功も主張しない。停止確認の新しいUIやcleanup方式が必要なら後続仕様/所有へ戻す。

### 8.6 独立oracle、試験seam、停止条件

予定filterは次の3個である。作者が実装した後の `-- --list` で実在・非0件を固定し、現時点では存在/実行済みと扱わない。新試験は各file末尾D専用cfg(test)、lib.rsには試験口を追加しない。

| ID / 対応受入 | 専用moduleと独立oracle |
| --- | --- |
| D01 / C0-01・03、AH-AC09・15 | `audio_jobs::c0_audio_load_tests`。隔離Registryと既存private start_withで、load closureをchannelで停止。cancel/Drop後も実workerがlatch内にいることを独立に確認し、Running→実handle終了→Finishedを比較。finished未受信、Consumed、Dropped、panic、registry.closed拒否、次start回収、shutdown join後のwitnessを別caseにする |
| D02 / C0-02・04、AH-AC16 | 同module。観測前後のtry_take結果、cancel token、receiver状態を別操作で確認し、witness読取が結果を先取りしないことを検査。送信済みでthread未終了の窓も下記private seamで固定。借用競合/poisonはUnknownであり、解除可能な競合とsticky lossを区別 |
| D03 / C0-01・03・05 | `app::qwen_reading_ui::c0_audio_load_owner_tests`。合成WAVを一時fileへ作り、実select_audio→登録→poll採用、置換→旧job破棄、close→Drop→collector→snapshotを通す。別caseで存在しない一時pathのloadを通す。real witnessのidentityと台帳記録を照合し、初回DTO不変・None選択不変・同個数ABA・別owner非干渉を確認 |
| D04 / C0-02・04・05、AH-AC16 | `app::backup_ui::c0_audio_load_evidence_tests`。D03 helperの実job/実witnessを用い、二重登録、別owner誤登録、未bind、borrow失敗、epoch overflow、同terminal冪等、矛盾terminal拒否、collector回収集合と履歴の分離を確認。過去media loss/Recorder/Speaker/runtime/decoder Unknownは個別に残る。日本語draft・raw_audio・結果・台帳/ledger不変を観測前後で照合 |

coreの実thread境界は試験専用のprivate after-send hookで固定できる。実装者は `start_with` のproduction共通本体でsender.send直後に、cfg(test)時だけ選択できるchannel/latch hookを設け、通常呼出しではno-opとする。試験入口の署名は `#[cfg(test)] fn start_with_after_send(registry: &Mutex<Registry>, load: impl FnOnce(&CancellationToken) -> Result<AudioInput, SafeError> + Send + 'static, after_send: impl FnOnce() + Send + 'static) -> Result<Self, SafeError>` とし、AudioLoadJob内のprivateメソッドである。作者がそのprivate seamを使用し、送信到達→latch待機→try_take→snapshotが未終了→release→join完了という順を確認する。thread内flagを終了oracleにせず、実handleのis_finished/joinと対照する。これはaudio_jobs.rs内だけで完結し、公開constructor、feature/harness変更、新依存、別crateへのテスト用APIは不要である。spawn失敗はclosed拒否を実試験し、Builder.spawnのOS失敗については通常Errがspawn前だけである静的根拠と未注入を別記する。OS資源枯渇を起こして再現しない。

host側は公開の実startとread-only witnessだけを用いる。qwen-audioのcfg(test) hookをhostにre-exportしない。hostでthread終了を待つcaseはdeadline付きyieldループで**実Finishedを観測するまで**待ち、経過時間から終了を推定しない。deadline超過は失敗/未確認であり成功扱いしない。hostはthreadのRunning窓を決め打ちせず、Awaiting/Handling/terminalのhost遷移とreal identityの接合を検証する。時間窓の厳密な証明はD01/D02で担当し、host試験の弱い代用品にしない。合成WAVはbackendを起動しないため、物理decoder全停止の実証にはならない。

core試験のlatchは失敗時もrelease/joinするRAII cleanupを所有し、隔離Registryを最後にshutdownする。host caseでglobal shutdownを呼ぶと以後のテストのstartを閉じてしまうため禁止する。hostは自身の各real witnessのFinishedまで確認し、正常完了時の一時file/worker残留を報告する。global registry内のfinished handleは既存の次start/プロセス終了回収対象であり、まだ実行中のworkerと区別する。timeout時はfixtureを無理に消して成功とせず、未完と残留をrunnerへ報告する。

最小API段階は公開型・読取stubとprivate seamの署名までであり、任意Finishedを返すstubは不可である。作者→実装者の最小API→作者の独立行動REDをcore/hostで取得する。未実装panic等がfixture成立後の期待を遮るREDと、API不在compile失敗/0件/fixture不成立を分け、後段未到達assertを明記する。新specや見込みのGREENからREDを推定しない。

### 8.7 所有不足1件とhandoff

既存 `src/app/qwen_reading_ui.rs::c0_qwen_owner_tests::c003_real_decoder_start_then_close_keeps_media_loss_even_with_empty_task_set` は、実loadのclose後 `record.media_lost[1] == true` を固定する。これはC0-Oでは正しく、Dの「追跡成功loadを既存lossへ畳まない」契約とは両立しない。D専用cfg(test)だけという現所有ではこの1件の期待移譲が許可されていない。**plannerへ、独立作者に当該1caseだけの限定所有を追加することを返す。** 実装者へ旧期待変更を渡さず、現在の記述も本設計作業では変更しない。

移譲案は、親が旧case/source hash/119件runner/Post証拠を固定し、作者が同じ存在しないpath・実select_audio・close/Dropを維持して、新oracle「追跡済みloadはlegacy media_lost[1]を新設しない、同identityの実終了とDiscardedを台帳に残す、decoder_stop_unobservedによりowner非Quiesced、初回DTOは不変」へ置き換えることである。単なるloss assert削除、Ok/Err両許容、ignore/条件分岐は不可である。新D専用helperだけを追加し、既存C0-O共通probe/fixtureや他caseの変更は不要とする。generic未追跡media lossを検証するbackup_ui.rs既存caseはそのまま維持する。audio_jobs.rs既存private試験の直接 `.join()` はTrackedWorkerの同形メソッドで維持でき、旧試験編集は不要である。

限定Preは4file境界、real handleの単一所有/回収後証拠、初回DTO、全job=None経路、採用Handling窓、Unknownの分離、試験1件移譲を対象とする。Pre後にplannerが所有と署名/試験順を精緻化し、作者へ渡す。本体の所有は計画の4fileのままである。decoder停止保証の追加には後続owner設計が必要だが、今回のローカル終了範囲を実装するための第5fileは不要である。

runnerは既定qwen-audio `--no-default-features --features windows-credentials --lib audio_jobs::`、hostのD03/D04 filterを通常/early-trial、既存audio_jobs/C0-O/controller/closeの影響回帰で実施し、実在一覧・非0件・source/test/EXE hash・RED→GREEN・未到達/残留を固定する。全gate/モデルは計画のまま、Windows全体test/releaseと独立Postを省略しない。D01/D02の環境不足はhost試験で代替合格にしない。下位decoder終了保証、Recorder/Speaker、runtime、全host Ready、I6、C UI/applyは未完のままである。

本担当の完了境界は本節だけの追加と参照/差分の静的確認である。ビルド・試験・本体/テスト編集・委譲・git書込・公開は行わない。usage開始/終了counter・週枠・実行model/effort metadataは取得できず、親へのKPI引継ぎは欠測とする。

## 9. I3-C0-R 限定追補　Qwen録音の解放と音声採用

2026-12-15、基点 `c7c0dfa`。[計画末尾R](save-resume-plan.md)（入力SHA-256 `3061D810E934AD1BE309B0C94C18830F62B0A1E77199036623BE470A944563FB`）と[承認済み範囲](spec.md) AH-AC09/15/16を再利用する。designer指定 `gpt-6.3-astra/high`、API/interface Skill適用。対象は `src/media.rs`、`src/app/qwen_reading_ui.rs`、`src/app/backup_ui.rs` の録音経路である。描画・操作・設定・依存・保存形式は変えない。

### 9.1 Windowsで証明できる範囲（C0-01/03）

Cargo.tomlとCargo.lockはcpal 0.15.3。ローカルの同版crateのSHA-256はlockの `873dab07c8f743075e57f524c583985fbaf745602acbe916a01539364369a779` と一致し、以下3ソースもarchive内と展開先のhash一致を確認した。

- `src/platform/mod.rs:671–677` のWindows既定hostはWASAPI。`src/host/wasapi/device.rs:81–100` では通常のbuild Errは `Stream::new_input` より前である。`src/host/wasapi/stream.rs:83–114,267–294,341–372` では入力専用threadが両closureを所有し、同thread上で入力・障害を通知する。play成功は命令送信であり、後続のStart失敗はerror callbackにも来る。
- 同 `stream.rs:150–193,195–224` のStream DropはTerminate送信成功時だけjoinする。受信側切断時はjoinもpending eventのCloseHandleも通らない。SetEvent・joinのunwrapはpanicし得る。Terminateはループを抜け、明示のStopはPause側である。従って **同じstreamのDrop正常復帰と入力・障害の両closureが呼出し不能になった証拠** までをRecorderのローカル解放とする。切断時にも片方のclosureが残る間は未完である。無条件のthread join、全handle解放、物理マイクや他clientの停止は不明であり、これを必要とする後続判定には別証拠が要る。実機未確認である。

### 9.2 media.rs の使い切り開始と読取契約

```rust
// bin内限定。structのfieldはprivate。Identityは専用Arc<()>のptr_eqとas_ptrによるEq/Hash。
pub(crate) struct RecorderAttempt { /* 非Clone */ }
pub(crate) struct RecorderIdentity { /* Clone */ }
pub(crate) struct RecorderWitness { /* Clone、読取専用 */ }
pub(crate) enum RecorderRelease { Pending, NoStream, DropReturned, Unknown }
pub(crate) enum RecorderOutcome { Starting, StartFailed, Open, Captured, Failed, Dropped, Unknown }
pub(crate) struct RecorderSnapshot {
    pub(crate) release: RecorderRelease, pub(crate) outcome: RecorderOutcome,
    pub(crate) data_gone: bool, pub(crate) error_gone: bool,
}
impl RecorderAttempt {
    pub(crate) fn new() -> Self;
    pub(crate) fn witness(&self) -> RecorderWitness;
    pub(crate) fn start(self) -> Result<Recorder, String>;
    fn start_with(self, build: impl FnOnce([CallbackGuard; 2]) -> Result<PreparedInput, String>)
        -> Result<Recorder, String>;
}
impl RecorderWitness {
    pub(crate) fn identity(&self) -> RecorderIdentity;
    pub(crate) fn snapshot(&self) -> RecorderSnapshot;
}
impl Recorder { pub(crate) fn identity(&self) -> RecorderIdentity; }
```

1. `Recorder::start() -> Result<Self, String>` 委譲先は `RecorderAttempt::new().start()`。実buildと合成buildは同じstart_withを通る。先頭で既存ET2 watch（poison含む）を判定し、拒否時のdevice探索は0。非Cloneの各CallbackGuardを生成し、片方ずつ既存stream!の両move closureへ渡す。全F32/I16/U16でclosure本体からguard全体を借りるメソッドを呼び、未使用変数や部分captureによる早期Dropを防ぐ。各guardのDrop末尾だけが専用のgoneを立てる。生成前拒否は両方未生成と確定できる。guardは音声を保持せず、同identityの小さなArc内のatomicにReleaseで発行、読取はAcquire。panic中の破棄は外側の成功で消せないlossとし、どちらか不明ならUnknownである。
2. `PreparedInput` はbackend、既存samples/errorのArc、sample_rateを所有する。build前拒否・通常build ErrはStartFailed＋NoStream（未生成または両guard解放を要する）。build成功直後、playの前にbackendをprivate `RecorderStream` に格納する。play Errはこのwrapperの解放後にStartFailed、成功時だけOpenでRecorderに渡す。開始試行自体をNeverStartedへ戻さない。watch、形式拒否、playのエラー文は現行どおりである。
3. `Recorder.stream` を先頭fieldのままRecorderStreamにする。Dropを持つのはwrapperであり、内部の `Option<InputBackend>` を一回takeし、実体の `drop` 正常復帰後だけDropReturnedにする。panic中、欠落、途中unwindはUnknownまたは未完のままである。先に成功を書くguardを置かない。Recorder本体にはDropを実装せず、finish_with_warningの `drop(self.stream)` →warning読取→samples読取→既存encodeの部分moveを維持する。finishは先に証拠への参照をcloneし、結果確定後だけCaptured/Failedを発行する。通常drop/cancelはDroppedとする（finishやplay Errの途中にDroppedを発行しないようwrapperで処理目的を区別する）。終了処理を跨ぐpanicでは終端を補わない。
4. 両guardの解放待ちを追加しない。現行のpauseゲート・失敗復旧、resume、elapsed/level、30秒上限、通常最短長、警告時の全非空サンプル、finishのwav射影とcancel(self)を保つ。app.rsの学習用wavとchat_media.rsへの退避、audio_controls.rsの取消し、終了時の直接Dropは従来のままでQwen台帳に登録しない。

実装は開始・finish・wrapper破棄の各入口で失敗側を既定にする。例えば正常復帰まで有効なprivate guardがunwind時だけsticky lossを立てる。panicをcatchして正常なErrへ置換しない。読取時は両goneと結果を取得した後にもlossを確認し、途中の組合せを成功確定しない。対象外backendにWindows固有の保証を拡張しない。

### 9.3 Qwenとhostの接合（C0-01/02/03/05）

```rust
// qwen_reading_ui.rs。StartRecordingの既存前提確認から開始結果処理までを共通化。
impl QwenDialog {
    fn start_recording_with(&mut self, start: impl FnOnce(RecorderAttempt) -> Result<Recorder, String>);
}
// backup_ui.rs
pub(super) enum RecorderDisposition { Starting, Active, Handling, Adopted, Discarded }
impl RestoreRuntimeEvidence {
    pub(super) fn register_recorder(&self, owner: u64, generation: u64, witness: RecorderWitness);
    pub(super) fn note_recorder(&self, owner: u64, id: &RecorderIdentity, next: RecorderDisposition);
}
```

台帳は `HashMap<RecorderIdentity, RecorderRecord>` にowner、開始generation、disposition、解放確定値、lostを残す。未回収分だけ別mapにwitnessを所有し、snapshotには同keyの値投影（両gone、release、outcome、disposition、collected、quiesced、lost）だけを渡す。実Recorder・buffer・warning本文は保持しない。登録は同scopeの生存中owner・開始時generation一致、未使用key、StartingかつPending、同ownerに他のStarting/Handlingなしが条件である。置換開始時だけ旧Activeと新Startingは併存する。開始後のcontroller世代変化で別録音へ振り替えない。

| 既存経路 | 記録する順序 |
| --- | --- |
| StartRecording | loading拒否、stop_playback、clear_audioと世代通知、raw_audio clearの順を維持し、開始直前に新attemptを登録する。未bindでもruntime_unbound_activityを立てる。productionは `start_recording_with(RecorderAttempt::start)`。ErrはStartFailed照合後に新keyのみStarting→Discarded、旧録音と開始時刻は維持。成功は返却keyとOpenを照合し、旧録音があればtake→Handling→既存の通常Drop→Dropped照合→Discarded、新録音を格納してStarting→Active、時刻とnoticeを従来どおり更新する |
| FinishRecording、30秒、機器障害 | takeした実keyだけActive→Handling。finish_with_warningがOkなら既存accept_recordingのset_audio、raw_audio保持、通知の完了後にCaptured照合→Adopted。set_audio拒否でも再生用wavを保持するためAdoptedであり、送信可否や保存済みを含意しない。警告付き部分音声も同じである。Errは既存clear・通知後にFailed照合→Discarded。直接accept_recordingする既存経路から架空の録音証拠を作らない |
| CancelRecording、Cancel、stop_media、対象失効、close/Drop | take→Handling→既存cancel正常復帰→Dropped照合→Discarded。各経路のclear、初回DTO→controller.close/失効→stop_media、後続clearとshutdownの順序を維持する。二重closeでは消費済みkeyに再通知しない |

QwenRuntimeSnapshotと初回QwenRetirementObservationへ `recorder_identity: Option<RecorderIdentity>` を追加し、実fieldから取得する。`media_present[0]` は当該ownerのActiveだけから更新する。retire_qwenではDTOのidentity/有無・台帳のpresent・唯一のActive（不在なら全てなし）を照合し、Starting/Handlingの取り残しも拒否する。追跡一致時だけ旧一律lossの新設を省き、不一致はcoverageと旧lossを残す。初回DTOや既存lossを後から変更しない。引退後は当該旧keyの解放・破棄だけを許し、新規開始や採用を認めない。現dialogの照合も同じ条件で行い、未bind・別scope・未追跡をUnknownにする。

既存collect_finishedだけが同keyの両gone＋DropReturned（StartFailed時だけNoStreamも可）と終端outcomeを初回確定する。未生成の両guardはNoStream確定時に限り両goneに含める。先に解放できてもHandling中は非Quiescedである。解放が先なら確定値、採用が先ならwitnessを残し、終端同士が上表どおり対応したときだけ当該録音をQuiescedとする。未完・証拠欠落をownerのtask完了で打ち消さず、snapshotのowner投影でDとRの未完を合成し、busyとUnknown理由を独立に保持する。decoder、Speaker、runtime、他owner、未保存内容、host全Ready未成立は維持する。

登録・正当な各遷移・初回解放回収ごとに既存advanceを一回使う。同一終端の再通知、再観測はepoch不変。逆遷移、誤owner/key、重複登録、証拠矛盾、遷移時借用失敗、上限到達はsticky lossであり、該当証拠を成功扱いしない。記録失敗で既存ユーザー操作を阻止・再実行しない。読取だけの競合は一時Unknown、collector競合はwitnessを保持し再試行する。snapshotは実読取と回収済みを分け、観測時に採用・pause・stop・poll・保存・送信・回収を行わない。台帳はプロセス内限定であり、再起動で録音・解析・送信を再開しない。

### 9.4 独立試験と限定Preへの引継ぎ

本体最小APIで `InputBackend::Cpal(cpal::Stream)` に `#[cfg(test)] Fixture(Box<dyn TestInput>)` のみを併設する。media.rs内private `trait TestInput { fn play(&self) -> Result<(), String>; fn pause(&self) -> Result<(), String>; }` の実装、合成PreparedInput、probe、以下の専用cfg(test)は独立作者が所有する。作者のmedia内helperは `pub(crate) fn synthetic(attempt: RecorderAttempt, case: Case) -> Result<Recorder, String>` とし、Caseに合成データ・失敗点・latchを渡す。必ずattempt.start_with経由で両guardをfixtureが所有する。実機へのfallback、任意解放値の注入、グローバルな差替えは設けない。

| 予定bin filter | 独立oracle |
| --- | --- |
| `media::c0_recorder_tests` | R01 / C0-01。build拒否、play Err、通常/部分/空/短すぎるfinish、cancel、直接Drop、unwind。fixture破棄中に最後の試料と警告を入れ、破棄前と復帰後のwitness、全PCMとwarningを照合する。別threadへ片方ずつguardを移して保持し、Drop復帰だけで解放にならないことも確認する。latchは期限付きで失敗時も解放・joinし、時間経過を証拠にしない |
| `app::qwen_reading_ui::c0_recorder_owner_tests` | R02 / C0-02/03。実bind→start_recording_withにsyntheticを渡す→実finish/cancel/置換成功・失敗/close/対象失効/Drop→collect_finished→snapshot。旧key解放が新keyを消さないこと、初回DTO、raw_audio、確認無効化、警告文の秘匿を照合する。実dispatchの開始拒否は既存isolated内のwatch装着成功後だけ実施し、1回捕捉・実機到達0を確認する |
| `app::backup_ui::c0_recorder_evidence_tests` | R03 / C0-04/05。実witnessで解放と採用の両順、繰返し読取、未登録・別key/owner・逆遷移・借用競合・overflow、既存lossとDの併存を検証する。WordApp観測前後で日本語draft、ink、ledger、音声/確認/結果不変、操作副作用0も照合する |

既存期待の移譲は不要と判断する。O/Dのgeneric Recorder lossは維持し、既存DTO構築はdialogに集約済みである。通常/early-trial双方で上記と既存C0-O/D、`media::controls_tests`、`media::early_trial_startup_tests`、`app::qwen_reading_tests`、`app::audio_controls::tests::speech_start_is_rejected_while_recording`、`app::chat_media::i2_history_chat::t02_recording_`、early-trialの `app::early_trial_startup_tests` を実在一覧で固定する。合成試験はWindowsの物理停止確認を代替しない。限定PreではCPALの非join分岐、closureの実capture、部分音声、置換と未完の分離、独立seamを確認し、plannerへ返す。実装・試験・全体gateは本設計の検証外である。
