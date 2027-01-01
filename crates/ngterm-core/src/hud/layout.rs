//! The panel's sizing math and the body file the painter reads (upstream's `HudLayout`, `PaneMetrics`,
//! `HudPaneFrame(s)` and `HudPanelSize`): message to a cell box, cell box to the pane percentages the overlay slot
//! understands, and the exact bytes the painter ([`super::painter`], upstream's `hud.sh`) reads.

use std::borrow::Cow;

use unicode_normalization::UnicodeNormalization;

use super::markdown::{self, Run, Style};
use super::{HudPosition, HudSpec, HudSpinner};
use crate::cells;
use crate::model::is_valid_color_hex;

/// Widest content line before wrapping; the frame padding sits outside it.
pub const MAX_COLUMNS: usize = 60;
pub const MAX_SIZE_PERCENT: i64 = 80;
pub const MIN_SIZE_PERCENT: i64 = 10;
/// The variable upstream's painter script found the body file in (an overlay terminal's environment still carries it
/// for a HUD's slot, upstream's `localEnvironment`); the in-process painter is handed the path. Everything an update
/// may change rides in that file's header (see [`rendered_body`]).
pub const FILE_ENV_KEY: &str = "NGTERM_HUD_FILE";
/// Frame padding in cells, on both sides of the content.
pub const HORIZONTAL_PADDING: usize = 2;
pub const VERTICAL_PADDING: usize = 1;
/// Cells the spinner glyph and its trailing space claim beside the text, so turning the spinner on rewraps only a
/// message that the pane's widest panel bounds.
pub const SPINNER_WIDTH: usize = 2;
/// The header's spelling for "no text color": never empty, since the painter word-splits the header.
pub const NO_TEXT_COLOR: &str = "-";

/// Terminal cell and pane dimensions in the frontend's logical pixels (upstream's points). `padding_*` is what a panel is
/// measured with around its grid, per side; zero when unknown.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PaneMetrics {
    pub cell_width: f64,
    pub cell_height: f64,
    pub pane_width: f64,
    pub pane_height: f64,
    pub padding_width: f64,
    pub padding_height: f64,
}

impl PaneMetrics {
    /// Metrics with no terminal padding.
    #[must_use]
    pub fn new(cell_width: f64, cell_height: f64, pane_width: f64, pane_height: f64) -> Self {
        Self {
            cell_width,
            cell_height,
            pane_width,
            pane_height,
            padding_width: 0.0,
            padding_height: 0.0,
        }
    }
}

/// One deck pane host's bounds in its session detail coordinate space.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HudPaneFrame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The live deck frames the pane hosts report; a session keeps the last non-empty ones so a hidden pane's HUD can
/// still update its paint grid.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HudPaneFrames {
    pub left: Option<HudPaneFrame>,
    pub right: Option<HudPaneFrame>,
    /// The session detail area a session-wide HUD is laid out in.
    pub detail: Option<HudPaneFrame>,
}

impl HudPaneFrames {
    /// The right pane's frame when `right`, else the left's (upstream's `subscript(OverlayPane)`).
    #[must_use]
    pub fn pane(&self, right: bool) -> Option<HudPaneFrame> {
        if right { self.right } else { self.left }
    }

    /// Takes every frame `other` has, keeping the rest.
    pub fn merge(&mut self, other: &HudPaneFrames) {
        self.left = other.left.or(self.left);
        self.right = other.right.or(self.right);
        self.detail = other.detail.or(self.detail);
    }
}

/// The panel's share of the pane on each axis, decided together by [`panel_size`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HudPanelSize {
    pub width_percent: i64,
    pub height_percent: i64,
    /// The height the panel is drawn and painted at, in the pixels of [`PaneMetrics`], already capped; `None` for an
    /// unmeasured pane, which falls back to `height_percent`.
    pub height_points: Option<f64>,
}

impl HudPanelSize {
    /// A size with no measured height in pixels.
    #[must_use]
    pub fn new(width_percent: i64, height_percent: i64) -> Self {
        Self {
            width_percent,
            height_percent,
            height_points: None,
        }
    }
}

/// A cell grid: upstream's `(columns: Int, rows: Int)` tuples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Grid {
    pub columns: usize,
    pub rows: usize,
}

/// A markdown body's finished rows and the widest painted row, gutter included (never 0, which the header reserves
/// for plain mode).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownBody {
    pub lines: Vec<String>,
    pub block_width: usize,
}

/// Bounds a width into the range a panel holding its edge margin may take. Every path sizing a live HUD takes
/// [`clamp_size_percent_for`] instead, since a sticky spec may take more.
#[must_use]
pub fn clamp_size_percent(requested: i64) -> i64 {
    requested.clamp(MIN_SIZE_PERCENT, MAX_SIZE_PERCENT)
}

/// The widest `spec`'s panel may be: a sticky panel off center owes no edge margin, so it may span the pane.
#[must_use]
pub fn max_width_percent(spec: &HudSpec) -> i64 {
    if spec.sticky && spec.position != HudPosition::Center {
        100
    } else {
        MAX_SIZE_PERCENT
    }
}

/// Bounds a width for `spec`'s own panel (upstream's `clampSizePercent(_:for:)`).
#[must_use]
pub fn clamp_size_percent_for(requested: i64, spec: &HudSpec) -> i64 {
    requested.clamp(MIN_SIZE_PERCENT, max_width_percent(spec))
}

/// Blank rows above and below the text: one each for a framed panel, none for a frameless one.
fn vertical_padding(spec: &HudSpec) -> usize {
    if spec.frame { VERTICAL_PADDING } else { 0 }
}

fn spinner_gutter(spec: &HudSpec) -> usize {
    if spec.spinner.is_some() { SPINNER_WIDTH } else { 0 }
}

/// The columns the widest character of `spec`'s text takes, which a panel gives it before the spinner and the padding.
fn least_columns(spec: &HudSpec) -> usize {
    let widest = |text: &str| cells::clusters(text).iter().map(|cluster| cluster.cells).max();
    let message = if spec.markdown {
        let lines = markdown::lines(&spec.message);
        lines
            .iter()
            .flat_map(|line| &line.runs)
            .filter_map(|run| widest(&run.text))
            .max()
    } else {
        widest(&spec.message)
    };
    message.max(spec.detail.as_deref().and_then(widest)).unwrap_or(0).max(1)
}

/// The gutter in a panel `columns` wide: none, and no spinner, where it leaves no room for text.
fn panel_gutter(columns: usize, spec: &HudSpec) -> usize {
    let gutter = spinner_gutter(spec);
    if gutter > 0 && columns < gutter + least_columns(spec) {
        0
    } else {
        gutter
    }
}

/// The columns of a panel `columns` wide beside its padding and the spinner's gutter, at least the ones its widest
/// character takes (upstream has no minimum, and its markdown panel is blank there).
fn free_columns(columns: usize, spec: &HudSpec) -> usize {
    match columns.saturating_sub(HORIZONTAL_PADDING * 2 + panel_gutter(columns, spec)) {
        few @ 0..2 => few.max(least_columns(spec).min(columns)),
        free => free,
    }
}

/// The cell box `spec`'s panel needs: the content wrapped at `wrap_columns` plus the frame padding (upstream's
/// `box(for:wrapColumns:)`, which wraps a plain message at [`MAX_COLUMNS`] in any pane).
#[must_use]
pub fn box_for(spec: &HudSpec, wrap_columns: usize) -> Grid {
    let widths: Vec<usize> = if spec.markdown {
        markdown_rows(spec, wrap_columns)
            .iter()
            .map(|row| markdown::width(row))
            .collect()
    } else {
        body_lines(spec, wrap_columns)
            .iter()
            .map(|line| cells::count(line))
            .collect()
    };
    let content = (widths.iter().copied().max().unwrap_or(0) + spinner_gutter(spec)).max(1);
    Grid {
        columns: content + HORIZONTAL_PADDING * 2,
        rows: widths.len().max(1) + vertical_padding(spec) * 2,
    }
}

/// Decides both axes off one [`box_for`]: the caller's `size_percent` reaches the width alone, the height is always
/// measured.
#[must_use]
pub fn panel_size(spec: &HudSpec, pane: &PaneMetrics) -> HudPanelSize {
    let grid = box_for(spec, wrap_columns(spec, pane));
    HudPanelSize {
        width_percent: spec
            .size_percent
            .unwrap_or_else(|| width_percent(grid, pane, max_width_percent(spec))),
        height_percent: height_percent(grid, pane),
        height_points: height_points(grid, pane),
    }
}

/// The width a message wraps at before its panel exists: the text columns of the widest panel this pane allows, at the
/// caller's percent clamped as the store clamps it. [`MAX_COLUMNS`] for an unmeasured pane, and upstream's for every
/// plain message, whose rows a narrower panel breaks inside a word or loses.
#[must_use]
pub fn wrap_columns(spec: &HudSpec, pane: &PaneMetrics) -> usize {
    let widest = HudPanelSize::new(
        spec.size_percent.map_or_else(
            || max_width_percent(spec),
            |percent| clamp_size_percent_for(percent, spec),
        ),
        MAX_SIZE_PERCENT,
    );
    panel_grid(&widest, pane).map_or(MAX_COLUMNS, |grid| text_columns(grid.columns, spec))
}

/// What a panel `columns` wide leaves for text once its padding and the spinner's gutter are taken, bounded by
/// [`MAX_COLUMNS`] but for a markdown message at a width the caller set.
#[must_use]
pub fn text_columns(columns: usize, spec: &HudSpec) -> usize {
    let available = free_columns(columns, spec);
    if spec.markdown && spec.size_percent.is_some() {
        available
    } else {
        available.min(MAX_COLUMNS)
    }
}

/// The share of the pane's width the panel takes: the box's columns plus the terminal padding, clamped into
/// `MIN_SIZE_PERCENT..=max_percent`. An unmeasured pane takes `max_percent`.
#[must_use]
pub fn width_percent(grid: Grid, pane: &PaneMetrics, max_percent: i64) -> i64 {
    let needed = points(grid.columns) * pane.cell_width + pane.padding_width * 2.0;
    percent(needed, pane.pane_width)
        .unwrap_or(max_percent)
        .clamp(MIN_SIZE_PERCENT, max_percent)
}

/// The share of the pane's height the panel takes, measured from the content alone and with no minimum floor (the
/// box already carries its padding rows). An unmeasured pane falls back to [`MIN_SIZE_PERCENT`].
#[must_use]
pub fn height_percent(grid: Grid, pane: &PaneMetrics) -> i64 {
    let needed = points(grid.rows) * pane.cell_height + pane.padding_height * 2.0;
    percent(needed, pane.pane_height).map_or(MIN_SIZE_PERCENT, |measured| measured.clamp(1, MAX_SIZE_PERCENT))
}

/// The same need in pixels under the same cap: what the panel is laid out and painted at. `None` for an unmeasured
/// pane.
#[must_use]
pub fn height_points(grid: Grid, pane: &PaneMetrics) -> Option<f64> {
    if pane.pane_height <= 0.0 || pane.cell_height <= 0.0 {
        return None;
    }
    let needed = points(grid.rows) * pane.cell_height + pane.padding_height * 2.0;
    Some(needed.min(pane.pane_height * float(MAX_SIZE_PERCENT) / 100.0))
}

/// The cell grid the panel itself gets: its width percent of the pane and its height in pixels (the percent only
/// when no height was measured), each less the terminal padding, over one cell, and at least one cell, as the terminal
/// has (upstream gives a panel with no whole cell the grid of its content box). `None` for an unmeasured pane.
#[must_use]
pub fn panel_grid(size: &HudPanelSize, pane: &PaneMetrics) -> Option<Grid> {
    let measured = [pane.cell_width, pane.cell_height, pane.pane_width, pane.pane_height];
    if measured.iter().any(|value| *value <= 0.0 || value.is_nan()) {
        return None;
    }
    let width = pane.pane_width * float(size.width_percent) / 100.0;
    let height = size
        .height_points
        .unwrap_or(pane.pane_height * float(size.height_percent) / 100.0);
    // the size was built from whole cells, and the division can land a hair under the integer
    let slack = 0.001;
    Some(Grid {
        columns: whole_cells((width - pane.padding_width * 2.0) / pane.cell_width + slack),
        rows: whole_cells((height - pane.padding_height * 2.0) / pane.cell_height + slack),
    })
}

/// The grid the body's header carries: the panel's own, or the content box when nothing was measured. `size` must be
/// the effective one the panel took.
#[must_use]
pub fn paint_grid(spec: &HudSpec, size: &HudPanelSize, pane: &PaneMetrics) -> Grid {
    panel_grid(size, pane).unwrap_or_else(|| box_for(spec, MAX_COLUMNS))
}

/// The SGR parameters of a truecolor foreground (`38;2;<r>;<g>;<b>`), or [`NO_TEXT_COLOR`] for no or a malformed
/// color. Parameters only: the painter wraps them in the escape.
#[must_use]
pub fn foreground_sgr(hex: Option<&str>) -> String {
    let Some(hex) = hex.filter(|hex| is_valid_color_hex(hex)) else {
        return NO_TEXT_COLOR.to_owned();
    };
    let digits = hex.strip_prefix('#').unwrap_or(hex);
    let channels: Option<Vec<String>> = (0..3)
        .map(|index| {
            let pair = digits.get(index * 2..index * 2 + 2)?;
            u8::from_str_radix(pair, 16).ok().map(|channel| channel.to_string())
        })
        .collect();
    channels.map_or_else(
        || NO_TEXT_COLOR.to_owned(),
        |channels| format!("38;2;{}", channels.join(";")),
    )
}

/// The bytes written to [`FILE_ENV_KEY`]'s file: a `<columns> <rows> <spinner> <pid> <interval> <textcolor>
/// <blockwidth> [frame...]` header line, then the body. `blockwidth` 0 is plain mode (the wrapped message, one empty
/// line, the wrapped detail, cut to `grid`'s rows with a dimmed `… N more` as the last one); any other is markdown mode,
/// finished rows from [`markdown_body`]. The frames come last, the only variable-length part. `grid` is the panel's own
/// from [`paint_grid`], and one with no column for text beside the spinner shows none; `owner_pid` is the writing
/// process's, which the painter polls so a hard-killed app stops it.
#[must_use]
pub fn rendered_body(spec: &HudSpec, grid: Grid, owner_pid: u32) -> String {
    let interval = spec.spinner.map_or(HudSpinner::STATIC_INTERVAL, HudSpinner::interval);
    let frames: String = spec
        .spinner
        .map(HudSpinner::frames)
        .unwrap_or_default()
        .iter()
        .flat_map(|frame| [" ", frame])
        .collect();
    let (lines, block_width) = if spec.markdown {
        let body = markdown_body(spec, grid);
        (body.lines, body.block_width)
    } else {
        (fitted_lines(spec, grid), 0)
    };
    let spins = panel_gutter(grid.columns, spec) > 0;
    let mut out = format!(
        "{} {} {} {owner_pid} {interval} {} {block_width}{frames}\n",
        grid.columns,
        grid.rows,
        u8::from(spins),
        foreground_sgr(spec.text_color.as_deref()),
    );
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// A markdown spec laid out unclipped: the message's rows at `columns`, then, when a detail is set, a blank row and
/// the detail's rows dimmed.
#[must_use]
pub fn markdown_rows(spec: &HudSpec, columns: usize) -> Vec<Vec<Run>> {
    let mut rows = markdown::rows(&markdown::lines(&spec.message), columns);
    let detail = wrap(spec.detail.as_deref().unwrap_or_default(), columns);
    if !detail.is_empty() {
        rows.push(Vec::new());
        rows.extend(detail.into_iter().map(|line| vec![Run::new(line, Style::DIM)]));
    }
    rows
}

/// The markdown rows wrapped at `grid` less its padding and the spinner's gutter, clipped to what fits (a panel with no
/// row or column beside its padding shows one, where upstream shows none), then every row after the first indented by
/// that gutter (the painter draws the glyph on the first).
#[must_use]
pub fn markdown_body(spec: &HudSpec, grid: Grid) -> MarkdownBody {
    let gutter = panel_gutter(grid.columns, spec);
    let rows = markdown::fitted(
        &markdown_rows(spec, text_columns(grid.columns, spec)),
        free_columns(grid.columns, spec),
        grid.rows.saturating_sub(vertical_padding(spec) * 2).max(1),
    );
    let block_width = (rows.iter().map(|row| markdown::width(row)).max().unwrap_or(0) + gutter).max(1);
    let indent = " ".repeat(gutter);
    let lines = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let prefix = if index > 0 && !row.is_empty() {
                indent.as_str()
            } else {
                ""
            };
            format!("{prefix}{}", markdown::sgr(row))
        })
        .collect();
    MarkdownBody { lines, block_width }
}

/// A plain spec's body in a panel of `grid`: every row when they fit, else the first ones and the row that
/// [`markdown::fitted`] counts the others in. The painter stops at the last line, so a further row would be drawn over
/// that one.
fn fitted_lines(spec: &HudSpec, grid: Grid) -> Vec<String> {
    let columns = text_columns(grid.columns, spec);
    let rows: Vec<Vec<Run>> = body_lines(spec, columns)
        .into_iter()
        .map(|line| vec![Run::new(line, Style::empty())])
        .collect();
    markdown::fitted(&rows, columns, grid.rows)
        .iter()
        .map(|row| markdown::sgr(row))
        .collect()
}

/// A plain spec's body at `columns`: the wrapped message, then one empty line and the wrapped detail when there is one.
#[must_use]
pub fn body_lines(spec: &HudSpec, columns: usize) -> Vec<String> {
    let mut lines = wrap(&spec.message, columns);
    let detail = wrap(spec.detail.as_deref().unwrap_or_default(), columns);
    if detail.is_empty() {
        return lines;
    }
    if !lines.is_empty() {
        lines.push(String::new());
    }
    lines.extend(detail);
    lines
}

/// Breaks `text` into lines of at most `columns` cells, a newline being a hard break, splitting a word longer than
/// the line between two characters. Blank lines are dropped, which keeps the single empty line in [`rendered_body`]
/// unambiguous. The text is precomposed first, as [`text_length`] counts it.
#[must_use]
pub fn wrap(text: &str, columns: usize) -> Vec<String> {
    let width = columns.max(1);
    let precomposed: String = text.nfc().collect();
    let mut lines = Vec::new();
    let text = fitting(&precomposed, width);
    for paragraph in text.split('\n').filter(|paragraph| !paragraph.is_empty()) {
        let mut current = String::new();
        for chunk in paragraph.split(' ').filter(|chunk| !chunk.is_empty()) {
            let mut word = chunk;
            while cells::count(word) > width {
                if !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                }
                let (row, rest) = word.split_at(cells::row(word, width).len());
                lines.push(row.to_owned());
                word = rest;
            }
            if word.is_empty() {
                continue;
            }
            if current.is_empty() {
                word.clone_into(&mut current);
            } else if cells::count(&current) + 1 + cells::count(word) <= width {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(std::mem::replace(&mut current, word.to_owned()));
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    lines
}

/// `text` with an ellipsis for each character wider than a row of `width` cells.
fn fitting(text: &str, width: usize) -> Cow<'_, str> {
    if width > 1 {
        return Cow::Borrowed(text);
    }
    cells::clusters(text)
        .iter()
        .map(|cluster| {
            if cluster.cells > width {
                markdown::ELLIPSIS
            } else {
                cluster.text
            }
        })
        .collect()
}

/// The unit [`HudSpec::MAX_TEXT_LENGTH`] caps: the Unicode scalars of the precomposed text, upstream's count, and not
/// the cells it takes.
#[must_use]
pub fn text_length(text: &str) -> usize {
    text.nfc().count()
}

/// `size` as a whole percent of `available`, rounded up so a panel never lands a cell short of its content; `None`
/// when the pane is unmeasured.
fn percent(size: f64, available: f64) -> Option<i64> {
    if available <= 0.0 || available.is_nan() {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a saturating conversion of a rounded percent"
    )]
    let rounded = (size / available * 100.0).ceil() as i64;
    Some(rounded)
}

/// `value` truncated to whole cells, at least one.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "at least 1, and truncation is the intent"
)]
fn whole_cells(value: f64) -> usize {
    value.max(1.0) as usize
}

#[expect(clippy::cast_precision_loss, reason = "cell counts are far below 2^52")]
fn points(cells: usize) -> f64 {
    cells as f64
}

#[expect(clippy::cast_precision_loss, reason = "percents are far below 2^52")]
fn float(percent: i64) -> f64 {
    percent as f64
}
