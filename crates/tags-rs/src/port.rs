//! The Rust port of `packages/shared/src/tags.ts`.

#![forbid(unsafe_code)]

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// Port of `isSystemTagSlug` (`packages/shared/src/tags.ts:251`).
pub fn is_system_tag_slug(slug: String) -> Result<bool, String> {
    let normalized = js_trim(&slug).to_lowercase();
    Ok(matches!(
        normalized.as_str(),
        "an-uong"
            | "bien"
            | "dao"
            | "nui"
            | "rung-thac"
            | "hang-dong"
            | "cao-nguyen"
            | "trekking"
            | "phuot"
            | "cam-trai"
            | "lan-bien"
            | "am-thuc"
            | "cafe"
            | "du-lich"
            | "nghi-duong"
            | "kham-pha"
            | "gia-dinh"
            | "di-san"
            | "tam-linh"
            | "check-in"
            | "binh-minh-hoang-hon"
            | "mua-thu"
            | "noel-le-hoi"
    ))
}
