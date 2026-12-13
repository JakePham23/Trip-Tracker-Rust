use super::trips::{DaySection, TripStats};

pub(crate) fn category_label(cat: &str) -> String {
    match cat {
        "check-in" | "chup-hinh" | "visit" => "Chụp hình & Check-in".to_string(),
        "an-uong" | "food" => "Ăn uống & Đặc sản".to_string(),
        "cafe" | "ca-phe" => "Cà phê & View biển".to_string(),
        "luu-tru" | "stay" => "Lưu trú".to_string(),
        "hoat-dong" => "Hoạt động & Trải nghiệm".to_string(),
        "binh-minh-hoang-hon" | "binh-minh" => "Bình minh & Hoàng hôn".to_string(),
        "di-chuyen" | "transport" => "Di chuyển".to_string(),
        _ => "Tham quan".to_string(),
    }
}

pub(crate) fn format_vnd(amount: i64) -> String {
    if amount <= 0 {
        return "Miễn phí".to_string();
    }
    let s = amount.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3 + 4);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    format!("{formatted} ₫")
}

pub(crate) fn trip_status_label(status: &str) -> String {
    match status {
        "planning" => "Đang lên kế hoạch".to_string(),
        "ongoing" => "Đang đi".to_string(),
        "done" | "completed" => "Đã hoàn thành".to_string(),
        "archived" => "Đã lưu trữ".to_string(),
        other => other.to_string(),
    }
}

pub(crate) fn trip_visibility_label(vis: &str) -> String {
    match vis {
        "public" => "Công khai".to_string(),
        "link" | "unlisted" => "Có liên kết".to_string(),
        "members" => "Chỉ thành viên".to_string(),
        "private" => "Riêng tư".to_string(),
        other => other.to_string(),
    }
}

pub(crate) fn stop_status_label(status: &str) -> String {
    match status {
        "done" => "Đã đi".to_string(),
        "skipped" => "Bỏ qua".to_string(),
        _ => "Dự kiến".to_string(),
    }
}

pub(crate) fn transport_mode_label(mode: &str) -> String {
    match mode.trim().to_ascii_lowercase().as_str() {
        "" => String::new(),
        "walk" | "walking" | "di-bo" => "Đi bộ".to_string(),
        "bike" => "Xe máy / Xe đạp".to_string(),
        "motorbike" | "xe-may" | "scooter" => "Xe máy".to_string(),
        "car" | "o-to" | "taxi" | "grab" => "Ô tô / Taxi".to_string(),
        "bus" | "xe-khach" => "Xe khách / Bus".to_string(),
        "train" | "tau-hoa" => "Tàu hỏa".to_string(),
        "flight" | "plane" | "may-bay" => "Máy bay".to_string(),
        "boat" | "ferry" | "cano" => "Tàu / Cano".to_string(),
        "bicycle" | "xe-dap" => "Xe đạp".to_string(),
        _ => mode.trim().to_string(),
    }
}

pub(crate) fn format_duration_vi(min: i32) -> String {
    if min <= 0 {
        return String::new();
    }
    if min < 60 {
        return format!("{min} phút");
    }
    let h = min / 60;
    let m = min % 60;
    if m == 0 {
        format!("{h} giờ")
    } else {
        format!("{h}g {m}p")
    }
}

pub(crate) fn day_accent_color(idx: usize) -> String {
    const PALETTE: [&str; 6] = [
        "#0369a1", "#059669", "#d97706", "#7c3aed", "#dc2626", "#0891b2",
    ];
    PALETTE[idx % PALETTE.len()].to_string()
}

pub(crate) fn summarize_trip_days(days: &[DaySection], budget: i64) -> TripStats {
    let total_stops: usize = days.iter().map(|d| d.stops.len()).sum();
    let done_stops: usize = days
        .iter()
        .flat_map(|d| d.stops.iter())
        .filter(|s| s.status == "done")
        .count();
    let total_cost: i64 = days.iter().map(|d| d.total_cost).sum();
    let (budget_pct, budget_over) = if budget > 0 {
        let pct = ((total_cost as f64 / budget as f64) * 100.0).round() as u32;
        (pct.min(100), total_cost > budget)
    } else {
        (0, false)
    };
    TripStats {
        total_stops,
        done_stops,
        total_cost_formatted: format_vnd(total_cost),
        budget_formatted: if budget > 0 {
            format_vnd(budget)
        } else {
            "Chưa đặt".to_string()
        },
        budget_pct,
        budget_over,
    }
}

pub(crate) fn escape_html_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(crate) fn render_inline_md(escaped: &str) -> String {
    let mut out = String::with_capacity(escaped.len());
    let mut rest = escaped;
    while let Some(start) = rest.find("**") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("**") {
            out.push_str("<strong>");
            out.push_str(&after[..end]);
            out.push_str("</strong>");
            rest = &after[end + 2..];
        } else {
            out.push_str("**");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn render_safe_markdown(mdx: &str) -> String {
    let mut html = String::new();
    let mut in_list = false;
    for raw_line in mdx.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            continue;
        }
        let esc = render_inline_md(&escape_html_text(trimmed));
        if let Some(h3) = esc.strip_prefix("### ") {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            html.push_str("<h3>");
            html.push_str(h3);
            html.push_str("</h3>");
        } else if let Some(h2) = esc.strip_prefix("## ") {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            html.push_str("<h2>");
            html.push_str(h2);
            html.push_str("</h2>");
        } else if let Some(li) = esc.strip_prefix("- ").or_else(|| esc.strip_prefix("* ")) {
            if !in_list {
                html.push_str("<ul>");
                in_list = true;
            }
            html.push_str("<li>");
            html.push_str(li);
            html.push_str("</li>");
        } else if let Some(bq) = esc.strip_prefix("&gt; ") {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            html.push_str("<blockquote>");
            html.push_str(bq);
            html.push_str("</blockquote>");
        } else {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            html.push_str("<p>");
            html.push_str(&esc);
            html.push_str("</p>");
        }
    }
    if in_list {
        html.push_str("</ul>");
    }
    html
}

pub(crate) fn fact_key_label(key: &str) -> String {
    match key {
        "opening_hours" => "Giờ mở cửa".to_string(),
        "ticket_price" => "Giá vé".to_string(),
        "best_time" => "Thời điểm đẹp".to_string(),
        "access" => "Cách di chuyển".to_string(),
        "altitude" => "Độ cao".to_string(),
        "duration" => "Thời lượng gợi ý".to_string(),
        "address" => "Địa chỉ".to_string(),
        "highlight" => "Điểm nổi bật".to_string(),
        "parking" => "Gửi xe".to_string(),
        "dress_code" => "Trang phục".to_string(),
        other => other.replace('_', " "),
    }
}

pub(crate) fn source_kind_label(kind: &str) -> String {
    match kind {
        "wikipedia" => "Wikipedia".to_string(),
        "wikidata" => "Wikidata".to_string(),
        "osm" => "OpenStreetMap".to_string(),
        "google_places" => "Google Places".to_string(),
        "official" => "Cổng chính thức".to_string(),
        "community" => "Cộng đồng".to_string(),
        _ => "Tham khảo".to_string(),
    }
}

pub(crate) fn extract_json_strings(val: &serde_json::Value) -> Vec<String> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            if let Some(s) = item.as_str() {
                Some(s.to_string())
            } else {
                item.get("text")
                    .and_then(|t| t.as_str())
                    .map(str::to_string)
            }
        })
        .collect()
}

pub(crate) fn place_thumb_url(id: &str) -> String {
    if id == "sys-place-py-nui-chop-chai" {
        "/icon.svg".to_string()
    } else {
        format!("/seed-images/thumbs/{id}.webp")
    }
}

pub(crate) fn place_image_url(id: &str) -> String {
    if id == "sys-place-py-nui-chop-chai" {
        "/icon.svg".to_string()
    } else {
        format!("/seed-images/{id}.webp")
    }
}

pub(crate) fn short_text(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

pub(crate) fn safe_json_script(val: &serde_json::Value) -> String {
    serde_json::to_string(val)
        .unwrap_or_else(|_| "{}".to_string())
        .replace("</", "<\\/")
}

pub(crate) fn post_kind_label(kind: &str) -> String {
    match kind {
        "trip_share" => "Chia sẻ chuyến đi".to_string(),
        "place_story" => "Câu chuyện địa điểm".to_string(),
        "story" => "Ký sự / Trải nghiệm".to_string(),
        "guide" => "Cẩm nang".to_string(),
        "review" => "Đánh giá".to_string(),
        _ => "Bài viết".to_string(),
    }
}

pub(crate) fn trip_purpose_label(purpose: &str) -> String {
    match purpose {
        "resort" => "Nghỉ dưỡng".to_string(),
        "backpacking" => "Phượt & Khám phá".to_string(),
        "group_hangout" => "Tụ tập nhóm".to_string(),
        "sightseeing" => "Tham quan".to_string(),
        _ => String::new(),
    }
}
