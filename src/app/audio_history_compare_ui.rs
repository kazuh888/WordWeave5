//! Numeric comparison and the selected report's elapsed-time plots.
use std::collections::BTreeSet;

use acoustic_analysis::{MissingReason, SampleValue, TimeInterval, TimedValue};
use eframe::egui::{self, pos2, vec2, Align, Align2, FontId, Pos2, Rect, Sense, Stroke, Ui};
use wordweave5::audio_history::{
    compare::{ComparisonValues, Condition, ExclusionReason},
    jobs::{HistoryDetail, HistoryRow, HistoryViewModel},
    AnalysisRunState, RootRef, RunId, TrialId,
};

use super::{
    audio_history_ui::Action,
    controls::{Button, UiControls},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Metric {
    F0,
    F0P10,
    F0P90,
    F0Valid,
    Rms,
    Duration,
    LowSeconds,
    LowFraction,
}

impl Metric {
    const TABLE: [Self; 8] = [
        Self::F0,
        Self::F0P10,
        Self::F0P90,
        Self::F0Valid,
        Self::Rms,
        Self::Duration,
        Self::LowSeconds,
        Self::LowFraction,
    ];
    const GRAPHS: [Self; 5] = [
        Self::F0,
        Self::Rms,
        Self::Duration,
        Self::LowSeconds,
        Self::LowFraction,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::F0 => "基本周波数の中央値",
            Self::F0P10 => "基本周波数の10パーセンタイル",
            Self::F0P90 => "基本周波数の90パーセンタイル",
            Self::F0Valid => "基本周波数の有効割合",
            Self::Rms => "信号レベル（RMS）",
            Self::Duration => "録音全長",
            Self::LowSeconds => "低エネルギー候補の合計時間",
            Self::LowFraction => "低エネルギー候補の割合",
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Self::F0 | Self::F0P10 | Self::F0P90 => "Hz",
            Self::F0Valid | Self::LowFraction => "%",
            Self::Rms => "dBFS",
            Self::Duration | Self::LowSeconds => "秒",
        }
    }

    fn sample(self, values: &ComparisonValues) -> SampleValue {
        match self {
            Self::F0 => values.f0_median_hz.clone(),
            Self::F0P10 => values.f0_p10_hz.clone(),
            Self::F0P90 => values.f0_p90_hz.clone(),
            Self::F0Valid => values.f0_valid_fraction.clone(),
            Self::Rms => values.rms_dbfs.clone(),
            Self::Duration => SampleValue::Finite(values.duration_seconds),
            Self::LowSeconds => SampleValue::Finite(values.low_seconds),
            Self::LowFraction => SampleValue::Finite(values.low_fraction),
        }
    }

    fn display_value(self, value: f64) -> f64 {
        if self.unit() == "%" {
            value * 100.0
        } else {
            value
        }
    }
}

struct MetricCell {
    metric: Metric,
    value: SampleValue,
    text: String,
}

impl MetricCell {
    fn new(metric: Metric, values: &ComparisonValues) -> Self {
        let value = match metric.sample(values) {
            SampleValue::Finite(raw) if !metric.display_value(raw).is_finite() => {
                SampleValue::Missing(MissingReason::InvalidOutput)
            }
            value => value,
        };
        let text = match value {
            SampleValue::Finite(raw) => {
                let displayed = metric.display_value(raw);
                format!("{displayed:.2} {}", metric.unit())
            }
            SampleValue::DigitalSilence => String::from("デジタル無音"),
            SampleValue::Missing(reason) => missing(reason).to_owned(),
        };
        Self {
            metric,
            value,
            text,
        }
    }

    fn raw(&self) -> Option<f64> {
        match self.value {
            SampleValue::Finite(value) => Some(value),
            _ => None,
        }
    }
}

fn missing(reason: MissingReason) -> &'static str {
    match reason {
        MissingReason::Unvoiced => "無声",
        MissingReason::TooShort => "音声が短いため測定できません",
        MissingReason::BackendUnavailable => "解析に必要な機能を利用できません",
        MissingReason::BackendFailed => "測定処理に失敗しました",
        MissingReason::InvalidOutput => "測定結果が不正です",
    }
}

struct MetricRow<'a> {
    order: usize,
    trial: &'a TrialId,
    run: &'a RunId,
    utc_millis: i64,
    partial: bool,
    cells: [MetricCell; 8],
}

impl<'a> MetricRow<'a> {
    fn new(order: usize, row: &'a HistoryRow) -> Option<Self> {
        let values = row.summary.values.as_ref()?;
        Some(Self {
            order,
            trial: &row.target.id,
            run: row.summary.selected_run.as_ref()?,
            utc_millis: row.summary.performed_at?.utc_millis,
            partial: row.summary.run_state == Some(AnalysisRunState::Partial),
            cells: Metric::TABLE.map(|metric| MetricCell::new(metric, values)),
        })
    }

    fn cell(&self, metric: Metric) -> &MetricCell {
        &self.cells[metric as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Surface {
    Table,
    Selected,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Track {
    Pitch,
    Rms,
}

const TABLE_PAGE_ROWS: usize = 16;
const POINT_HIT_SIDE: f32 = 18.0;

#[derive(Clone, PartialEq, Eq)]
struct Overlap {
    metric: Metric,
    candidates: Vec<(TrialId, RunId)>,
}

#[derive(Clone, Default)]
struct ViewState {
    root: Option<RootRef>,
    series: Option<egui::Id>,
    overlap: Option<Overlap>,
    table_page: usize,
}

pub(super) fn draw_comparison(
    ui: &mut Ui,
    view: &HistoryViewModel,
    detail: Option<&HistoryDetail>,
    offset_minutes: i16,
) -> Option<Action> {
    #[cfg(test)]
    test_support::clear(ui.ctx());
    let state_id = ui.make_persistent_id("history-comparison-display");
    let mut state = ui
        .ctx()
        .data(|data| data.get_temp::<ViewState>(state_id))
        .unwrap_or_default();
    if state.root != view.root {
        state = ViewState {
            root: view.root.clone(),
            ..Default::default()
        };
    }
    // Keep the full I7 order index on every visible row, including a gap where a
    // period filter hid one of the original adjacent trials.
    let visible: BTreeSet<_> = view.visible_points.iter().collect();
    let rows: Vec<_> = view
        .points
        .iter()
        .enumerate()
        .filter(|(_, id)| visible.contains(id))
        .filter_map(|(order, id)| MetricRow::new(order, view.rows.get(id)?))
        .collect();
    let root = view
        .root
        .as_ref()
        .map(|root| root.as_blob().sha256.as_str());
    let series = rows.iter().fold(
        egui::Id::new((root, view.display_generation, offset_minutes)),
        |series, row| series.with((row.trial.as_str(), row.run.as_str())),
    );
    if state.series != Some(series) {
        state.series = Some(series);
        state.overlap = None;
    }
    let Some(offset) = chrono::FixedOffset::east_opt(i32::from(offset_minutes) * 60) else {
        ui.heading("数値の変化");
        ui.strong("練習日時の表示時差を確認できません。");
        return None;
    };
    let detail = detail.filter(|detail| {
        Some(&detail.key.root) == view.root.as_ref()
            && view
                .rows
                .get(&detail.key.target.id)
                .is_some_and(|row| row.target == detail.key.target)
    });
    let action = ui
        .push_id(("history-comparison", series), |ui| {
            let mut action = None;
            ui.heading("数値の変化");
            ui.label(format!(
                "比較点　表示期間 {}件 / 全期間 {}件",
                view.visible_points.len(),
                view.totals.points
            ));
            if view.baseline.is_none() {
                ui.label("比較の基準を選択してください。");
            } else if rows.is_empty() {
                ui.label("表示期間に該当する比較点は0件です。");
            }
            if !rows.is_empty() {
                ui.label(format!("練習日時（UTC{}）", offset));
                graphs(ui, &rows, offset, &mut state, &mut action);
                if let Some(Action::Open(trial)) = &action {
                    if let Some(index) = rows.iter().position(|row| row.trial == trial) {
                        state.table_page = index / TABLE_PAGE_ROWS;
                    }
                }
                table(
                    ui,
                    &rows,
                    offset,
                    detail,
                    &mut state.table_page,
                    &mut action,
                );
            }
            if let Some(detail) = detail {
                selected(ui, view, &rows, detail);
            }
            exclusions(ui, view);
            action
        })
        .inner;
    ui.ctx().data_mut(|data| data.insert_temp(state_id, state));
    action
}

fn date_label(millis: i64, offset: chrono::FixedOffset) -> String {
    chrono::DateTime::from_timestamp_millis(millis)
        .map(|time| {
            time.with_timezone(&offset)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| String::from("日時を表示できません"))
}

fn trial_label(row: &MetricRow<'_>, offset: chrono::FixedOffset) -> String {
    let id = row.trial.as_str();
    let suffix = id.get(id.len().saturating_sub(12)..).unwrap_or(id);
    format!("{}　試行 …{suffix}", date_label(row.utc_millis, offset))
}

fn row_button(
    ui: &mut Ui,
    key: &'static str,
    row: &MetricRow<'_>,
    text: String,
    action: &mut Option<Action>,
) {
    let response = ui
        .push_id((key, row.trial.as_str(), row.run.as_str()), |ui| {
            ui.add(Button::new(text).wrap())
        })
        .inner;
    reveal_focused_control(ui, &response);
    if response.clicked() {
        *action = Some(Action::Open(row.trial.clone()));
    }
    #[cfg(test)]
    super::audio_history_ui::test_support::record(
        ui,
        key,
        &response,
        Some(row.trial),
        Some(row.run),
        None,
    );
}

fn reveal_focused_control(ui: &Ui, response: &egui::Response) {
    let ctx = ui.ctx();
    let visible_id = response.id.with("comparison-focus-visible");
    let shown = ctx
        .data(|data| data.get_temp::<bool>(visible_id))
        .unwrap_or(false);
    if !response.has_focus() {
        if shown {
            ctx.data_mut(|data| data.remove::<bool>(visible_id));
        }
        return;
    }
    let viewport = ui.clip_rect().intersect(ctx.screen_rect());
    if viewport.contains_rect(response.rect) {
        if !shown {
            ctx.data_mut(|data| data.insert_temp(visible_id, true));
        }
    } else if !response.clicked()
        && (!shown || response.gained_focus())
        && response.rect.height() < viewport.height()
    {
        response.scroll_to_me_animation(Some(Align::Center), egui::style::ScrollAnimation::none());
        ctx.request_discard("reveal focused audio history comparison control");
    }
}

fn table(
    ui: &mut Ui,
    rows: &[MetricRow<'_>],
    offset: chrono::FixedOffset,
    detail: Option<&HistoryDetail>,
    page: &mut usize,
    action: &mut Option<Action>,
) {
    ui.heading("数値表");
    let page_count = rows.len().div_ceil(TABLE_PAGE_ROWS);
    *page = (*page).min(page_count.saturating_sub(1));
    if page_count > 1 {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(*page > 0, Button::new("前のページ"))
                .clicked()
            {
                *page -= 1;
            }
            ui.label(format!("{} / {}", *page + 1, page_count));
            if ui
                .add_enabled(*page + 1 < page_count, Button::new("次のページ"))
                .clicked()
            {
                *page += 1;
            }
        });
    }
    for row in rows
        .iter()
        .skip(*page * TABLE_PAGE_ROWS)
        .take(TABLE_PAGE_ROWS)
    {
        ui.separator();
        let current = detail.is_some_and(|detail| {
            &detail.key.target.id == row.trial && detail.key.analysis.as_ref() == Some(row.run)
        });
        let mut label = trial_label(row, offset);
        if current {
            label.push_str("（表示中）");
        }
        row_button(ui, "history-compare-row", row, label, action);
        row_identity(ui, row);
        draw_cells(ui, row, Surface::Table);
    }
}

fn row_identity(ui: &mut Ui, row: &MetricRow<'_>) {
    ui.label(format!("試行 {}", row.trial.as_str()));
    ui.label(format!("解析版 {}", row.run.as_str()));
    if row.partial {
        ui.label("部分結果");
    }
}

fn draw_cells(ui: &mut Ui, row: &MetricRow<'_>, surface: Surface) {
    let column = |ui: &mut Ui, cells: &[MetricCell]| {
        for cell in cells {
            ui.horizontal_wrapped(|ui| {
                ui.label(cell.metric.label());
                ui.strong(&cell.text);
            });
            #[cfg(test)]
            test_support::cell(ui, row, cell, surface);
        }
    };
    #[cfg(not(test))]
    let _ = surface;
    if ui.available_width() >= 630.0 {
        ui.columns(2, |columns| {
            column(&mut columns[0], &row.cells[..4]);
            column(&mut columns[1], &row.cells[4..]);
        });
    } else {
        column(ui, &row.cells);
    }
}

fn selected(ui: &mut Ui, view: &HistoryViewModel, rows: &[MetricRow<'_>], detail: &HistoryDetail) {
    ui.heading("選択した解析版");
    let id = &detail.key.target.id;
    if let Some(row) = rows
        .iter()
        .find(|row| row.trial == id && detail.key.analysis.as_ref() == Some(row.run))
    {
        row_identity(ui, row);
        draw_cells(ui, row, Surface::Selected);
    } else if let Some(row) = view
        .rows
        .get(id)
        .filter(|row| {
            row.target == detail.key.target && row.summary.selected_run == detail.key.analysis
        })
        .and_then(|row| MetricRow::new(0, row))
    {
        row_identity(ui, &row);
        draw_cells(ui, &row, Surface::Selected);
    } else {
        match &detail.analysis {
            Some(Err(_)) => {
                ui.label("選択した解析版は読取不能です。");
            }
            Some(Ok(analysis)) if analysis.result.is_none() => {
                ui.label("選択した解析版に結果がありません。");
            }
            None => {
                ui.label("解析版を選択してください。");
            }
            _ => {}
        }
    }
    if let Some(report) = detail
        .analysis
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .filter(|analysis| detail.key.analysis.as_ref() == Some(&analysis.run.id))
        .and_then(|analysis| analysis.result.as_ref())
    {
        let measures = &report.measures;
        if measures.duration_seconds.is_finite() && measures.duration_seconds > 0.0 {
            ui.label("録音先頭からの経過（秒）");
            let end = measures.duration_seconds;
            track(ui, Track::Pitch, Metric::F0, &measures.pitch.frames, end);
            track(ui, Track::Rms, Metric::Rms, &measures.rms_frames, end);
            intervals(ui, &measures.low_intervals, end);
        }
    }
}

#[derive(Clone, Copy)]
struct Scale {
    x: (f64, f64),
    y: (f64, f64),
    rect: Rect,
}

impl Scale {
    fn position(self, x: f64, y: f64) -> Pos2 {
        self.rect.clamp(pos2(
            self.rect.left() + self.rect.width() * ((x - self.x.0) / (self.x.1 - self.x.0)) as f32,
            self.rect.bottom()
                - self.rect.height() * ((y - self.y.0) / (self.y.1 - self.y.0)) as f32,
        ))
    }
}

fn chart_area(ui: &mut Ui, sense: Sense) -> (egui::Response, egui::Painter, Rect) {
    let (response, painter) = ui.allocate_painter(vec2(ui.available_width(), 132.0), sense);
    let scroll = ui.spacing().scroll;
    // A floating scrollbar can cover the content and expand when hovered. Its
    // interaction radius must stay outside the entire last point's hit area.
    let right_gutter = scroll.bar_width
        + scroll.bar_outer_margin
        + ui.style().interaction.interact_radius
        + POINT_HIT_SIDE / 2.0
        + 1.0;
    let right = (response.rect.right().min(ui.clip_rect().right()) - right_gutter)
        .max(response.rect.left());
    let plot_width = right - response.rect.left();
    let area = Rect::from_min_max(
        response.rect.min + vec2(66.0_f32.min(plot_width * 0.32), 9.0),
        pos2(right, response.rect.bottom() - 26.0),
    );
    (response, painter, area)
}

fn axes(
    ui: &Ui,
    painter: &egui::Painter,
    scale: Scale,
    label: &str,
    x_labels: [&str; 2],
) -> Vec<String> {
    let outline = Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.fg_stroke.color);
    let text_color = ui.visuals().text_color();
    let font = FontId::proportional(11.0);
    let labels = [
        format!("{:.1} {label}", scale.y.0),
        format!("{:.1} {label}", scale.y.1),
    ];
    for (y, value) in [
        (scale.rect.bottom(), &labels[0]),
        (scale.rect.top(), &labels[1]),
    ] {
        painter.line_segment(
            [pos2(scale.rect.left(), y), pos2(scale.rect.right(), y)],
            outline,
        );
        painter.text(
            pos2(scale.rect.left() - 4.0, y),
            Align2::RIGHT_CENTER,
            value,
            font.clone(),
            text_color,
        );
    }
    painter.line_segment([scale.rect.left_top(), scale.rect.left_bottom()], outline);
    painter.text(
        scale.rect.left_bottom() + vec2(0.0, 4.0),
        Align2::LEFT_TOP,
        x_labels[0],
        font.clone(),
        text_color,
    );
    painter.text(
        scale.rect.right_bottom() + vec2(0.0, 4.0),
        Align2::RIGHT_TOP,
        x_labels[1],
        font,
        text_color,
    );
    [
        labels[0].clone(),
        labels[1].clone(),
        x_labels[0].to_owned(),
        x_labels[1].to_owned(),
    ]
    .into()
}

fn y_domain(metric: Metric, values: impl Iterator<Item = f64>) -> (f64, f64) {
    let (min, max) = values.fold((0.0_f64, 0.0_f64), |(min, max), value| {
        (min.min(value), max.max(value))
    });
    match metric {
        Metric::Rms => (min.min(-1.0), 0.0),
        Metric::F0Valid | Metric::LowFraction => (0.0, 100.0),
        _ => (min, max.max(1.0)),
    }
}

fn f0_range(row: &MetricRow<'_>) -> Option<(f64, f64)> {
    let low = row.cell(Metric::F0P10).raw()?;
    let high = row.cell(Metric::F0P90).raw()?;
    Some((low, high))
}

fn graphs(
    ui: &mut Ui,
    rows: &[MetricRow<'_>],
    offset: chrono::FixedOffset,
    state: &mut ViewState,
    action: &mut Option<Action>,
) {
    let first = rows.first().expect("nonempty chart").utc_millis;
    let last = rows.last().expect("nonempty chart").utc_millis;
    let x = if first == last {
        (first as f64 - 1_800_000.0, last as f64 + 1_800_000.0)
    } else {
        (first as f64, last as f64)
    };
    let tick = |x| {
        chrono::DateTime::from_timestamp_millis(x as i64)
            .map(|time| {
                time.with_timezone(&offset)
                    .format("%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|| String::from("日時不明"))
    };
    let labels = [tick(x.0), tick(x.1)];
    for metric in Metric::GRAPHS {
        ui.push_id(metric, |ui| {
            ui.strong(metric.label());
            graph(
                ui,
                metric,
                rows,
                x,
                [&labels[0], &labels[1]],
                offset,
                &mut state.overlap,
                action,
            );
        });
    }
}

fn comparison_ink(ui: &Ui) -> egui::Color32 {
    if ui.visuals().dark_mode {
        egui::Color32::from_rgb(128, 190, 240)
    } else {
        super::ux::ACCENT
    }
}

#[allow(clippy::too_many_arguments)]
fn graph(
    ui: &mut Ui,
    metric: Metric,
    rows: &[MetricRow<'_>],
    x: (f64, f64),
    labels: [&str; 2],
    offset: chrono::FixedOffset,
    overlap: &mut Option<Overlap>,
    action: &mut Option<Action>,
) {
    let (response, painter, rect) = chart_area(ui, Sense::click());
    #[cfg(test)]
    test_support::graph_response(ui, metric, &response);
    let values = rows
        .iter()
        .filter_map(|row| row.cell(metric).raw())
        .map(|v| metric.display_value(v));
    let ranges = rows
        .iter()
        .filter_map(|row| (metric == Metric::F0).then(|| f0_range(row)).flatten())
        .flat_map(|(low, high)| [low, high]);
    let scale = Scale {
        x,
        y: y_domain(metric, values.chain(ranges)),
        rect,
    };
    let tick_labels = axes(ui, &painter, scale, metric.unit(), labels);
    #[cfg(test)]
    test_support::axis(ui, metric, scale, tick_labels);
    #[cfg(not(test))]
    let _ = tick_labels;
    let mut previous: Option<(&MetricRow<'_>, Pos2)> = None;
    let mut hits = Vec::new();
    let series_color = comparison_ink(ui);
    let range_stroke = Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.fg_stroke.color);
    for row in rows {
        let utc = row.utc_millis as f64;
        if metric == Metric::F0 {
            if let Some((low, high)) = f0_range(row) {
                let segment = [scale.position(utc, low), scale.position(utc, high)];
                painter.line_segment(segment, range_stroke);
                #[cfg(test)]
                test_support::range(ui, row, low, high, segment);
            }
        }
        let Some(raw) = row.cell(metric).raw() else {
            previous = None;
            continue;
        };
        let position = scale.position(utc, metric.display_value(raw));
        if let Some((prev_row, prev_pos)) = previous.filter(|(prev, _)| prev.order + 1 == row.order)
        {
            let segment = [prev_pos, position];
            painter.line_segment(segment, Stroke::new(1.5_f32, series_color));
            #[cfg(test)]
            test_support::link(ui, metric, prev_row, row, segment);
            #[cfg(not(test))]
            let _ = prev_row;
        }
        painter.circle_filled(position, 3.0, series_color);
        let hit_rect = Rect::from_center_size(position, egui::Vec2::splat(POINT_HIT_SIDE))
            .intersect(response.rect);
        hits.push((row, hit_rect));
        #[cfg(test)]
        test_support::point(ui, metric, row, raw, position, hit_rect);
        previous = Some((row, position));
    }
    if response.clicked() {
        if let Some(position) = response.interact_pointer_pos() {
            let clicked: Vec<_> = hits
                .iter()
                .filter(|(_, rect)| rect.contains(position))
                .map(|(row, _)| *row)
                .collect();
            match clicked.as_slice() {
                [row] => {
                    *action = Some(Action::Open(row.trial.clone()));
                    *overlap = None;
                }
                [] => {
                    *overlap = None;
                }
                rows => {
                    *overlap = Some(Overlap {
                        metric,
                        candidates: rows
                            .iter()
                            .map(|row| (row.trial.clone(), row.run.clone()))
                            .collect(),
                    });
                }
            }
        }
    }
    if let Some(selection) = overlap
        .as_ref()
        .filter(|selection| selection.metric == metric)
    {
        ui.label("重なった点から試行を選択");
        for (trial, run) in &selection.candidates {
            if let Some(row) = rows.iter().find(|row| row.trial == trial && row.run == run) {
                row_button(
                    ui,
                    "history-compare-candidate",
                    row,
                    trial_label(row, offset),
                    action,
                );
            }
        }
    }
}

fn track(ui: &mut Ui, track: Track, metric: Metric, frames: &[TimedValue], end: f64) {
    ui.label(if track == Track::Pitch {
        "基本周波数"
    } else {
        metric.label()
    });
    let (_, painter, rect) = chart_area(ui, Sense::hover());
    let domain = y_domain(
        metric,
        frames.iter().filter_map(|frame| match frame.value {
            SampleValue::Finite(value) if value.is_finite() => Some(value),
            _ => None,
        }),
    );
    let scale = Scale {
        x: (0.0, end),
        y: domain,
        rect,
    };
    axes(
        ui,
        &painter,
        scale,
        metric.unit(),
        ["0", &format!("{end:.2} 秒")],
    );
    let color = comparison_ink(ui);
    let mut previous = None;
    for frame in frames {
        let SampleValue::Finite(value) = frame.value else {
            previous = None;
            continue;
        };
        if !value.is_finite() || !(0.0..=end).contains(&frame.time_seconds) {
            previous = None;
            continue;
        }
        let position = scale.position(frame.time_seconds, value);
        if let Some(from) = previous {
            painter.line_segment([from, position], Stroke::new(1.0_f32, color));
        }
        painter.circle_filled(position, 1.5, color);
        #[cfg(test)]
        test_support::track_point(ui, track, frame.time_seconds, value, position);
        #[cfg(not(test))]
        let _ = track;
        previous = Some(position);
    }
    if !frames
        .iter()
        .any(|frame| matches!(frame.value, SampleValue::Finite(value) if value.is_finite()))
    {
        if let Some(frame) = frames.first() {
            match frame.value {
                SampleValue::DigitalSilence => {
                    ui.label("デジタル無音");
                }
                SampleValue::Missing(reason) => {
                    ui.label(missing(reason));
                }
                _ => {}
            }
        } else {
            ui.label("表示できる測定値がありません。");
        }
    }
}

fn intervals(ui: &mut Ui, intervals: &[TimeInterval], end: f64) {
    ui.label("低エネルギー候補の区間");
    let (response, painter) = ui.allocate_painter(vec2(ui.available_width(), 39.0), Sense::hover());
    let area = response.rect.shrink2(vec2(6.0, 6.0));
    let left = area.left();
    let bottom = area.bottom() - 10.0;
    let color = ui.visuals().text_color();
    let fill = comparison_ink(ui);
    painter.line_segment(
        [pos2(left, bottom), pos2(area.right(), bottom)],
        Stroke::new(1.0_f32, color),
    );
    let visible_intervals = intervals.iter().filter(|interval| {
        interval.start_seconds >= 0.0
            && interval.end_seconds > interval.start_seconds
            && interval.end_seconds <= end
    });
    for interval in visible_intervals.clone() {
        let x = |time| left + area.width() * (time / end) as f32;
        let rect = Rect::from_min_max(
            pos2(x(interval.start_seconds), area.top()),
            pos2(x(interval.end_seconds), bottom),
        );
        painter.rect_filled(rect, 2.0, fill);
        #[cfg(test)]
        test_support::track_interval(ui, interval, rect);
    }
    let font = FontId::proportional(11.0);
    painter.text(
        pos2(left, bottom + 2.0),
        Align2::LEFT_TOP,
        "0",
        font.clone(),
        color,
    );
    painter.text(
        pos2(area.right(), bottom + 2.0),
        Align2::RIGHT_TOP,
        format!("{end:.2} 秒"),
        font,
        color,
    );
    if visible_intervals.clone().next().is_none() {
        ui.label("該当区間なし");
    } else {
        let intervals = ui
            .push_id("history-compare-low-intervals", |ui| {
                ui.ww_collapsing("低エネルギー候補の開始・終了", |ui| {
                    for interval in visible_intervals {
                        ui.label(format!(
                            "開始 {:.2} 秒　終了 {:.2} 秒",
                            interval.start_seconds, interval.end_seconds
                        ));
                    }
                })
            })
            .inner;
        reveal_focused_control(ui, &intervals.header_response);
        #[cfg(test)]
        super::audio_history_ui::test_support::record(
            ui,
            "history-compare-low-intervals",
            &intervals.header_response,
            None,
            None,
            None,
        );
    }
}

fn exclusions(ui: &mut Ui, view: &HistoryViewModel) {
    ui.heading(format!("除外　{}件（全期間）", view.excluded_count));
    for (reason, count) in &view.reason_counts {
        ui.label(format!("{}　{count}件", reason_label(*reason)));
    }
    let different = view
        .rows
        .values()
        .filter(|row| {
            row.reasons
                .iter()
                .any(|reason| matches!(reason, ExclusionReason::Different(_)))
        })
        .count();
    if different != 0 {
        ui.label(format!("条件が異なる試行　{different}件"));
    }
    if view.unavailable_trial_count != 0 {
        ui.strong(format!(
            "未読・読取不能の試行　{}件（全期間）",
            view.unavailable_trial_count
        ));
    }
    if view.excluded_count == 0 {
        return;
    }
    ui.ww_collapsing("試行別の除外理由", |ui| {
        for row in view.rows.values().filter(|row| !row.reasons.is_empty()) {
            ui.label(row.target.id.as_str());
            ui.label(
                row.reasons
                    .iter()
                    .map(|reason| reason_label(*reason))
                    .collect::<Vec<_>>()
                    .join("、"),
            );
        }
    });
}

fn reason_label(reason: ExclusionReason) -> String {
    use ExclusionReason::*;
    match reason {
        ReferenceAudio => "参考音声",
        Trashed => "ごみ箱",
        RunNotSelected => "解析版が未選択",
        AnalysisUnavailable => "解析結果を読取不能",
        AnalysisRunning => "解析中",
        AnalysisFailed => "解析失敗",
        AnalysisCancelled => "解析取消し",
        AnalysisTimedOut => "解析時間超過",
        AnalysisInterrupted => "解析中断",
        MatchUnconfirmed => "読上げ文の一致が未確認",
        MatchMismatch => "読上げ文が不一致",
        MatchConflict => "一致判定の根拠が競合",
        EvidenceUnavailable => "一致判定の根拠を読取不能",
        ReferenceSourceUnresolved => "参照元を確認できない",
        AmbiguousDuplicate => "同一音声の練習が未確認",
        DuplicateScopeIncomplete => "重複の照合範囲に未読あり",
        NoCohortSelected => "比較の基準が未選択",
        Unknown(condition) => return format!("条件不明（{}）", condition_label(condition)),
        Different(condition) => return format!("条件相違（{}）", condition_label(condition)),
    }
    .into()
}

fn condition_label(condition: Condition) -> &'static str {
    use Condition::*;
    match condition {
        ReferenceText => "固定例文",
        ReferenceVersion => "例文の版",
        ReferenceSource => "参照元",
        Goal => "目標",
        Library => "解析ライブラリ",
        Metrics => "指標の版",
        Profile => "解析設定",
        Preprocessing => "前処理",
        Engine => "解析エンジン",
        EngineBinary => "エンジン実行版",
        EngineScript => "解析スクリプト",
        Decoder => "デコーダ",
        DecoderBinary => "デコーダ実行版",
        Format => "音声形式",
        Rate => "サンプルレート",
        Channels => "チャンネル数",
        CaptureConfirmation => "収録条件の確認",
        Device => "録音機器",
        Distance => "録音距離",
        Gain => "入力設定",
        Environment => "録音環境",
    }
}

#[cfg(test)]
pub(super) mod test_support {
    use super::{MetricCell, MetricRow, Scale};
    use acoustic_analysis::{SampleValue, TimeInterval};
    use eframe::egui::{Context, Id, Pos2, Rect, Ui};
    use wordweave5::audio_history::{RunId, TrialId};

    pub(in crate::app) use super::{Metric, Surface, Track};

    #[derive(Clone, Default)]
    pub(in crate::app) struct Frame {
        pub points: Vec<Point>,
        pub graph_responses: Vec<GraphResponse>,
        pub links: Vec<Link>,
        pub ranges: Vec<Range>,
        pub axes: Vec<Axis>,
        pub cells: Vec<Cell>,
        pub track_points: Vec<TrackPoint>,
        pub track_intervals: Vec<TrackInterval>,
    }

    #[derive(Clone, Debug)]
    pub(in crate::app) struct GraphResponse {
        pub metric: Metric,
        pub rect: Rect,
        pub clip: Rect,
        pub hovered: bool,
        pub clicked: bool,
        pub pointer: Option<Pos2>,
    }

    #[derive(Clone)]
    pub(in crate::app) struct Point {
        pub metric: Metric,
        pub trial: TrialId,
        pub run: RunId,
        pub utc_millis: i64,
        pub value: f64,
        pub position: Pos2,
        pub hit_rect: Rect,
    }

    #[derive(Clone)]
    pub(in crate::app) struct Link {
        pub metric: Metric,
        pub from: TrialId,
        pub to: TrialId,
        pub segment: [Pos2; 2],
    }

    #[derive(Clone)]
    pub(in crate::app) struct Range {
        pub trial: TrialId,
        pub from_hz: f64,
        pub to_hz: f64,
        pub segment: [Pos2; 2],
    }

    #[derive(Clone)]
    pub(in crate::app) struct Axis {
        pub metric: Metric,
        pub x_min: f64,
        pub x_max: f64,
        pub y_min: f64,
        pub y_max: f64,
        pub unit: &'static str,
        pub rect: Rect,
        pub tick_labels: Vec<String>,
    }

    #[derive(Clone)]
    pub(in crate::app) struct Cell {
        pub surface: Surface,
        pub metric: Metric,
        pub trial: TrialId,
        pub run: RunId,
        pub text: String,
        pub unit: &'static str,
        pub value: SampleValue,
    }

    #[derive(Clone)]
    pub(in crate::app) struct TrackPoint {
        pub track: Track,
        pub seconds: f64,
        pub value: f64,
        pub position: Pos2,
    }

    #[derive(Clone)]
    pub(in crate::app) struct TrackInterval {
        pub start_seconds: f64,
        pub end_seconds: f64,
        pub rect: Rect,
    }

    fn frame_id() -> Id {
        Id::new("audio-history-comparison-paint")
    }

    pub(in crate::app) fn clear(ctx: &Context) {
        ctx.data_mut(|data| data.remove::<Frame>(frame_id()));
    }

    pub(in crate::app) fn capture(ctx: &Context) -> Frame {
        ctx.data(|data| data.get_temp(frame_id()).unwrap_or_default())
    }

    fn record(ui: &Ui, add: impl FnOnce(&mut Frame)) {
        ui.ctx()
            .data_mut(|data| add(data.get_temp_mut_or_default(frame_id())));
    }

    pub(super) fn graph_response(ui: &Ui, metric: Metric, response: &eframe::egui::Response) {
        let graph = GraphResponse {
            metric,
            rect: response.rect,
            clip: ui.clip_rect(),
            hovered: response.hovered(),
            clicked: response.clicked(),
            pointer: response.interact_pointer_pos(),
        };
        record(ui, |frame| frame.graph_responses.push(graph));
    }

    pub(super) fn cell(ui: &Ui, row: &MetricRow<'_>, cell: &MetricCell, surface: Surface) {
        record(ui, |frame| {
            frame.cells.push(Cell {
                surface,
                metric: cell.metric,
                trial: row.trial.clone(),
                run: row.run.clone(),
                text: cell.text.clone(),
                unit: cell.metric.unit(),
                value: cell.value.clone(),
            })
        });
    }

    pub(super) fn point(
        ui: &Ui,
        metric: Metric,
        row: &MetricRow<'_>,
        value: f64,
        position: Pos2,
        hit_rect: Rect,
    ) {
        record(ui, |frame| {
            frame.points.push(Point {
                metric,
                trial: row.trial.clone(),
                run: row.run.clone(),
                utc_millis: row.utc_millis,
                value,
                position,
                hit_rect,
            })
        });
    }

    pub(super) fn link(
        ui: &Ui,
        metric: Metric,
        from: &MetricRow<'_>,
        to: &MetricRow<'_>,
        segment: [Pos2; 2],
    ) {
        record(ui, |frame| {
            frame.links.push(Link {
                metric,
                from: from.trial.clone(),
                to: to.trial.clone(),
                segment,
            })
        });
    }

    pub(super) fn range(
        ui: &Ui,
        row: &MetricRow<'_>,
        from_hz: f64,
        to_hz: f64,
        segment: [Pos2; 2],
    ) {
        record(ui, |frame| {
            frame.ranges.push(Range {
                trial: row.trial.clone(),
                from_hz,
                to_hz,
                segment,
            })
        });
    }

    pub(super) fn axis(ui: &Ui, metric: Metric, scale: Scale, tick_labels: Vec<String>) {
        record(ui, |frame| {
            frame.axes.push(Axis {
                metric,
                x_min: scale.x.0,
                x_max: scale.x.1,
                y_min: scale.y.0,
                y_max: scale.y.1,
                unit: metric.unit(),
                rect: scale.rect,
                tick_labels,
            })
        });
    }

    pub(super) fn track_point(ui: &Ui, track: Track, seconds: f64, value: f64, position: Pos2) {
        record(ui, |frame| {
            frame.track_points.push(TrackPoint {
                track,
                seconds,
                value,
                position,
            })
        });
    }

    pub(super) fn track_interval(ui: &Ui, interval: &TimeInterval, rect: Rect) {
        record(ui, |frame| {
            frame.track_intervals.push(TrackInterval {
                start_seconds: interval.start_seconds,
                end_seconds: interval.end_seconds,
                rect,
            })
        });
    }
}
