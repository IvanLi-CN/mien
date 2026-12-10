//! 存储端口与迁移。具体驱动只在 `mien-store-sqlite` 出现。
//!
//! 存储层的 UTC 时间戳统一是 `YYYY-MM-DDTHH:MM:SS.sssZ` 定宽文本：字典序即时间序，
//! 因此筛选与游标可以直接做文本比较（`docs/DATABASE-SCHEMA.md` §2）。

pub mod audit;
pub mod migrations;
pub mod profile;
pub mod proxy;
pub mod sqlite;
pub use migrations::{current_version, open_and_migrate};

/// 当前 UTC 时间戳，格式见模块文档。
pub fn now_utc() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default();
    format_utc_millis(i64::try_from(millis).unwrap_or(i64::MAX))
}

/// 把 Unix 毫秒格式化为 `YYYY-MM-DDTHH:MM:SS.sssZ`。
pub fn format_utc_millis(millis: i64) -> String {
    let days = millis.div_euclid(86_400_000);
    let millis_of_day = millis.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let second_of_day = millis_of_day / 1_000;
    let sub_millis = millis_of_day % 1_000;
    let hour = second_of_day / 3_600;
    let minute = (second_of_day % 3_600) / 60;
    let second = second_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{sub_millis:03}Z")
}

/// 解析 RFC3339 date-time 为 Unix 毫秒；格式或字段范围不合法时返回 `None`。
///
/// 接受 `T`/`t` 与 `Z`/`z`，以及 `±HH:MM` 偏移和小数秒（最多 9 位，按毫秒截断）。
/// 拒绝闰秒（`:60`）与超出范围的日期字段。
pub fn parse_rfc3339_millis(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year = number(&bytes[0..4])?;
    let month = u32::try_from(number(&bytes[5..7])?).ok()?;
    let day = u32::try_from(number(&bytes[8..10])?).ok()?;
    let hour = number(&bytes[11..13])?;
    let minute = number(&bytes[14..16])?;
    let second = number(&bytes[17..19])?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    let mut index = 19;
    let mut fraction_millis = 0i64;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let digits = &bytes[start..index];
        if digits.is_empty() || digits.len() > 9 {
            return None;
        }
        let fraction = number(digits)?;
        fraction_millis = match digits.len() {
            1 => fraction * 100,
            2 => fraction * 10,
            3 => fraction,
            _ => fraction / 10_i64.pow(u32::try_from(digits.len() - 3).ok()?),
        };
    }

    let offset_seconds = match bytes.get(index) {
        Some(b'Z' | b'z') => {
            index += 1;
            0
        }
        Some(sign @ (b'+' | b'-')) => {
            let direction = if *sign == b'-' { -1 } else { 1 };
            let hours = number(bytes.get(index + 1..index + 3)?)?;
            if bytes.get(index + 3) != Some(&b':') {
                return None;
            }
            let minutes = number(bytes.get(index + 4..index + 6)?)?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            index += 6;
            direction * (hours * 3_600 + minutes * 60)
        }
        _ => return None,
    };
    if index != bytes.len() {
        return None;
    }

    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_seconds;
    Some(seconds * 1_000 + fraction_millis)
}

fn number(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0i64;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(byte - b'0');
    }
    Some(value)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant 的 `civil_from_days`：把 1970-01-01 起的天数转为公历日期。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (
        year,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

/// `civil_from_days` 的逆运算。
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = i64::from((month + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_millis_round_trip_matches_the_storage_format() {
        assert_eq!(format_utc_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            format_utc_millis(1_700_000_000_123),
            "2023-11-14T22:13:20.123Z"
        );
        assert!(format_utc_millis(1_700_000_000_000) < format_utc_millis(1_700_000_001_000));
        for value in [
            "1970-01-01T00:00:00.000Z",
            "2023-11-14T22:13:20.123Z",
            "2024-02-29T23:59:59.999Z",
        ] {
            assert_eq!(
                parse_rfc3339_millis(value)
                    .map(format_utc_millis)
                    .as_deref(),
                Some(value)
            );
        }
    }

    #[test]
    fn rfc3339_offsets_and_fractions_normalize_to_utc() {
        assert_eq!(
            parse_rfc3339_millis("2026-01-01T08:00:00+08:00").map(format_utc_millis),
            Some("2026-01-01T00:00:00.000Z".to_owned())
        );
        assert_eq!(
            parse_rfc3339_millis("2025-12-31T19:00:00-05:00").map(format_utc_millis),
            Some("2026-01-01T00:00:00.000Z".to_owned())
        );
        assert_eq!(
            parse_rfc3339_millis("2026-01-01t00:00:00.5z").map(format_utc_millis),
            Some("2026-01-01T00:00:00.500Z".to_owned())
        );
        assert_eq!(
            parse_rfc3339_millis("2026-01-01T00:00:00.123456Z").map(format_utc_millis),
            Some("2026-01-01T00:00:00.123Z".to_owned())
        );
    }

    #[test]
    fn rfc3339_rejects_malformed_values() {
        for value in [
            "",
            "2026-01-01",
            "2026-13-01T00:00:00Z",
            "2026-02-30T00:00:00Z",
            "2026-01-01T24:00:00Z",
            "2026-01-01T00:00:00",
            "2026-01-01T00:00:00+8:00",
            "2026-01-01T00:00:00.1234567890Z",
            "not a timestamp",
        ] {
            assert!(
                parse_rfc3339_millis(value).is_none(),
                "{value} must be rejected"
            );
        }
    }
}
