# I7 pure比較とhost読取の接合設計

2026-12-13 / ACOUSTIC-HISTORY-001 / I7-core → I7-host。入力は [比較受入境界](compare-acceptance.md) AH-CMP-01〜10、[既存設計](design.md) §10、[共有境界](design-i0.md) §2・4・7、[planner割当](save-resume-plan.md) I7節である。親から比較受入境界の独立Pre PASS・親受入を受領した。入力文書冒頭の「親レビュー待ち」は本担当で改変しない。本書自身の独立設計レビューは未了である。

担当指定は `gpt-6-astra/high`。所有は本書だけである。基準HEADは `695ef70`、並行中のS consumer/testと作業記録の差分は保持した。実行metadata・開始/終了usage counterは未取得。設計のみであり、実装・試験・manifest/lock・保存DTO・git記録は変更しない。

## 1. 完了境界と既存部品

coreは明示選択されたTrial/Runを比較するpure関数だけを提供する。host adapterは一つの固定RootRefから既存readerで検証した入力を投影する。UI初期選択、Q1の組込みdecoder identity規約、Q3のhost間統合、Q4のsource正規化、I8の表示/再生、保存/解析/送信は確定しない。未確定条件を既知条件へ昇格させない。

現物の根拠は次である。

- `practice-history/src/lib.rs` はDTO再公開と `ContractError` を持つがcompare moduleはない。`model.rs` のTrial/Run/Report参照・MatchEvidence・PracticeClaimを再利用する。
- `audio_history.rs` は `pub use practice_history::*` を持つ。host側に同名 `mod compare` を加えてもglobから入る共有moduleと役割が紛らわしくならないよう、後述の別名を使う。
- `HistoryReader::read_page` はTrialId順に32 headsを調べ、`next_after`を返す。原音・Trial・previous連鎖は検査するが、analysis/advice本体はlazyである。`read_snapshot`一回を全件読取としない。
- `read_analysis` は所属RunId/TrialId/audio、ReportとRunのprofile、input rate/ch/frames、状態とReport statusを検証する。`read_advice` は所属・audio/reference・state/assessment・引用を検証する。AI evidence variantとassessmentの照合は全closureの別処理にあり、adapter/core接合でも必要である。
- 共有 `validate()` は構造を検証する。参照bytes/hash・保存済み・root所属の証明ではない。Report validatorは現在v1 profile/metricsだけを受理する。

## 2. moduleと公開API

`tools/practice-history/src/lib.rs` には `pub mod compare;` だけを追加する。`pub use compare::*` は追加しない。以下の新型は全てruntime型でありSerialize/Deserializeを実装しない。既存保存DTOを追加・改版しない。`compare.rs` 内で既存DTOを明示importし、globで自moduleを再importしない。

### 2.1 入力と試行の要約

```rust
use acoustic_analysis::{AnalysisReport, Quality, SampleValue};
use practice_history::{ // 実装時は同crate内なので crate::{...}
    AdviceResult, AdviceRun, AnalysisRun, AnalysisRunState, BlobRef,
    CaptureWarning, ContractError, MatchEvidence, RecordedAt,
    RunId, TrialId, TrialRevision,
};

pub enum AnalysisRead<'a> {
    Available { run: &'a AnalysisRun, report: Option<&'a AnalysisReport> },
    Unavailable,
}
pub struct SelectedAnalysis<'a> {
    pub id: &'a RunId,
    pub read: AnalysisRead<'a>,
}
pub enum AdviceRead {
    Available { run: AdviceRun, result: Option<AdviceResult> },
    Unavailable,
}
pub struct EvidenceInput {
    pub id: RunId,
    pub read: AdviceRead,
}
pub struct TrialInput<'a> {
    pub trial: &'a TrialRevision,
    pub admitted_sequence: u64,
    pub analysis: Option<SelectedAnalysis<'a>>,
}

pub fn prepare_trial<I>(input: TrialInput<'_>, evidence: I)
    -> Result<PreparedTrial, ContractError>
where I: IntoIterator<Item = EvidenceInput>;

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedTrial { /* 全field private */ }
impl PreparedTrial {
    pub fn summary(&self) -> &TrialSummary;
    pub fn cohort(&self) -> Option<&CohortKey>;
    pub fn reasons(&self) -> &[ExclusionReason];
}

#[derive(Clone, Debug, PartialEq)]
pub struct CohortKey { /* 全field private。setter/unchecked constructorなし */ }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchState { Unconfirmed, Human, Ai, HumanAndAi, Mismatch, Conflict }

#[derive(Clone, Debug, PartialEq)]
pub struct ComparisonValues {
    pub f0_median_hz: SampleValue,
    pub f0_p10_hz: SampleValue,
    pub f0_p90_hz: SampleValue,
    pub f0_valid_fraction: SampleValue,
    pub rms_dbfs: SampleValue,
    pub duration_seconds: f64,
    pub low_seconds: f64,
    pub low_fraction: f64,
}
#[derive(Clone, Debug, PartialEq)]
pub struct TrialSummary {
    pub id: TrialId,
    pub admitted_sequence: u64,
    pub created_at: RecordedAt,
    pub performed_at: Option<RecordedAt>,
    pub original: BlobRef,
    pub selected_run: Option<RunId>,
    pub run_state: Option<AnalysisRunState>,
    pub match_state: MatchState,
    pub evidence: Vec<MatchEvidence>,
    pub unavailable_evidence: Vec<RunId>,
    pub values: Option<ComparisonValues>,
    pub quality: Vec<Quality>,
    pub capture_warnings: Vec<CaptureWarning>,
    pub duplicate_confirmed: Option<bool>, // Reference=None、Practice=Some
    pub trashed: bool,
}
```

`PreparedTrial`だけが要約・key・局所理由を所有する。summaryは共有参照だけを返す。TrialRevision全体、原文/目標本文、advice本文、Report/frame列、音声bytes、previous連鎖を複製しない。詳細表示はTrialId/RunIdを使う既存readerの責務である。構造検査は借用入力へ行い、成功後に必要な小さい値だけcloneする。evidenceだけは所有値のiteratorで受け、一件ずつ検証・必要な判定へ縮約して即dropする。全AdviceResultをVecへ蓄積せず、Trial.validateをevidenceの件数だけ繰り返さない。core自体はiteratorを消費するだけでI/Oを実装しない。hostのreader由来iteratorも同じ入口を通る。

### 2.2 比較入力・出力

```rust
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicateScope { Complete, Incomplete }
pub struct CompareRequest<'a> {
    pub cohort: Option<&'a CohortKey>,
    pub current: Option<&'a TrialId>,
    pub duplicate_scope: DuplicateScope,
}
pub fn compare<'a>(
    trials: &'a [PreparedTrial], request: CompareRequest<'_>,
) -> Result<Comparison<'a>, ContractError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Condition {
    ReferenceText, ReferenceVersion, ReferenceSource,
    Goal, Library, Metrics, Profile, Preprocessing,
    Engine, EngineBinary, EngineScript, Decoder, DecoderBinary,
    Format, Rate, Channels, CaptureConfirmation,
    Device, Distance, Gain, Environment,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExclusionReason {
    ReferenceAudio, Trashed,
    RunNotSelected, AnalysisUnavailable,
    AnalysisRunning, AnalysisFailed, AnalysisCancelled,
    AnalysisTimedOut, AnalysisInterrupted,
    MatchUnconfirmed, MatchMismatch, MatchConflict, EvidenceUnavailable,
    Unknown(Condition), Different(Condition), ReferenceSourceUnresolved,
    AmbiguousDuplicate, DuplicateScopeIncomplete, NoCohortSelected,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DuplicateSummary {
    pub records_with_same_bytes: usize,
    pub unconfirmed_practice_records: usize,
}
#[derive(Debug, PartialEq)]
pub struct ComparedTrial<'a> {
    pub trial: &'a PreparedTrial,
    pub reasons: Vec<ExclusionReason>,
    pub duplicates: DuplicateSummary,
}
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Selection {
    pub first: Option<TrialId>,
    pub previous: Option<TrialId>,
    pub current: Option<TrialId>,
}
#[derive(Debug, PartialEq)]
pub struct Comparison<'a> {
    pub rows: BTreeMap<TrialId, ComparedTrial<'a>>,
    pub practice_order: Vec<TrialId>,
    pub reference_order: Vec<TrialId>,
    pub points: Vec<TrialId>,
    pub selection: Selection,
    pub excluded_count: usize,
    pub reason_counts: BTreeMap<ExclusionReason, usize>,
}
```

current=NoneではSelectionの3項目をNoneとし、最新点を選ばない。cohort=Noneでは各行にNoCohortSelectedを付け、pointsを空にする。これはUI初期値の決定ではなく、比較要求が未指定である状態の表現である。current=Someが存在しない、またはpointsに入らない場合は `ReferenceMismatch / "compare.current"` を返す。cohortは `PreparedTrial::cohort()` から借用でき、別の要約から取得したkeyでもよい。0入力＋currentなしは空の成功結果である。

出力rowsのmap key順はTrialIdであり、日時順の表示には専用orderを使う。入力に同一TrialIdを2回渡す場合は `Conflict / "compare.trial_id"` で拒否し、後勝ち採用や二重計数をしない。

## 3. prepare_trialの検証と分類順

1. `trial.validate()` と `admitted_sequence > 0` を検証する。TrialId/RunId/hashのvalidateを省略しない。構造違反はErrであり、正しい未確認・参考状態と混同しない。host所属/root hashはhost責任である。
2. analysis=NoneはRunNotSelected。Someのidはtrial.analysisのkeyであることを要求する。UnavailableはAnalysisUnavailableであり、run stateを推測しない。Availableはid=run.id、run.trial=trial.id、run.audio=input.audio.original.sha256、run.validateを要求する。
3. AvailableのComplete/Partialはrun.resultとreportが共にSomeでなければ契約違反である。Running/Failed/Cancelled/TimedOut/Interruptedはrun.validateの終端規則に加えてreport=Noneを要求する。各非成功stateは対応する理由を返し、成功Runへのfallbackを行わない。
4. Reportは既存 `AnalysisReport::validate` を呼び、profile=run.profile、rate/ch/frames=input.audio、Complete/Partialとreport.statusの組を照合する。reportエラーは `InvalidValue / "compare.report"`、関連不一致は `ReferenceMismatch / "compare.analysis"` とする。run.resultのBlobRefと実Report bytesのhash一致はhostで検証済みという入力契約であり、coreはhashを計算しない。
5. AI evidenceの参照RunId→必要variant集合をBTreeMapで求める。evidence iteratorはそのRunId集合をちょうど一回ずつ覆うことを要求する。欠落・余分は `ReferenceMismatch / "compare.evidence"`、同じ入力idの重複は `Conflict / "compare.evidence"`。同RunIdに複数のMatchEvidenceがあること自体は許し、そのidで引いた全variantを照合する。各入力ごとに全evidence Vecを再走査しない。Unavailableを明示でき、単なる要素省略で不一致の可能性を消せない。iteratorから受け取ったrun/result本体をmapへ保存しない。
6. Available adviceはrun/result各validate、選択id=run.id、run.trial/audio/reference、trial.advice所属を要求する。AI evidenceがAssessed/Mismatch/UnassessableならresultがSomeであり、run.stateとresult.assessmentとevidence variantの三者が一致しなければ `ReferenceMismatch / "compare.evidence"`。改善引用は固定reference.textの部分文字列であることを確認する。別Trial/原音/本文の肯定根拠を借用できない。その他の未参照adviceを入力させない。
7. HumanConfirmedのaudio/reference束縛はtrial.validateで成立する。利用可能なHuman/AiAssessedを肯定、AiMismatchを否定として集約する。肯定と否定はConflict、否定だけはMismatch、肯定なしはUnconfirmed、それ以外は出所別のHuman/Ai/HumanAndAiとする。AiUnassessableは肯定でも否定でもない。UnavailableはMatchStateへ偽の肯定/否定を足さず、EvidenceUnavailable理由とRunIdを追加して既定系列から除く。既知の競合と読取不能が同時なら両理由を保持する。元evidence Vecの出所と順は保持するが判定は順不変である。
8. Practice/Reference、trash、解析状態、確認状態、比較条件の不足理由を独立に収集する。Partialそのものは理由にしない。理由をenum順にsort/dedupする。先頭を製品の優先文言と定めない。

Err.fieldは上記固定文字列と既存validateの固定fieldだけであり、本文/path/外部応答を埋め込まない。admitted_sequence不正は `InvalidValue / "compare.admitted_sequence"`。constructorへ不正関係が渡った場合はその試行を有効な数値点として返さない。

### 条件keyとQ1/Q4

keyは次の値を保持し、全必須条件が既知の場合だけSomeを返す。キー生成不能でも検証済みvalues/qualityはsummaryへ残す。既知部分の条件比較のため、private PreparedTrial内には部分条件を1組だけ保持し、完全keyと同じ文字列を二重所有しない。例えばprivate `CohortKey` にOption付き条件を保持し、既知判定後だけ `cohort()` がその参照を公開する実装でよい。keyのunchecked constructorは公開しない。

| 条件 | 照合・不明扱い |
| --- | --- |
| reference | textのSha256、SourceTagのhost/id/version。source=NoneはUnknown(ReferenceSource)。既知version差はDifferent(ReferenceVersion)、本文hash差はDifferent(ReferenceText)。host/id差はReferenceSourceUnresolvedとし正規化しない。同一SourceTagは一致 |
| goal | versionのOption。None同士は一致、None/Someまたは異なる版はDifferent(Goal) |
| analysis | report.library_version/metrics_version、run.profile全設定、report.pitch_engine、run.decoder。profile_idだけで設定一致としない。profileのpreprocessing差はDifferent(Preprocessing)、その他profile差はDifferent(Profile) |
| engine | NoneはUnknown(Engine)。Someでもname/versionが空白のみならUnknown(Engine)。binary/script hashのNoneはそれぞれUnknown(EngineBinary/EngineScript)。Someはcanonical Sha256として検査し不正ならContractErrorを返す。既知同士はname/versionと両hashを比較する |
| decoder | name/versionは既存validateに従う。binary hashのNoneはUnknown(DecoderBinary)。組込みだから適用外と推定しない。Q1の正式規約追加は後続の設計変更である |
| audio | 元format/rate/ch。frames・音声hash・PCM hash・録音日時・originは系列keyに入れない。異なる発話の長さ/波形が異なるのは正常である |
| capture | device/distance/gain/environmentが全てSomeかつconfirmed_at=Some。欠けたfieldは各Unknown、確認時刻なしはUnknown(CaptureConfirmation)。比較は条件の各文字列と検証済みversionに基づく。confirmed_at自体の時刻差は系列を分けない |

capture.versionが異なるのに4条件文字列が同じというcore入力は、hostのhash検証契約に反する。coreでも `ReferenceMismatch / "compare.capture"` とするため、compareは既知captureの `(device,distance,gain,environment)` とversionの整合をBTreeMapで一度検査する。逆にversionが同じなのに文字列が異なる場合も同じErrとする。この純整合検査はhash計算ではない。参照/目標本文は要約に残さないため、それらのhash内容検査はhostが担う。

Condition::Library/Metricsなど対応する値の既知差はDifferentを返す。未対応profile/metricsを現validatorに通すための迂回は作らない。現在受理されない版/設定差はconstructorの契約違反として拒否し、将来の有効版に対するキー比較規則と区別する。

## 4. compareの順序・重複・数値

compareは入力を変更せず、以下を行う。

1. TrialIdの一意性をBTreeMapで検査する。元音声sha256をkeyに、全入力（Reference/trash/Run未選択も含む）の件数と、Practiceかつduplicate_confirmed=falseの件数を集計する。同hashのBlobRef.bytes差は `ReferenceMismatch / "compare.original"` とする。元音声hashだけでTrialを統合しない。
2. `DuplicateScope::Complete` は「同じ固定rootの全headについて、重複判定に必要な現在Trial情報を取得した」というhostの明示契約である。Incompleteなら全行にDuplicateScopeIncompleteを付けて既定系列に接続しない。判明している個別値は保持する。任意subsetを渡してCompleteと宣言してはならない。これは暗黙の全件読取をpure coreに要求する型ではなく、host境界の責任である。
3. 同hashでfalse Practiceが一つなら、そのfalseだけを理由に除外しない。true Practiceは明示重複確認として独立Trialを保つ。false Practiceが二つ以上なら、それらfalse行へAmbiguousDuplicateを付け、保存順で一つを「元」に選ばない。true行の明示確認は消さず、他条件が満たされれば採用する。Referenceは常にReferenceAudioで除外され、Practiceのfalse件数へ加えない。Q3の未確認false群を採用しないだけであり、統合/削除/確認操作は追加しない。
4. 各行の局所理由に対象cohortとの差・不明を加える。部分条件にも既知差の診断を行う。cohort=NoneはNoCohortSelected。全理由をsort/dedupし、理由0件の行だけをpointsへ入れる。既定系列はPractice/Active/確認済み/選択Run正常/既知同条件に限られる。
5. practice_orderは全Practiceを `(performed_at.utc_millis, admitted_sequence, TrialId)`、reference_orderは全Referenceを `(created_at.utc_millis, admitted_sequence, TrialId)` で整列する。pointsはpractice_orderの部分列である。offset/created_atは別に保持し、ソートへoffset加算やローカル日付変換を使わない。coreは同sequenceを比較可能としTrialIdで決着する。hostの正常rootは既存HistoryRoot.validateによりsequence一意である。
6. current=Someがpointsにあれば、そのindex以前の先頭をfirst、直前をpreviousとする。currentが先頭ならfirst=current、previous=None。currentが2点目ならfirst=previous。後続点はnavigationへ使わない。current=Noneで暗黙選択しない。
7. excluded_countは理由がある行の実数である。reason_countsは各理由について該当行を一回数える。複数理由の行は各カテゴリに数えるため、カテゴリ合計を除外総数と表示してはならない。hostで未読のheadはこの数に含めず別diagnostic countとする。

ComparisonValuesはReportの既存集計値をそのまま写す。中央値/P10/P90の再計算、丸め、割合の100倍、増減評価、良否、補間をcoreで行わない。Partialの有値指標は保持する。DigitalSilenceは0dBFSや有限の代用品に変換しない。

描画用の接続契約は「pointsの隣接する二行について、その指標の両値がFiniteの場合だけ接続可能」である。F0は中央値・P10/P90それぞれを同じ行で扱い、欠測行を先にfilterして飛び越さない。DigitalSilenceも数直線上のFiniteではないためRMSの線はそこで切り、記号/表は後続I8で扱う。duration/lowの有限値はそのまま接続可能である。0点/1点に線を作らない。結果なし・条件未知の行を既知系列の数値点へ仮配置しない。

root/snapshotの件数上限は既存のままにする。時間量はDTO/Report/evidenceの走査量に加え、Trialのmap作成・重複集計・整列のO(n log n)、evidence照合のO(e log e)を目安とする。全Trial同士の比較、各Trialで全root再読、Report frame列の蓄積、重複peer一覧を各行へコピーするO(n²)構造は作らない。

## 5. host adapter

`src/audio_history.rs` には次だけを接合する。共有 `practice_history::compare` のglob再公開と異なる名前にする。

```rust
#[path = "audio_history/compare.rs"]
mod comparison_adapter;
pub use comparison_adapter::{load_comparison, ComparisonLoad};
```

新 `src/audio_history/compare.rs` の署名は次である。

```rust
pub struct ComparisonLoad {
    pub root: Option<RootRef>,
    pub trials: Vec<practice_history::compare::PreparedTrial>,
    pub diagnostics: Vec<HistoryDiagnostic>,
    pub duplicate_scope: practice_history::compare::DuplicateScope,
    pub original_available: std::collections::BTreeMap<TrialId, bool>,
    pub unavailable_trial_count: usize,
}
pub fn load_comparison(
    reader: &HistoryReader<'_>,
    root: Option<&RootRef>,
    selected: &std::collections::BTreeMap<TrialId, RunId>,
) -> Result<ComparisonLoad, HistoryError>;
```

loadは保存済みrootを自分で解決しない。callerが取得した一つのRootRefを全走査で保持する。root=Noneはselected空の場合だけ空のCompleteを返す。root読取不成立、selectedのTrialがrootに存在しない、読めたTrialでselectedのRunが所属しない場合はRelationshipMismatch等の既存HistoryErrorで拒否する。root読取の元エラー分類は変換せず維持する。

### 必要な限定所有delta（planner確定前）

現read_pageはroot全体を毎ページdecodeする。全件比較ではこれを繰り返さず、既存 `ReadSession` を一つ借りる。hostの3fileに `src/audio_history/closure.rs` を追加した最大4fileをplannerへ提案する。同fileの所有は、(a) 既存 `ROOT_CAP` と `ReadSession::{trial, previous, original}` のvisibilityをprivateから `pub(super)` へ変更、(b) 下記の累積予算枯渇の観測field・初期化・accessorとaccountの3失敗経路での記録、に限定する。上限・既存の検証順・返却HistoryError・既存read_page/verifyの動作は変えない。`document`、`analysis`、`advice`は既にpub(super)である。既存内部メソッドと新accessorのscopeはaudio_history moduleとその子まででありcrate外へ公開しない。plannerの所有確定前にこのfileを編集しない。4fileへの追加が認められなければhost実装を止め、二乗のページ走査や別実装のTrial検証へ黙って置き換えない。

手順は以下である。

1. `ReadSession::new(reader)` を一つ生成し、`document::<HistoryRoot>(root.as_blob(), ROOT_CAP)` でrootを一度だけdecode/検証する。selected Trialの存在を確認し、そのrootのheadsを順に走査する。以後のStorage::load/recover、別rootの再読はない。rootが他処理で更新されても指定した不変rootを読み続ける。
2. `session.trial(&head.document, id)` で現在Trialを読み、`session.previous`を反復して連鎖を検証する。現在Trialと連鎖の直前一個だけを保持し、過去Trial列を蓄積しない。admitted_sequenceは同root headから取る。選択がないTrialもduplicate inventoryと除外情報のためprepareする。`session.original` の失敗だけならoriginal_available=falseと元diagnosticを残して結果閲覧を継続する。Trial/previous連鎖の異常はそのTrialをPreparedTrialへ昇格させずdiagnosticを残し、次のheadへ進む。
3. 選択Runを一回 `session.analysis(&trial,id)` で読む。通常の局所読取失敗ならAnalysisRead::Unavailableと元diagnostic。成功ならAvailableの借用をprepareまで保持する。参照AI evidenceのRunIdをdedupして各一回 `session.advice` するlazy iteratorを作る。read失敗はUnavailable、成功は所有run/resultをEvidenceInputへmoveし、coreは一件ごとにdropする。Run/result/引用/hashをreaderで確認した上でも、coreが証拠variant照合を行う。
4. prepare成功の小さい要約だけ蓄積し、各TrialのReport/frame列をdropする。prepareのContractErrorは既存 `closure::contract_error` で変換し、TrialId付きdiagnosticとして残す。rootとselectedの関係違反は要求自体のErr、局所的な壊れた保存documentは個別diagnosticとして区別する。
5. headが読めない、previous連鎖不正、prepare失敗などで全Trialの重複情報を要約へ収録できなければDuplicateScope::Incompleteとする。analysis/adviceのみ読取不能でprepareできた場合、重複inventoryはCompleteのままでよい。原音不可だけでも完全なTrialのhashは判明しておりCompleteを維持する。unavailable_trial_countはroot.trials.len()−trials.len()であり、diagnostic件数と混同しない。root全体のclosure検査を前置して部分閲覧を失わせない。

### 単一sessionのbudgetとメモリ

既存 `HistoryLimits` のmax_nodes（最大100,000）、max_total_bytes（既定2GiB）をそのまま使い、root・現在/過去Trial・原音・選択analysis/result・根拠advice/resultを一つの `ReadSession::account` に通す。max_nodes/総bytesは**異なるhash参照**の合計であり、同hashはbytes一致を要求して再加算しない。root8MiB、Trial256KiB、Report2MiB、原音6MiB、その他document12MiBの既存capを保持する。raw bytesをbounded readしてからdecode/validateする既存処理を通る。

#### P2修正：個別上限と累積予算の識別

`HistoryErrorKind::LimitExceeded` だけで全走査を停止してはならない。現accountには `reference.bytes > cap`、累積bytesのchecked_add overflow、max_nodes超過、max_total_bytes超過が同じerrorで返る経路があり、DTOの局所検証も同じerrorへmapされる。外部のerror enum/署名を変更せず、ReadSessionに次の観測専用状態を加える。

```rust
// src/audio_history/closure.rs 内。既存ReadSessionのprivate field。
session_budget_exhausted: bool, // new()でfalse。falseへ戻す操作は設けない。

// 同impl内の追加accessor。reader外には公開しない。
pub(super) fn session_budget_exhausted(&self) -> bool;
```

accountでtrueにするのは、(1) 累積total_bytesのchecked_add overflow、(2) 新規hash追加時にobjects.len() >= max_nodes、(3) 新規hash追加後のtotal > max_total_bytes、の3経路だけである。trueを記録してから既存と同じLimitExceededを返す。個別cap超過・BlobRef/DTOの局所validate失敗・decode失敗・hash/bytes不一致・I/O失敗ではfieldを変更しない。個別cap検査→reference.validate→既登録hashのbytes照合→累積判定→account登録という既存順序を維持する。capちょうど、累積bytesちょうどを新たに拒否しない。

このflagは観測だけである。既存account/bytes/read_page/verifyの入口へflagによる新しい早期拒否を挿入せず、既存callerの結果・再読動作を変更しない。flagを読む比較adapterだけが停止を判断する。flagは一度trueになるとsession中はtrueであり、adapterは最初にtrueを観測した時点で読取を終了する。cap超過で拒否された参照は従来どおりaccountへ入らず、account後に読取/検証失敗した参照は従来どおり予算を消費したままである。

root読取に失敗した場合は、局所capか累積予算かにかかわらず既存errorをErrとして返す。root取得後は、各session操作のErrで直ちにaccessorを確認し、falseなら局所障害の下表、trueなら累積停止へ分岐する。error文字列、cap値と残量の再計算、LimitExceededというvariantだけから原因を推定しない。core prepareのContractError→LimitExceededは累積flagを立てず、当該Trialの局所契約違反である。

| root取得後の局所障害（flag=false） | 状態・診断・継続 |
| --- | --- |
| 選択AnalysisRun/Reportの個別cap超過・読取不能 | 当該選択をAnalysisRead::Unavailableにし、TrialIdと元HistoryErrorのdiagnosticを保持する。そのTrialのprepareと後続headを続ける。summaryのvaluesはNone、AnalysisUnavailable理由、run_stateを推測しない。全Trial要約が得られればDuplicateScope=Complete、unavailable_trial_countへ当該解析だけの失敗を加えない |
| AI根拠AdviceRun/Resultの個別cap超過・読取不能 | 該当EvidenceInputをUnavailableにし元diagnosticを保持。他の根拠と後続Trialを続ける。EvidenceUnavailable理由と出所を保持し肯定へ縮約しない。Trial要約を取得できればduplicate inventoryは欠けていない |
| 原音の個別cap超過・読取不能 | original_available=falseと元diagnosticを保持し、検証可能な保存結果と後続Trialを読む。予算枯渇には読み替えない |
| 現在Trial/previous連鎖の個別上限・構造/関連違反 | 当該TrialをPreparedTrialへ採用せず元diagnosticを保持し、後続headを読む。DuplicateScope=Incomplete、当該Trialはunavailable_trial_countに含む |

accessorがtrueなら累積予算停止である。以後の新規読取を止め、処理中のTrialはPreparedTrialへ採用しない。既に完了した要約・元diagnostic・LimitExceeded診断を保持して返し、DuplicateScope=Incompleteとする。evidence iteratorではsession_budget_hitを記録し、以後readerを呼ばずUnavailableを返して有限の参照集合を消費し、当該prepareの結果は採用しない。既存予算を増やす、自動で別sessionを作って予算をリセットする、未読を除外0件とすることは禁止する。unavailable_trial_countは従来の定義どおりrootのTrial数−完了要約数である。

#### 独立host fixtureの二群

- **H-L1：個別Report cap超過、後続は正常。** TrialId順にT1/T2を作り、T1の選択Runは構造的に有効なComplete/Partialとする。そのresult BlobRefを2MiB+1 bytesにし、対応する合成JSON＋空白paddingの実bytes/hashを用意する。一般BlobRefの12MiB上限内である。sessionのnode/総bytes予算はこの参照を含めても十分な値にする。期待値はT1のAnalysisUnavailableと元LimitExceeded診断、T2の正常values、両Trialの要約保持、unavailable_trial_count=0、DuplicateScope=Completeである。T1を含む個別値なしと、後続Trialを丸ごと未読にする結果を区別する。同じ境界群で根拠documentの局所DTO上限超過も試験し、error variantが同じでも後続を読むことを確認する。cap超過Blobを「累積bytesを使い切った」と期待しない。
- **H-L2：個別cap内、累積node/bytesだけ超過。** T1/T2/T3の各objectを全て既存cap内の正しい合成文書にする。T1完了までにaccountされるunique hash集合/実bytes長を手製fixtureから計数し、node上限をその集合数、bytes上限をその合計として別caseにする。T2で初めて追加される固有head参照が累積予算を越える。期待値はT1要約保持、T2/T3要約なし、unavailable_trial_count=2、T2のLimitExceeded診断、DuplicateScope=Incompleteである。T3に別の局所破損を置く対照ではその診断が出ないことも確認する。同hash参照は一度だけ計上する。正常全体のunique数/bytes合計をちょうど上限にした完走対照も置き、個別cap超過を使って累積停止を再現しない。

この二群は外部 `load_comparison` の結果と既存 `HistoryLimits` から観測し、test専用の公開flag変更口や上限緩和を作らない。既存readerのLimitExceeded分類を変えないことも回帰対象とする。累積checked_add overflowは実在上限下では通常fixtureで到達しないため、3経路のflag記録は静的確認し、overflowを実測済みと称しない。

メモリはroot一個、sessionのhash/size台帳、O(n+e)の小要約/理由/ID、現在Trialと連鎖一個、選択Report一個、advice一個とそのresult、および現在のbounded読取bufferである。全音声、全Report/frame、全advice本文を蓄積しない。2GiBは検証対象のunique bytes上限であり作業メモリ確保量ではない。新しいRAM上限や速度保証はここで捏造しない。

`original` は同sessionで検証済みbytesを再読しない。documentは既存設計どおり同hashでも必要に応じて再読/再decodeするため、unique bytes予算が累積I/O量・時間も制限すると主張しない。参照RunIdのdedupとroot一回読取で不要な反復を除く。別Runが同resultを参照する場合の再読は既存validatorを再利用し、巨大な本文キャッシュで置き換えない。費用はroot/各Trial連鎖/選択Run/根拠参照の実走査量に依存する。全headsの対比較・ページ毎の全root decodeは行わない。

callerはload.trialsのcohortと明示currentを使いshared compareを呼ぶ。Comparisonはloadのtrialsを借りるため、借用中にloadを置換できない。新しいroot/選択から作り直す場合は古いComparisonをdropする。I7にworker/tokenを作らず、将来非同期化するI6/I8ではRootRefと選択generationをcallerが照合する。read/compareはいずれもwrite gate・app.lock再取得・mkdir・保存・復旧・解析・送信を開始しない。

既存read_pageの32件契約は変更しない。比較adapterは上記の同一内部readerを利用する別consumerであり、既存閲覧ページ・全closure verifierの振る舞いは回帰試験で保持する。

## 6. 独立作者のfixtureと受入対応

共有contract試験の手製DTOパターンを参照するが、production compare/keyを期待値生成へ使わない。core fixtureのhashはcanonical合成値でよい。host fixtureは実bytesに一致するhashを持ち、既存 `tests/audio_history_closure.rs` の不変object作成パターンを再利用する。実ユーザーデータ、実Qwen、microphone、Praat processは使わない。

| ID | 独立oracle / 境界 |
| --- | --- |
| CMP-01 | 同一SourceTag、全capture確認、engine/decoder全identity取得済み、goal Noneの2試行。期待Trial/Run集合を手書きで固定。constructor直後に生Reportの借用を終了できることも確認 |
| CMP-02 | source.version/goal/library/engine/decoder/format/rate/ch/capture各一条件差、None条件。現validator非対応のprofile/metricsはErr、受理可能な差はDifferent。host/id差はReferenceSourceUnresolved。hash不正は契約Err |
| CMP-03 / AC11-a–d | humanのみ、AI肯定のみ、未使用、否定、両順序の肯定+否定、後続肯定、unassessable。evidence入力欠落/余分/重複、別Trial/audio/reference、variant/result不一致、根拠読取不能。判定と出所集合を別oracleにする |
| CMP-04 | 既知engineの有声/全無声/有声を3試行。全無声はPartial・F0 Missing(Unvoiced)・RMS/時間有値。pointsに3行残り、F0隣接接続0、RMS接続2。Completeの内部無声frameは集計有値を妨げない |
| CMP-05 | pitch_engine=NoneのBackendUnavailable、60ms未満TooShort、decoder hash None。validな値は残るが既定pointsへ入らない。Failed等とはrun_state/理由が異なる |
| CMP-06 | 同Trial R1/R2の明示切替でpointsのTrial数不変、値/RunIdだけ変更。None、Running、Failed/Cancelled/TimedOut/Interruptedを別caseにする。Complete/Partial＋resultなし、Reportなし、profile/rate/ch/frames/status不整合はErr |
| CMP-07 | 入力シャッフル、同UTC異offset、逆保存順、同sequenceのTrialId決着、0/1/2/3件、途中をcurrent指定。未来点をpreviousにしない。current未指定は全None、非採用currentはErr |
| CMP-08–09 | 同hash false+trueは両方保持、false+falseは両方AmbiguousDuplicate、trueの確認は消さない。同TrialId二重入力はErr。Reference/trashをinventoryから落とさない。Incompleteは全行非接続、reason_countsとexcluded_countを区別 |
| CMP-10 | 有限保存値の逆方向変化、単位別field、DigitalSilence、quality/capture warning、入力不変。原文/助言本文の複製や良否/総合点のfieldがないことを静的確認 |
| host | 33以上のheadsで32件に切られない全件inventory、先頭/後続head不読、原音だけ欠損、previous連鎖不正、analysis/advice不読、selectedの所属違反、固定rootと実正本の変更を分離。§5 H-L1の個別cap超過後の継続とH-L2の累積node/bytes超過時の停止を別oracleにする。root読取上限、同hash参照の一度計上とbytes差拒否、既存read_pageの32件も回帰。core出力との一致と全source ledger不変を確認 |

有効Reportは手書きの短い合成frameを使える。例としてrate=8000、frames=800（0.1秒）、v1 energyではhop開始0,80,…,720、window末尾min(start+200,800)、時刻は(start+end)/(2*8000)。全RMS値を-6dBFSとすればlow_intervals空、low_total_seconds/low_fraction=0である。pitch frameを0.03/0.04/0.05秒の同一100Hzにすれば全分位100・valid_fraction=1・Complete、全Missing(Unvoiced)なら各Hz集計Missing(Unvoiced)・valid_fraction=0・Partialとなる。Report.validateをfixture前提として呼び、期待する採否/値/順序は別の手書きoracleとする。rate/chを変えるcaseはrun/Trial/Reportの関連値も整合させる。単一fieldだけを壊して比較差のfixtureと誤称しない。

shared importは `practice_history::compare::{...}` を使う。root targetでは `wordweave5::audio_history::{load_comparison,...}` と `practice_history::compare` を明示してmodule衝突を検出する。新test名・件数は作者が作成後 `-- --list` で固定する。

## 7. 所有・handoff・残リスク

I7-coreは `tools/practice-history/src/compare.rs` とlib.rsのmodule宣言、独立作者の `tools/practice-history/tests/compare.rs` の3file。coreの独立Pre/RED→実装→runner→Post後に署名を固定する。I7-hostは既定の `src/audio_history/compare.rs`、audio_history.rsの接合、独立 `tests/audio_history_compare.rs` に、上記closure.rsのvisibilityと累積予算の観測field/accessor/記録だけを加えた4fileをplannerへ提案する。これは所有追加の確定ではなく、親/plannerの限定deltaと独立設計確認を待つ。同checkoutでhost buildがcoreを読んでいる間はcoreを編集しない。モデル/effort・品質gateは変更しない。

検証コマンドと独立runner/Postは [planner](save-resume-plan.md) I7節を維持する。本書は文書の相対リンク・空白・型の既存定義との照合だけを対象とし、Rust署名のコンパイル確認は独立作者のscaffold/実装工程で行う。

残リスクは、hostの限定内部API所有delta、個別上限と累積予算停止/累積再読費用の混同、public DTOの構造成功をhash検証成功と誤認すること、source/identity/duplicateの未知状態をUIで消すことである。所有はplanner、検証は境界と適合試験、未知状態は型付き理由とI8受入へ引き継ぐ。Q1〜4の将来規約、別host適合実装、保存/復元/UI/native受入は本書の完成やcore試験成功では完了しない。日本語配置・ボタン両軸中央揃え・縮尺・狭幅の新UI設計は本単位に存在せず、I8でwordweave-egui-uiを適用する。
