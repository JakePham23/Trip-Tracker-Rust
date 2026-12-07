//! The Rust port of `packages/shared/src/auth.ts`.
//!
//! Replace each `unimplemented!` with the port of the source function. Return `Err` where
//! the source throws or raises: the caller gets an error there too. After changing a
//! signature, run `rust-anything refresh` to regenerate the bindings. `rust-anything diff` checks
//! behavior against what the source recorded.

#![forbid(unsafe_code)]

const COMMON_WEAK_PASSWORDS: &[&str] = &[
    "1234567890",
    "12345678901",
    "123456789012",
    "0123456789",
    "0987654321",
    "9876543210",
    "1111111111",
    "0000000000",
    "password123",
    "password1234",
    "password12345",
    "qwerty1234",
    "qwerty12345",
    "qwertyuiop",
    "asdfghjkl1",
    "iloveyou123",
    "admin12345",
    "admin123456",
    "welcome123",
    "welcome1234",
    "letmein123",
    "letmein1234",
    "abc1234567",
    "abcd123456",
    "abcdef1234",
    "matkhau123",
    "matkhau1234",
    "matkhau12345",
    "khongcomatkhau",
    "triptracker",
    "triptracker123",
    "vietnam123",
    "vietnam1234",
    "saigon1234",
    "hanoi12345",
    "nhatrang123",
    "phuyen1234",
    "passw0rd123",
    "p@ssword123",
    "changeme123",
    "default123",
    "monkey1234",
    "dragon1234",
    "football123",
    "baseball123",
    "sunshine123",
    "princess123",
    "superman123",
    "trustno123",
    "zaq12wsxcde3",
];

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}')
}

fn is_single_repeated_utf16_unit(s: &str) -> bool {
    let mut units = s.encode_utf16();
    let Some(first) = units.next() else {
        return false;
    };
    // JS RegExp `.` without the `s` (dotAll) flag excludes LF, CR, LS, PS.
    if matches!(first, 0x000A | 0x000D | 0x2028 | 0x2029) {
        return false;
    }
    let mut count = 1usize;
    for unit in units {
        if unit != first {
            return false;
        }
        count += 1;
    }
    count >= 2
}

/// Port of `isCommonWeakPassword` (`packages/shared/src/auth.ts:59`).
pub fn is_common_weak_password(password: String) -> Result<bool, String> {
    let normalized = js_trim(&password).to_lowercase();
    if COMMON_WEAK_PASSWORDS.contains(&normalized.as_str()) {
        return Ok(true);
    }
    if is_single_repeated_utf16_unit(&normalized) {
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_and_repeated_passwords() {
        assert_eq!(
            is_common_weak_password("  Password123 \u{FEFF}".into()),
            Ok(true)
        );
        assert_eq!(is_common_weak_password("aaaaaaaaaa".into()), Ok(true));
        assert_eq!(is_common_weak_password("a".into()), Ok(false));
        assert_eq!(is_common_weak_password("".into()), Ok(false));
        assert_eq!(is_common_weak_password("😀😀".into()), Ok(false));
        assert_eq!(is_common_weak_password("\n\n".into()), Ok(false));
        assert_eq!(
            is_common_weak_password("correct-horse-battery-staple".into()),
            Ok(false)
        );
    }
}
