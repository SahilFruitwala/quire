//! The document's properties.

use crate::metadata::Metadata;

use super::super::model::Meta;

pub(super) fn meta(m: &Metadata) -> Meta {
    let text = |v: &Option<String>| v.clone().unwrap_or_default();
    Meta {
        title: text(&m.title),
        author: text(&m.author),
        subject: text(&m.subject),
        keywords: text(&m.keywords),
        created: m.creation_date.as_deref().and_then(utc),
        modified: m.mod_date.as_deref().and_then(utc),
    }
}

/// Days from 1970-01-01 to a date, and back (the calendar arithmetic of
/// 400-year eras).
#[allow(clippy::arithmetic_side_effects)] // years of four digits
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[allow(clippy::arithmetic_side_effects)] // days of four-digit years
fn date(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// An ISO 8601 date, its later parts optional, as `YYYY-MM-DDThh:mm:ssZ`.
#[allow(clippy::arithmetic_side_effects)] // small fields
pub(super) fn utc(iso: &str) -> Option<String> {
    let number = |from: usize, len: usize| -> Option<i64> {
        let s = iso.get(from..from.checked_add(len)?)?;
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    let year = number(0, 4)?;
    let month = number(5, 2).unwrap_or(1).clamp(1, 12);
    let day = number(8, 2).unwrap_or(1).clamp(1, 31);
    let hour = number(11, 2).unwrap_or(0).clamp(0, 23);
    let minute = number(14, 2).unwrap_or(0).clamp(0, 59);
    let second = number(17, 2).unwrap_or(0).clamp(0, 59);
    // Ahead of UTC by this many minutes.
    let zone = iso
        .get(11..)
        .and_then(|t| t.find(['+', '-']).map(|i| i + 11))
        .map_or(0, |i| {
            let sign = if iso.get(i..=i) == Some("-") { -1 } else { 1 };
            let h = number(i + 1, 2).unwrap_or(0).clamp(0, 23);
            let m = number(i + 4, 2).unwrap_or(0).clamp(0, 59);
            sign * (h * 60 + m)
        });
    let total = days(year, month, day) * 1440 + hour * 60 + minute - zone;
    let (y, m, d) = date(total.div_euclid(1440));
    let rest = total.rem_euclid(1440);
    (0..=9999).contains(&y).then(|| {
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{second:02}Z",
            rest / 60,
            rest % 60
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_in_utc() {
        let is = |a: &str, b: &str| assert_eq!(utc(a).as_deref(), Some(b), "{a}");
        is("2024-05-01T10:20:30+02:00", "2024-05-01T08:20:30Z");
        is("2024-03-01T00:30:00+01:00", "2024-02-29T23:30:00Z");
        is("2023-12-31T23:00:00-05:30", "2024-01-01T04:30:00Z");
        is("2024-05-01T10:20Z", "2024-05-01T10:20:00Z");
        is("2024", "2024-01-01T00:00:00Z");
        assert_eq!(utc("May 2024"), None);
        assert_eq!(utc(""), None);
    }
}
