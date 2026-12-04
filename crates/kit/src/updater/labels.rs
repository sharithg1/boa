//! Dates and labels around releases: RFC 3339 parsing (`pub_date`, build
//! dates), "Nov 15, 2026 (today)" and the Mac architecture names.

/// "Apple Silicon" / "Intel"; other architectures as given.
pub fn arch_label(arch: &str) -> &str {
    match arch {
        "aarch64" => "Apple Silicon",
        "x86_64" => "Intel",
        other => other,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// (year, month, day) of a day number since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Milliseconds since the epoch of an ISO 8601 / RFC 3339 date-time
/// (`2026-11-10T12:00:00Z`, `…+02:00`, fractional seconds) or a bare date
/// (`2026-11-10`). A time without an offset is taken as UTC.
pub fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| -> Option<u32> {
        let t = s.get(r)?;
        t.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| t.parse().ok())?
    };
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (y, mo, d) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&mo) || d == 0 || d > month_days[(mo - 1) as usize] {
        return None;
    }
    let mut ms = days_from_civil(i64::from(y), mo, d) * 86_400_000;
    if b.len() == 10 {
        return Some(ms);
    }
    if !matches!(b[10], b'T' | b't' | b' ') || b.len() < 16 || b[13] != b':' {
        return None;
    }
    let (h, mi) = (digits(11..13)?, digits(14..16)?);
    let mut i = 16;
    let mut sec = 0;
    if b.get(i) == Some(&b':') {
        sec = digits(17..19)?;
        i = 19;
        if b.get(i) == Some(&b'.') {
            let start = i + 1;
            i = start;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            if i == start {
                return None;
            }
            let frac = &s[start..i.min(start + 3)];
            ms += i64::from(frac.parse::<u32>().ok()?) * 10_i64.pow(3 - frac.len() as u32);
        }
    }
    if h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    ms += (i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(sec)) * 1000;
    match &s[i..] {
        "" | "Z" | "z" => Some(ms),
        off if off.len() == 6
            && matches!(off.as_bytes()[0], b'+' | b'-')
            && off.as_bytes()[3] == b':' =>
        {
            let oh = i64::from(digits(i + 1..i + 3)?);
            let om = i64::from(digits(i + 4..i + 6)?);
            let sign = if off.starts_with('-') { -1 } else { 1 };
            Some(ms - sign * (oh * 60 + om) * 60_000)
        }
        _ => None,
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "Oct 14, 2026 (2 days ago)": e.g. the build's commit date in an About
/// window; empty for a missing or bad date. `now_ms`: ms since the epoch.
/// The date is the UTC one.
pub fn release_date_label(iso: &str, now_ms: i64) -> String {
    let Some(at) = parse_rfc3339_ms(iso) else {
        return String::new();
    };
    let (y, m, d) = civil_from_days(at.div_euclid(86_400_000));
    let days = (now_ms - at).div_euclid(86_400_000);
    let ago = match days {
        i64::MIN..=0 => "today".to_owned(),
        1 => "1 day ago".to_owned(),
        n => format!("{n} days ago"),
    };
    format!("{} {d}, {y} ({ago})", MONTHS[(m - 1) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_mac_architectures_and_passes_others_through() {
        assert_eq!(arch_label("aarch64"), "Apple Silicon");
        assert_eq!(arch_label("x86_64"), "Intel");
        assert_eq!(arch_label("riscv64"), "riscv64");
    }

    fn now() -> i64 {
        parse_rfc3339_ms("2026-11-15T12:00:00Z").unwrap()
    }

    #[test]
    fn says_how_long_ago() {
        assert_eq!(
            release_date_label("2026-11-15T08:00:00Z", now()),
            "Nov 15, 2026 (today)"
        );
        assert_eq!(
            release_date_label("2026-11-14T08:00:00Z", now()),
            "Nov 14, 2026 (1 day ago)"
        );
        assert_eq!(
            release_date_label("2026-11-10T12:00:00Z", now()),
            "Nov 10, 2026 (5 days ago)"
        );
    }

    #[test]
    fn is_empty_for_a_missing_or_bad_date() {
        assert_eq!(release_date_label("", now()), "");
        assert_eq!(release_date_label("not a date", now()), "");
    }

    #[test]
    fn parses_dates() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T01:00:00.250+01:00"), Some(250));
        assert_eq!(
            parse_rfc3339_ms("2000-02-29T00:00:00Z"),
            Some(951_782_400_000)
        );
        assert_eq!(parse_rfc3339_ms("2001-02-29T00:00:00Z"), None);
        assert_eq!(parse_rfc3339_ms("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_rfc3339_ms("2026-11-10T12:00:00 UTC"), None);
        assert_eq!(
            release_date_label("2024-02-29T23:59:59-00:00", now())
                .split(' ')
                .next(),
            Some("Feb")
        );
    }
}
