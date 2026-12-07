//! The Rust port of `packages/shared/src/expenses.ts`.
//!
//! Replace each `unimplemented!` with the port of the source function. Return `Err` where
//! the source throws or raises: the caller gets an error there too. After changing a
//! signature, run `rust-anything refresh` to regenerate the bindings. `rust-anything diff` checks
//! behavior against what the source recorded.

#![forbid(unsafe_code)]

use std::collections::HashSet;

use serde_json::{Value, json};

fn is_js_whitespace(c: char) -> bool {
    c != '\u{0085}' && (c.is_whitespace() || c == '\u{feff}')
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

fn format_vnd(amount: f64) -> Result<String, String> {
    if amount.is_nan() {
        return Ok("NaN ₫".to_string());
    }
    if amount == f64::INFINITY {
        return Ok("∞ ₫".to_string());
    }
    if amount == f64::NEG_INFINITY {
        return Ok("-∞ ₫".to_string());
    }

    let neg = amount.is_sign_negative();
    let abs_str = crate::js::number_to_string(amount.abs());

    let (mantissa, exp) = match abs_str.find(['e', 'E']) {
        Some(i) => (
            &abs_str[..i],
            abs_str[i + 1..].parse::<isize>().unwrap_or(0),
        ),
        None => (abs_str.as_str(), 0),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let all_digits: Vec<u8> = int_part.bytes().chain(frac_part.bytes()).collect();
    let point_pos = int_part.len() as isize + exp;

    let mut int_digits: Vec<u8> = if point_pos <= 0 {
        vec![b'0']
    } else {
        let p = point_pos as usize;
        if p <= all_digits.len() {
            all_digits[..p].to_vec()
        } else {
            let mut v = all_digits.clone();
            v.resize(p, b'0');
            v
        }
    };

    let mut frac_digits: Vec<u8> = if point_pos <= 0 {
        let zeros = (-point_pos) as usize;
        let mut v = vec![b'0'; zeros.min(4)];
        if zeros < 4 {
            let take = (4 - zeros).min(all_digits.len());
            v.extend_from_slice(&all_digits[..take]);
        }
        v
    } else {
        let p = point_pos as usize;
        if p < all_digits.len() {
            let end = (p + 4).min(all_digits.len());
            all_digits[p..end].to_vec()
        } else {
            Vec::new()
        }
    };

    if frac_digits.len() > 3 {
        let round_up = frac_digits[3] >= b'5';
        frac_digits.truncate(3);
        if round_up {
            let mut carry = true;
            for d in frac_digits.iter_mut().rev() {
                if *d < b'9' {
                    *d += 1;
                    carry = false;
                    break;
                }
                *d = b'0';
            }
            if carry {
                for d in int_digits.iter_mut().rev() {
                    if *d < b'9' {
                        *d += 1;
                        carry = false;
                        break;
                    }
                    *d = b'0';
                }
                if carry {
                    int_digits.insert(0, b'1');
                }
            }
        }
    }

    while frac_digits.last() == Some(&b'0') {
        frac_digits.pop();
    }

    let mut out = String::with_capacity(int_digits.len() + int_digits.len() / 3 + 8);
    if neg {
        out.push('-');
    }
    let len = int_digits.len();
    for (i, &d) in int_digits.iter().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(d as char);
    }
    if !frac_digits.is_empty() {
        out.push(',');
        for &d in &frac_digits {
            out.push(d as char);
        }
    }
    out.push_str(" ₫");
    Ok(out)
}

fn canonical_set_key(v: &Value) -> String {
    if let Some(n) = crate::js::as_number(v) {
        if n == 0.0 {
            return "num:0".to_string();
        }
        return format!("num:{}", crate::js::number_to_string(n));
    }
    serde_json::to_string(v).unwrap_or_default()
}

fn js_to_string(v: Option<&Value>) -> String {
    let Some(v) = v else {
        return "undefined".to_string();
    };
    if crate::js::is_undefined(v) {
        return "undefined".to_string();
    }
    if let Some(n) = crate::js::as_number(v) {
        return crate::js::number_to_string(n);
    }
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .map(|item| {
                if item.is_null() || crate::js::is_undefined(item) {
                    String::new()
                } else {
                    js_to_string(Some(item))
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) | Value::Number(_) => "[object Object]".to_string(),
    }
}

fn js_to_number(v: Option<&Value>) -> f64 {
    let Some(v) = v else {
        return f64::NAN;
    };
    if crate::js::is_undefined(v) {
        return f64::NAN;
    }
    if let Some(n) = crate::js::as_number(v) {
        return n;
    }
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::String(s) => {
            let trimmed = js_trim(s);
            if trimmed.is_empty() {
                0.0
            } else if trimmed == "Infinity" || trimmed == "+Infinity" {
                f64::INFINITY
            } else if trimmed == "-Infinity" {
                f64::NEG_INFINITY
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                0.0
            } else if arr.len() == 1 {
                js_to_number(arr.first())
            } else {
                f64::NAN
            }
        }
        Value::Object(_) | Value::Number(_) => f64::NAN,
    }
}

/// Port of `splitExpenseEqual` (`packages/shared/src/expenses.ts:182`).
pub fn split_expense_equal(
    amount_vnd: f64,
    participant_user_ids: Vec<String>,
) -> Result<Vec<serde_json::Value>, String> {
    if !amount_vnd.is_finite() || amount_vnd.fract() != 0.0 || amount_vnd <= 0.0 {
        return Err("Số tiền chia đều phải là số nguyên dương VND.".to_string());
    }

    let mut seen = HashSet::new();
    let mut unique_ids = Vec::new();
    for id in participant_user_ids {
        if !js_trim(&id).is_empty() && seen.insert(id.clone()) {
            unique_ids.push(id);
        }
    }

    if unique_ids.is_empty() {
        return Err("Cần ít nhất 1 thành viên để chia chi phí.".to_string());
    }

    let len = unique_ids.len() as f64;
    let base_share = (amount_vnd / len).floor();
    let remainder = amount_vnd - base_share * len;

    let out = unique_ids
        .into_iter()
        .enumerate()
        .map(|(index, user_id)| {
            let amount = base_share + if (index as f64) < remainder { 1.0 } else { 0.0 };
            json!({
                "userId": user_id,
                "amountVnd": crate::js::number(amount),
            })
        })
        .collect();

    Ok(out)
}

/// Port of `validateCustomSplits` (`packages/shared/src/expenses.ts:206`).
pub fn validate_custom_splits(
    amount_vnd: f64,
    splits: serde_json::Value,
) -> Result<serde_json::Value, String> {
    if !amount_vnd.is_finite() || amount_vnd.fract() != 0.0 || amount_vnd <= 0.0 {
        return Ok(json!({
            "valid": false,
            "sumVnd": 0,
            "errorVi": "Số tiền khoản chi phải là số nguyên dương.",
        }));
    }

    let items: Vec<Value> = match splits {
        Value::Array(arr) => {
            if arr.is_empty() {
                return Ok(json!({
                    "valid": false,
                    "sumVnd": 0,
                    "errorVi": "Cần ít nhất 1 thành viên trong danh sách chia.",
                }));
            }
            arr
        }
        Value::String(s) => {
            if s.is_empty() {
                return Ok(json!({
                    "valid": false,
                    "sumVnd": 0,
                    "errorVi": "Cần ít nhất 1 thành viên trong danh sách chia.",
                }));
            }
            s.chars().map(|c| Value::String(c.to_string())).collect()
        }
        _ => {
            return Err("TypeError: splits is not iterable".to_string());
        }
    };

    let mut seen = HashSet::new();
    let mut sum_vnd = 0.0_f64;

    for s in items {
        if s.is_null() || crate::js::is_undefined(&s) {
            return Err("TypeError: Cannot read properties of null/undefined".to_string());
        }

        let (user_id_val, amount_opt) = if let Some(obj) = s.as_object() {
            (
                obj.get("userId")
                    .cloned()
                    .unwrap_or_else(crate::js::undefined),
                obj.get("amountVnd").and_then(crate::js::as_number),
            )
        } else {
            (crate::js::undefined(), None)
        };

        let key = canonical_set_key(&user_id_val);
        if seen.contains(&key) {
            return Ok(json!({
                "valid": false,
                "sumVnd": crate::js::number(sum_vnd),
                "errorVi": "Thành viên bị lặp trong phần chia tùy chỉnh.",
            }));
        }

        let Some(amt) = amount_opt else {
            return Ok(json!({
                "valid": false,
                "sumVnd": crate::js::number(sum_vnd),
                "errorVi": "Mỗi phần chia phải là số nguyên không âm.",
            }));
        };

        if !amt.is_finite() || amt.fract() != 0.0 || amt < 0.0 {
            return Ok(json!({
                "valid": false,
                "sumVnd": crate::js::number(sum_vnd),
                "errorVi": "Mỗi phần chia phải là số nguyên không âm.",
            }));
        }

        seen.insert(key);
        sum_vnd += amt;
    }

    if sum_vnd != amount_vnd {
        return Ok(json!({
            "valid": false,
            "sumVnd": crate::js::number(sum_vnd),
            "errorVi": format!(
                "Tổng các phần chia ({}) không khớp khoản chi ({}).",
                format_vnd(sum_vnd)?,
                format_vnd(amount_vnd)?
            ),
        }));
    }

    Ok(json!({
        "valid": true,
        "sumVnd": crate::js::number(sum_vnd),
    }))
}

/// Port of `formatTransferVi` (`packages/shared/src/expenses.ts:345`).
pub fn format_transfer_vi(transfer: serde_json::Value) -> Result<String, String> {
    if transfer.is_null() || crate::js::is_undefined(&transfer) {
        return Err("TypeError: Cannot read properties of null/undefined".to_string());
    }

    let obj = transfer.as_object();
    let from = js_to_string(obj.and_then(|o| o.get("fromDisplayName")));
    let to = js_to_string(obj.and_then(|o| o.get("toDisplayName")));
    let amount = js_to_number(obj.and_then(|o| o.get("amountVnd")));

    Ok(format!("{from} chuyển {to} {}", format_vnd(amount)?))
}
