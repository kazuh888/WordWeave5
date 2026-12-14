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
