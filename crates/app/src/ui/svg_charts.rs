//! Pure Rust zero-dependency SVG chart renderers for the Trip-Tracker Admin Portal.
//!
//! All 7 charts emit self-contained `<svg ...>...</svg>` markup with:
//! - Clean `viewBox` dimensions for crisp responsive scaling
//! - Accessible `role="img"`, `aria-label`, and `<title>`
//! - WCAG AA contrast colors via CSS custom properties with safe hex fallbacks
//! - Strict XML escaping for all dynamic labels and values

use std::fmt::Write as _;

/// Escapes XML special characters so arbitrary labels/titles never break SVG markup.
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Formats an integer with dot thousands separators (Vietnamese style, e.g. `12.345`).
pub fn format_int(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    if neg {
        out.push('-');
    }
    out.chars().rev().collect()
}

/// Palette tokens matching `apps/admin/src/components/charts/chartTokens.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartColor {
    Sage,
    Sky,
    Pink,
    Amber,
    Teal,
    Lilac,
    Coral,
    Lime,
}

impl ChartColor {
    pub fn stroke(self) -> &'static str {
        match self {
            Self::Sage => "var(--c-sage, #1c5730)",
            Self::Sky => "var(--c-sky, #17538a)",
            Self::Pink => "var(--c-pink, #9e1956)",
            Self::Amber => "var(--c-amber, #824e00)",
            Self::Teal => "var(--c-teal, #0e665c)",
            Self::Lilac => "var(--c-lilac, #6338ad)",
            Self::Coral => "var(--c-coral, #b52b1d)",
            Self::Lime => "var(--c-lime, #486300)",
        }
    }

    pub fn fill(self) -> &'static str {
        match self {
            Self::Sage => "var(--fill-sage, #26512f)",
            Self::Sky => "var(--fill-sky, #5d9dc5)",
            Self::Pink => "var(--fill-pink, #ffabc8)",
            Self::Amber => "var(--fill-amber, #f8d867)",
            Self::Teal => "var(--fill-teal, #58b8a8)",
            Self::Lilac => "var(--fill-lilac, #cb9cf8)",
            Self::Coral => "var(--fill-coral, #e83729)",
            Self::Lime => "var(--fill-lime, #b0be77)",
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx % 8 {
            0 => Self::Sky,
            1 => Self::Sage,
            2 => Self::Amber,
            3 => Self::Pink,
            4 => Self::Teal,
            5 => Self::Lilac,
            6 => Self::Coral,
            _ => Self::Lime,
        }
    }
}

fn render_empty_svg(width: u32, height: u32, title: &str, message: &str) -> String {
    let t = escape_xml(title);
    let m = escape_xml(message);
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="100%" height="{height}" role="img" aria-label="{t}"><title>{t}</title><rect x="1" y="1" width="{w2}" height="{h2}" rx="8" fill="none" stroke="var(--border, #cbd5e1)" stroke-dasharray="4 4"/><text x="{cx}" y="{cy}" text-anchor="middle" dominant-baseline="middle" font-size="13" fill="var(--muted-foreground, #475569)">{m}</text></svg>"#,
        w2 = width.saturating_sub(2),
        h2 = height.saturating_sub(2),
        cx = width / 2,
        cy = height / 2,
    )
}

// ============================================================================
// Chart 1: Daily / Trends Multi-Series Line & Area Chart
// ============================================================================

#[derive(Debug, Clone)]
pub struct TrendSeries {
    pub label: String,
    pub color: ChartColor,
    pub values: Vec<f64>,
}

#[derive(Debug, Clone)]
pub struct TrendsChartData {
    pub title: String,
    pub labels: Vec<String>,
    pub series: Vec<TrendSeries>,
    pub width: u32,
    pub height: u32,
}

pub fn render_trends_line_svg(data: &TrendsChartData) -> String {
    let w = data.width.max(320);
    let h = data.height.max(180);
    if data.labels.is_empty() || data.series.is_empty() {
        return render_empty_svg(w, h, &data.title, "Chưa có dữ liệu xu hướng.");
    }

    let pad_l = 48.0_f64;
    let pad_r = 18.0_f64;
    let pad_t = 34.0_f64;
    let pad_b = 34.0_f64;
    let plot_w = (w as f64 - pad_l - pad_r).max(40.0);
    let plot_h = (h as f64 - pad_t - pad_b).max(40.0);

    let max_val = data
        .series
        .iter()
        .flat_map(|s| s.values.iter().copied())
        .fold(0.0_f64, f64::max)
        .max(1.0);

    let mut svg = String::with_capacity(2048);
    let title = escape_xml(&data.title);
    let _ = write!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="100%" role="img" aria-label="{title}"><title>{title}</title>"#
    );

    // Horizontal gridlines & Y-axis labels (4 ticks)
    let ticks = 4;
    for i in 0..=ticks {
        let ratio = i as f64 / ticks as f64;
        let y = pad_t + plot_h * (1.0 - ratio);
        let tick_val = (max_val * ratio).round() as i64;
        let _ = write!(
            svg,
            r#"<line x1="{pad_l:.1}" y1="{y:.1}" x2="{x2:.1}" y2="{y:.1}" stroke="var(--border, #cbd5e1)" stroke-width="1" stroke-dasharray="3 3"/><text x="{lx:.1}" y="{ly:.1}" text-anchor="end" font-size="11" fill="var(--muted-foreground, #475569)">{val}</text>"#,
            x2 = pad_l + plot_w,
            lx = pad_l - 8.0,
            ly = y + 4.0,
            val = format_int(tick_val),
        );
    }

    // Legend at top
    let mut leg_x = pad_l;
    for s in &data.series {
        let lbl = escape_xml(&s.label);
        let stroke = s.color.stroke();
        let _ = write!(
            svg,
            r#"<circle cx="{cx:.1}" cy="14" r="4" fill="{stroke}"/><text x="{tx:.1}" y="18" font-size="11" font-weight="600" fill="var(--foreground, #0f172a)">{lbl}</text>"#,
            cx = leg_x + 4.0,
            tx = leg_x + 12.0,
        );
        leg_x += 28.0 + (s.label.chars().count() as f64 * 6.5).min(140.0);
    }

    // Series paths
    let n_pts = data.labels.len();
    let step_x = if n_pts > 1 {
        plot_w / (n_pts - 1) as f64
    } else {
        0.0
    };

    for (s_idx, s) in data.series.iter().enumerate() {
        let mut pts: Vec<(f64, f64)> = Vec::with_capacity(n_pts);
        for i in 0..n_pts {
            let v = s.values.get(i).copied().unwrap_or(0.0).max(0.0);
            let x = if n_pts == 1 {
                pad_l + plot_w / 2.0
            } else {
                pad_l + i as f64 * step_x
            };
            let y = pad_t + plot_h * (1.0 - (v / max_val).min(1.0));
            pts.push((x, y));
        }
        if pts.is_empty() {
            continue;
        }

        let mut line_d = String::new();
        for (i, (x, y)) in pts.iter().enumerate() {
            if i == 0 {
                let _ = write!(line_d, "M{x:.1},{y:.1}");
            } else {
                let _ = write!(line_d, " L{x:.1},{y:.1}");
            }
        }

        // Area fill for primary series
        if s_idx == 0 && pts.len() >= 2 {
            let base_y = pad_t + plot_h;
            let first_x = pts[0].0;
            let last_x = pts[pts.len() - 1].0;
            let area_d = format!("{line_d} L{last_x:.1},{base_y:.1} L{first_x:.1},{base_y:.1} Z");
            let _ = write!(
                svg,
                r#"<path d="{area_d}" fill="{fill}" fill-opacity="0.16"/>"#,
                fill = s.color.fill(),
            );
        }

        let stroke = s.color.stroke();
        let _ = write!(
            svg,
            r#"<path d="{line_d}" fill="none" stroke="{stroke}" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"#
        );

        for (i, (x, y)) in pts.iter().enumerate() {
            let v = s.values.get(i).copied().unwrap_or(0.0).round() as i64;
            let lbl = escape_xml(&data.labels[i]);
            let slbl = escape_xml(&s.label);
            let _ = write!(
                svg,
                r#"<circle cx="{x:.1}" cy="{y:.1}" r="3" fill="{stroke}"><title>{slbl} ({lbl}): {v}</title></circle>"#,
                v = format_int(v),
            );
        }
    }

    // X-axis date labels (show up to 6 evenly spaced labels)
    let label_step = (n_pts / 6).max(1);
    for (i, lbl) in data.labels.iter().enumerate() {
        if i % label_step != 0 && i != n_pts - 1 {
            continue;
        }
        let x = if n_pts == 1 {
            pad_l + plot_w / 2.0
        } else {
            pad_l + i as f64 * step_x
        };
        let short_lbl = escape_xml(lbl.get(5..).unwrap_or(lbl));
        let _ = write!(
            svg,
            r#"<text x="{x:.1}" y="{y:.1}" text-anchor="middle" font-size="10.5" fill="var(--muted-foreground, #475569)">{short_lbl}</text>"#,
            y = h as f64 - 10.0,
        );
    }

    svg.push_str("</svg>");
    svg
}

// ============================================================================
// Chart 2: Conversion Funnel Horizontal / Stepped Bar Chart
// ============================================================================

#[derive(Debug, Clone)]
pub struct FunnelStepItem {
    pub label: String,
    pub count: i64,
    pub unique_users: i64,
    pub from_previous_pct: f64,
    pub from_top_pct: f64,
}

#[derive(Debug, Clone)]
pub struct FunnelChartData {
    pub title: String,
    pub steps: Vec<FunnelStepItem>,
    pub width: u32,
}

pub fn render_funnel_svg(data: &FunnelChartData) -> String {
    let w = data.width.max(360);
    if data.steps.is_empty() {
        return render_empty_svg(w, 180, &data.title, "Chưa có dữ liệu phễu chuyển đổi.");
    }

    let row_h = 56_u32;
    let pad_t = 12_u32;
    let h = pad_t + (data.steps.len() as u32) * row_h + 12;
    let top_count = data.steps[0].count.max(1) as f64;
    let bar_max_w = (w as f64 - 32.0).max(100.0);

    let mut svg = String::with_capacity(2048);
    let title = escape_xml(&data.title);
    let _ = write!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="100%" role="img" aria-label="{title}"><title>{title}</title>"#
    );

    for (idx, step) in data.steps.iter().enumerate() {
        let y = pad_t as f64 + (idx as f64) * (row_h as f64);
        let pct = ((step.count.max(0) as f64) / top_count).clamp(0.0, 1.0);
        let bar_w = (bar_max_w * pct).max(4.0);
        let lbl = escape_xml(&step.label);
        let count_str = format_int(step.count);
        let users_str = format_int(step.unique_users);

        let _ = write!(
            svg,
            r#"<rect x="16" y="{y:.1}" width="{bar_max_w:.1}" height="44" rx="6" fill="var(--card, #ffffff)" stroke="var(--border, #cbd5e1)"/>"#
        );
        let _ = write!(
            svg,
            r#"<text x="26" y="{ty:.1}" font-size="12.5" font-weight="600" fill="var(--foreground, #0f172a)">{num}. {lbl}</text>"#,
            ty = y + 17.0,
            num = idx + 1,
        );
        let _ = write!(
            svg,
            r#"<text x="{rx:.1}" y="{ty:.1}" text-anchor="end" font-size="12" fill="var(--muted-foreground, #475569)">{users_str} người dùng · <tspan font-weight="700" fill="var(--foreground, #0f172a)">{count_str}</tspan> ({top_pct:.1}% | bước trước {prev_pct:.1}%)</text>"#,
            rx = w as f64 - 26.0,
            ty = y + 17.0,
            top_pct = step.from_top_pct,
            prev_pct = step.from_previous_pct,
        );
        let _ = write!(
            svg,
            r#"<rect x="26" y="{by:.1}" width="{track_w:.1}" height="10" rx="5" fill="var(--muted, #e2e8f0)"/><rect x="26" y="{by:.1}" width="{fill_w:.1}" height="10" rx="5" fill="var(--c-sage, #1c5730)"/>"#,
            by = y + 26.0,
            track_w = (bar_max_w - 20.0).max(20.0),
            fill_w = ((bar_max_w - 20.0).max(20.0) * pct).max(4.0),
        );
        let _ = bar_w;
    }

    svg.push_str("</svg>");
    svg
}

// ============================================================================
// Chart 3: Purpose / Category Breakdown Donut Ring Chart
// ============================================================================

#[derive(Debug, Clone)]
pub struct DonutSliceItem {
    pub label: String,
    pub value: f64,
    pub share_pct: f64,
    pub color: ChartColor,
}

#[derive(Debug, Clone)]
pub struct DonutChartData {
    pub title: String,
    pub center_label: String,
    pub center_value: String,
    pub slices: Vec<DonutSliceItem>,
    pub size: u32,
}

pub fn render_donut_svg(data: &DonutChartData) -> String {
    let size = data.size.max(140);
    let total_w = size + 240;
    let h = size.max((data.slices.len() as u32) * 24 + 24);
    if data.slices.is_empty() {
        return render_empty_svg(total_w, h, &data.title, "Chưa có dữ liệu phân bổ.");
    }

    let stroke_w = 22.0_f64;
    let radius = (size as f64 - stroke_w) / 2.0 - 4.0;
    let cx = size as f64 / 2.0;
    let cy = size as f64 / 2.0;
    let circumference = 2.0 * std::f64::consts::PI * radius;
    let sum: f64 = data.slices.iter().map(|s| s.value.max(0.0)).sum();

    let mut svg = String::with_capacity(2048);
    let title = escape_xml(&data.title);
    let _ = write!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total_w} {h}" width="100%" role="img" aria-label="{title}"><title>{title}</title>"#
    );

    // Base ring
    let _ = write!(
        svg,
        r#"<circle cx="{cx:.1}" cy="{cy:.1}" r="{radius:.1}" fill="none" stroke="var(--muted, #e2e8f0)" stroke-width="{stroke_w:.1}"/>"#
    );

    if sum > 0.0 {
        let mut offset = 0.0_f64;
        for slice in &data.slices {
            let v = slice.value.max(0.0);
            if v <= 0.0 {
                continue;
            }
            let frac = v / sum;
            let dash = frac * circumference;
            let gap = (circumference - dash).max(0.0);
            let dashoffset = -offset;
            offset += dash;
            let stroke = slice.color.stroke();
            let lbl = escape_xml(&slice.label);
            let _ = write!(
                svg,
                r#"<circle cx="{cx:.1}" cy="{cy:.1}" r="{radius:.1}" fill="none" stroke="{stroke}" stroke-width="{stroke_w:.1}" stroke-dasharray="{dash:.2} {gap:.2}" stroke-dashoffset="{dashoffset:.2}" transform="rotate(-90 {cx:.1} {cy:.1})"><title>{lbl}: {val:.0} ({pct:.1}%)</title></circle>"#,
                val = v,
                pct = slice.share_pct,
            );
        }
    }

    // Center text
    let c_val = escape_xml(&data.center_value);
    let c_lbl = escape_xml(&data.center_label);
    let _ = write!(
        svg,
        r#"<text x="{cx:.1}" y="{vy:.1}" text-anchor="middle" font-size="18" font-weight="700" fill="var(--foreground, #0f172a)">{c_val}</text><text x="{cx:.1}" y="{ly:.1}" text-anchor="middle" font-size="11" fill="var(--muted-foreground, #475569)">{c_lbl}</text>"#,
        vy = cy + 2.0,
        ly = cy + 18.0,
    );

    // Legend on the right
    let leg_x = size as f64 + 16.0;
    for (i, slice) in data.slices.iter().enumerate() {
        let ly = 20.0 + (i as f64) * 24.0;
        let stroke = slice.color.stroke();
        let lbl = escape_xml(&slice.label);
        let _ = write!(
            svg,
            r#"<rect x="{leg_x:.1}" y="{ry:.1}" width="10" height="10" rx="2" fill="{stroke}"/><text x="{tx:.1}" y="{ly:.1}" font-size="12" fill="var(--foreground, #0f172a)">{lbl}</text><text x="{vx:.1}" y="{ly:.1}" text-anchor="end" font-size="12" font-weight="600" fill="var(--muted-foreground, #475569)">{pct:.1}%</text>"#,
            ry = ly - 9.0,
            tx = leg_x + 16.0,
            vx = total_w as f64 - 8.0,
            pct = slice.share_pct,
        );
    }

    svg.push_str("</svg>");
    svg
}

// ============================================================================
// Chart 4: Top Regions / Destinations Horizontal Bar Chart
// ============================================================================

#[derive(Debug, Clone)]
pub struct HorizontalBarItem {
    pub label: String,
    pub value: f64,
    pub value_label: String,
    pub color: ChartColor,
}

#[derive(Debug, Clone)]
pub struct HorizontalBarsChartData {
    pub title: String,
    pub items: Vec<HorizontalBarItem>,
    pub width: u32,
}

pub fn render_horizontal_bars_svg(data: &HorizontalBarsChartData) -> String {
    let w = data.width.max(320);
    if data.items.is_empty() {
        return render_empty_svg(w, 160, &data.title, "Chưa có dữ liệu xếp hạng.");
    }

    let row_h = 34_u32;
    let h = 16 + (data.items.len() as u32) * row_h;
    let max_val = data
        .items
        .iter()
        .map(|it| it.value.max(0.0))
        .fold(0.0_f64, f64::max)
        .max(1.0);
    let label_w = 148.0_f64;
    let val_w = 72.0_f64;
    let bar_area_w = (w as f64 - label_w - val_w - 24.0).max(60.0);

    let mut svg = String::with_capacity(2048);
    let title = escape_xml(&data.title);
    let _ = write!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="100%" role="img" aria-label="{title}"><title>{title}</title>"#
    );

    for (i, item) in data.items.iter().enumerate() {
        let y = 12.0 + (i as f64) * (row_h as f64);
        let pct = (item.value.max(0.0) / max_val).clamp(0.0, 1.0);
        let bar_w = (bar_area_w * pct).max(3.0);
        let lbl = escape_xml(&item.label);
        let v_lbl = escape_xml(&item.value_label);
        let fill = item.color.stroke();

        let _ = write!(
            svg,
            r#"<text x="8" y="{ty:.1}" font-size="12" font-weight="500" fill="var(--foreground, #0f172a)">{lbl}</text><rect x="{bx:.1}" y="{by:.1}" width="{bar_area_w:.1}" height="12" rx="6" fill="var(--muted, #e2e8f0)"/><rect x="{bx:.1}" y="{by:.1}" width="{bar_w:.1}" height="12" rx="6" fill="{fill}"><title>{lbl}: {v_lbl}</title></rect><text x="{vx:.1}" y="{ty:.1}" text-anchor="end" font-size="12" font-weight="600" fill="var(--foreground, #0f172a)">{v_lbl}</text>"#,
            ty = y + 14.0,
            bx = label_w,
            by = y + 4.0,
            vx = w as f64 - 8.0,
        );
    }

    svg.push_str("</svg>");
    svg
}

// ============================================================================
// Chart 5: Hourly / Daily Activity Heatmap Grid
// ============================================================================

#[derive(Debug, Clone)]
pub struct HeatmapChartData {
    pub title: String,
    pub row_labels: Vec<String>,
    pub col_labels: Vec<String>,
    /// Row-major matrix `[row][col]` of counts.
    pub values: Vec<Vec<i64>>,
    pub width: u32,
}

pub fn render_heatmap_svg(data: &HeatmapChartData) -> String {
    let w = data.width.max(380);
    let n_rows = data.row_labels.len();
    let n_cols = data.col_labels.len();
    if n_rows == 0 || n_cols == 0 || data.values.is_empty() {
        return render_empty_svg(w, 180, &data.title, "Chưa có dữ liệu mật độ hoạt động.");
    }

    let pad_l = 46.0_f64;
    let pad_t = 24.0_f64;
    let pad_r = 12.0_f64;
    let pad_b = 14.0_f64;
    let cell_w = ((w as f64 - pad_l - pad_r) / n_cols as f64).max(8.0);
    let cell_h = 20.0_f64;
    let h = (pad_t + n_rows as f64 * cell_h + pad_b).ceil() as u32;

    let max_val = data
        .values
        .iter()
        .flat_map(|r| r.iter().copied())
        .max()
        .unwrap_or(0)
        .max(1);

    let mut svg = String::with_capacity(4096);
    let title = escape_xml(&data.title);
    let _ = write!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="100%" role="img" aria-label="{title}"><title>{title}</title>"#
    );

    // Column headers (show every 2nd or 3rd if crowded)
    let col_step = if n_cols > 12 { 3 } else { 1 };
    for (c, clbl) in data.col_labels.iter().enumerate() {
        if c % col_step != 0 {
            continue;
        }
        let cx = pad_l + c as f64 * cell_w + cell_w / 2.0;
        let lbl = escape_xml(clbl);
        let _ = write!(
            svg,
            r#"<text x="{cx:.1}" y="15" text-anchor="middle" font-size="10" fill="var(--muted-foreground, #475569)">{lbl}</text>"#
        );
    }

    for (r, rlbl) in data.row_labels.iter().enumerate() {
        let ry = pad_t + r as f64 * cell_h;
        let r_esc = escape_xml(rlbl);
        let _ = write!(
            svg,
            r#"<text x="{lx:.1}" y="{ty:.1}" text-anchor="end" font-size="11" fill="var(--muted-foreground, #475569)">{r_esc}</text>"#,
            lx = pad_l - 6.0,
            ty = ry + 14.0,
        );

        for (c, clbl) in data.col_labels.iter().enumerate() {
            let val = data
                .values
                .get(r)
                .and_then(|row| row.get(c))
                .copied()
                .unwrap_or(0)
                .max(0);
            let intensity = val as f64 / max_val as f64;
            let opacity = if val == 0 {
                0.08
            } else {
                0.20 + intensity * 0.80
            };
            let cx = pad_l + c as f64 * cell_w + 1.0;
            let cw = (cell_w - 2.0).max(4.0);
            let ch = (cell_h - 2.0).max(4.0);
            let c_esc = escape_xml(clbl);
            let _ = write!(
                svg,
                r#"<rect x="{cx:.1}" y="{cy:.1}" width="{cw:.1}" height="{ch:.1}" rx="3" fill="var(--c-sky, #0b6e99)" fill-opacity="{opacity:.2}"><title>{r_esc} {c_esc}: {val}</title></rect>"#,
                cy = ry + 1.0,
                val = format_int(val),
            );
        }
    }

    svg.push_str("</svg>");
    svg
}

// ============================================================================
// Chart 6: Cohort / Retention Vertical Bar Chart
// ============================================================================

#[derive(Debug, Clone)]
pub struct CohortBarItem {
    pub label: String,
    pub value: f64,
    pub secondary_value: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct CohortBarsChartData {
    pub title: String,
    pub primary_label: String,
    pub secondary_label: Option<String>,
    pub items: Vec<CohortBarItem>,
    pub width: u32,
    pub height: u32,
}

pub fn render_cohort_bars_svg(data: &CohortBarsChartData) -> String {
    let w = data.width.max(320);
    let h = data.height.max(180);
    if data.items.is_empty() {
        return render_empty_svg(w, h, &data.title, "Chưa có dữ liệu nhóm giữ chân.");
    }

    let pad_l = 42.0_f64;
    let pad_r = 14.0_f64;
    let pad_t = 30.0_f64;
    let pad_b = 32.0_f64;
    let plot_w = (w as f64 - pad_l - pad_r).max(40.0);
    let plot_h = (h as f64 - pad_t - pad_b).max(40.0);

    let max_val = data
        .items
        .iter()
        .flat_map(|it| [it.value, it.secondary_value.unwrap_or(0.0)])
        .fold(0.0_f64, f64::max)
        .max(1.0);

    let mut svg = String::with_capacity(2048);
    let title = escape_xml(&data.title);
    let _ = write!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="100%" role="img" aria-label="{title}"><title>{title}</title>"#
    );

    // Legend
    let p_lbl = escape_xml(&data.primary_label);
    let _ = write!(
        svg,
        r#"<rect x="{pad_l:.1}" y="8" width="10" height="10" rx="2" fill="var(--c-sage, #1c5730)"/><text x="{tx:.1}" y="17" font-size="11" font-weight="600" fill="var(--foreground, #0f172a)">{p_lbl}</text>"#,
        tx = pad_l + 14.0,
    );
    if let Some(sec_lbl) = &data.secondary_label {
        let s_esc = escape_xml(sec_lbl);
        let sx = pad_l + 140.0;
        let _ = write!(
            svg,
            r#"<rect x="{sx:.1}" y="8" width="10" height="10" rx="2" fill="var(--c-sky, #0b6e99)"/><text x="{tx:.1}" y="17" font-size="11" font-weight="600" fill="var(--foreground, #0f172a)">{s_esc}</text>"#,
            tx = sx + 14.0,
        );
    }

    // Gridlines
    for i in 0..=3 {
        let ratio = i as f64 / 3.0;
        let y = pad_t + plot_h * (1.0 - ratio);
        let tick = (max_val * ratio).round() as i64;
        let _ = write!(
            svg,
            r#"<line x1="{pad_l:.1}" y1="{y:.1}" x2="{x2:.1}" y2="{y:.1}" stroke="var(--border, #cbd5e1)" stroke-dasharray="3 3"/><text x="{lx:.1}" y="{ly:.1}" text-anchor="end" font-size="10.5" fill="var(--muted-foreground, #475569)">{tick}</text>"#,
            x2 = pad_l + plot_w,
            lx = pad_l - 6.0,
            ly = y + 3.5,
            tick = format_int(tick),
        );
    }

    let n = data.items.len();
    let slot_w = plot_w / n as f64;
    let has_sec = data.secondary_label.is_some();
    let bar_w = if has_sec {
        (slot_w * 0.34).clamp(6.0, 26.0)
    } else {
        (slot_w * 0.56).clamp(8.0, 36.0)
    };

    for (i, item) in data.items.iter().enumerate() {
        let center_x = pad_l + (i as f64 + 0.5) * slot_w;
        let h1 = ((item.value.max(0.0) / max_val) * plot_h).max(2.0);
        let y1 = pad_t + plot_h - h1;
        let x1 = if has_sec {
            center_x - bar_w - 2.0
        } else {
            center_x - bar_w / 2.0
        };
        let lbl = escape_xml(&item.label);
        let v1 = format_int(item.value.round() as i64);

        let _ = write!(
            svg,
            r#"<rect x="{x1:.1}" y="{y1:.1}" width="{bar_w:.1}" height="{h1:.1}" rx="3" fill="var(--c-sage, #1c5730)"><title>{lbl} ({p_lbl}): {v1}</title></rect>"#,
        );

        if let Some(sec_val) = item.secondary_value {
            let h2 = ((sec_val.max(0.0) / max_val) * plot_h).max(2.0);
            let y2 = pad_t + plot_h - h2;
            let x2 = center_x + 2.0;
            let v2 = format_int(sec_val.round() as i64);
            let _ = write!(
                svg,
                r#"<rect x="{x2:.1}" y="{y2:.1}" width="{bar_w:.1}" height="{h2:.1}" rx="3" fill="var(--c-sky, #0b6e99)"><title>{lbl}: {v2}</title></rect>"#,
            );
        }

        let _ = write!(
            svg,
            r#"<text x="{center_x:.1}" y="{ly:.1}" text-anchor="middle" font-size="10.5" fill="var(--muted-foreground, #475569)">{lbl}</text>"#,
            ly = h as f64 - 10.0,
        );
    }

    svg.push_str("</svg>");
    svg
}

// ============================================================================
// Chart 7: Latency / Health Sparkline SVG
// ============================================================================

#[derive(Debug, Clone)]
pub struct SparklineChartData {
    pub label: String,
    pub values: Vec<f64>,
    pub color: ChartColor,
    pub width: u32,
    pub height: u32,
    pub show_area: bool,
}

pub fn render_sparkline_svg(data: &SparklineChartData) -> String {
    let w = data.width.max(48);
    let h = data.height.max(20);
    let label = escape_xml(&data.label);
    if data.values.is_empty() {
        return format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" role="img" aria-label="{label}"><title>{label}</title></svg>"#
        );
    }

    let pad = 3.0_f64;
    let plot_w = (w as f64 - pad * 2.0).max(4.0);
    let plot_h = (h as f64 - pad * 2.0).max(4.0);
    let min_v = data.values.iter().copied().fold(f64::INFINITY, f64::min);
    let max_v = data
        .values
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let span = (max_v - min_v).max(1.0);

    let n = data.values.len();
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(n);
    for (i, v) in data.values.iter().enumerate() {
        let x = if n == 1 {
            pad + plot_w / 2.0
        } else {
            pad + (i as f64 / (n - 1) as f64) * plot_w
        };
        let norm = if max_v == min_v {
            0.5
        } else {
            (*v - min_v) / span
        };
        let y = pad + plot_h * (1.0 - norm);
        pts.push((x, y));
    }

    let mut line_d = String::new();
    for (i, (x, y)) in pts.iter().enumerate() {
        if i == 0 {
            let _ = write!(line_d, "M{x:.1},{y:.1}");
        } else {
            let _ = write!(line_d, " L{x:.1},{y:.1}");
        }
    }

    let mut svg = String::with_capacity(512);
    let _ = write!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" role="img" aria-label="{label}"><title>{label}</title>"#
    );

    if data.show_area && pts.len() >= 2 {
        let base_y = h as f64 - pad;
        let first_x = pts[0].0;
        let last_x = pts[pts.len() - 1].0;
        let area_d = format!("{line_d} L{last_x:.1},{base_y:.1} L{first_x:.1},{base_y:.1} Z");
        let _ = write!(
            svg,
            r#"<path d="{area_d}" fill="{fill}" fill-opacity="0.18"/>"#,
            fill = data.color.fill(),
        );
    }

    let stroke = data.color.stroke();
    let _ = write!(
        svg,
        r#"<path d="{line_d}" fill="none" stroke="{stroke}" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/>"#
    );

    if let Some((lx, ly)) = pts.last() {
        let _ = write!(
            svg,
            r#"<circle cx="{lx:.1}" cy="{ly:.1}" r="2.25" fill="{stroke}"/>"#
        );
    }

    svg.push_str("</svg>");
    svg
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_valid_svg(svg: &str, expected_title: &str) {
        assert!(svg.starts_with("<svg "), "missing <svg opening: {svg}");
        assert!(svg.ends_with("</svg>"), "missing </svg> closing: {svg}");
        assert!(svg.contains("viewBox=\""), "missing viewBox: {svg}");
        assert!(
            svg.contains(&format!("<title>{}</title>", escape_xml(expected_title))),
            "missing <title>{expected_title}</title> in {svg}"
        );
    }

    #[test]
    fn test_render_trends_line_svg() {
        let data = TrendsChartData {
            title: "Xu hướng 7 ngày".to_string(),
            labels: vec![
                "2026-12-01".to_string(),
                "2026-12-02".to_string(),
                "2026-12-03".to_string(),
            ],
            series: vec![
                TrendSeries {
                    label: "Lượt xem".to_string(),
                    color: ChartColor::Sky,
                    values: vec![120.0, 240.0, 190.0],
                },
                TrendSeries {
                    label: "Tạo chuyến".to_string(),
                    color: ChartColor::Sage,
                    values: vec![12.0, 28.0, 35.0],
                },
            ],
            width: 640,
            height: 240,
        };
        let svg = render_trends_line_svg(&data);
        assert_valid_svg(&svg, "Xu hướng 7 ngày");
        assert!(svg.contains("<path d=\"M"));
        assert!(svg.contains("240"));
        assert!(svg.contains("Tạo chuyến"));
    }

    #[test]
    fn test_render_funnel_svg() {
        let data = FunnelChartData {
            title: "Phễu chuyển đổi".to_string(),
            steps: vec![
                FunnelStepItem {
                    label: "Xem địa điểm".to_string(),
                    count: 1000,
                    unique_users: 450,
                    from_previous_pct: 100.0,
                    from_top_pct: 100.0,
                },
                FunnelStepItem {
                    label: "Tạo chuyến đi".to_string(),
                    count: 250,
                    unique_users: 180,
                    from_previous_pct: 25.0,
                    from_top_pct: 25.0,
                },
            ],
            width: 560,
        };
        let svg = render_funnel_svg(&data);
        assert_valid_svg(&svg, "Phễu chuyển đổi");
        assert!(svg.contains("1.000"));
        assert!(svg.contains("250"));
        assert!(svg.contains("Xem địa điểm"));
    }

    #[test]
    fn test_render_donut_svg() {
        let data = DonutChartData {
            title: "Phân bổ mục đích".to_string(),
            center_label: "Tổng chuyến".to_string(),
            center_value: "300".to_string(),
            slices: vec![
                DonutSliceItem {
                    label: "Nghỉ dưỡng".to_string(),
                    value: 180.0,
                    share_pct: 60.0,
                    color: ChartColor::Sage,
                },
                DonutSliceItem {
                    label: "Ẩm thực".to_string(),
                    value: 120.0,
                    share_pct: 40.0,
                    color: ChartColor::Amber,
                },
            ],
            size: 168,
        };
        let svg = render_donut_svg(&data);
        assert_valid_svg(&svg, "Phân bổ mục đích");
        assert!(svg.contains("stroke-dasharray="));
        assert!(svg.contains("300"));
        assert!(svg.contains("60.0%"));
    }

    #[test]
    fn test_render_horizontal_bars_svg() {
        let data = HorizontalBarsChartData {
            title: "Top vùng miền".to_string(),
            items: vec![
                HorizontalBarItem {
                    label: "Đà Lạt".to_string(),
                    value: 420.0,
                    value_label: "420".to_string(),
                    color: ChartColor::Sky,
                },
                HorizontalBarItem {
                    label: "Phú Quốc".to_string(),
                    value: 310.0,
                    value_label: "310".to_string(),
                    color: ChartColor::Teal,
                },
            ],
            width: 480,
        };
        let svg = render_horizontal_bars_svg(&data);
        assert_valid_svg(&svg, "Top vùng miền");
        assert!(svg.contains("Đà Lạt"));
        assert!(svg.contains("420"));
    }

    #[test]
    fn test_render_heatmap_svg() {
        let data = HeatmapChartData {
            title: "Mật độ hoạt động".to_string(),
            row_labels: vec!["T2".to_string(), "T3".to_string()],
            col_labels: vec!["08h".to_string(), "12h".to_string(), "20h".to_string()],
            values: vec![vec![5, 18, 42], vec![2, 9, 25]],
            width: 420,
        };
        let svg = render_heatmap_svg(&data);
        assert_valid_svg(&svg, "Mật độ hoạt động");
        assert!(svg.contains("T2 20h: 42"));
        assert!(svg.contains("fill-opacity="));
    }

    #[test]
    fn test_render_cohort_bars_svg() {
        let data = CohortBarsChartData {
            title: "Nhóm giữ chân".to_string(),
            primary_label: "Người dùng mới".to_string(),
            secondary_label: Some("Quay lại".to_string()),
            items: vec![
                CohortBarItem {
                    label: "Tuần 1".to_string(),
                    value: 100.0,
                    secondary_value: Some(45.0),
                },
                CohortBarItem {
                    label: "Tuần 2".to_string(),
                    value: 140.0,
                    secondary_value: Some(68.0),
                },
            ],
            width: 480,
            height: 220,
        };
        let svg = render_cohort_bars_svg(&data);
        assert_valid_svg(&svg, "Nhóm giữ chân");
        assert!(svg.contains("Tuần 1"));
        assert!(svg.contains("Quay lại"));
    }

    #[test]
    fn test_render_sparkline_svg() {
        let data = SparklineChartData {
            label: "Độ trễ DB".to_string(),
            values: vec![12.0, 15.0, 11.0, 18.0, 9.0],
            color: ChartColor::Sage,
            width: 84,
            height: 28,
            show_area: true,
        };
        let svg = render_sparkline_svg(&data);
        assert_valid_svg(&svg, "Độ trễ DB");
        assert!(svg.contains("<circle "));
        assert!(svg.contains("<path d=\"M"));
    }

    #[test]
    fn test_empty_and_xml_escaping() {
        let empty = render_trends_line_svg(&TrendsChartData {
            title: "A & B <Test>".to_string(),
            labels: vec![],
            series: vec![],
            width: 400,
            height: 200,
        });
        assert_valid_svg(&empty, "A & B <Test>");
        assert!(empty.contains("A &amp; B &lt;Test&gt;"));
    }
}
