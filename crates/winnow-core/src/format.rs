//! Sizes, counts and dates as the UI shows them.

/// A size in bytes, the way the system's file manager writes it: 1024-based
/// on Windows ("1.5 GB" as Explorer shows it), 1000-based on macOS (as
/// Finder does).
pub fn size(bytes: u64) -> String {
    let base = if cfg!(target_os = "macos") {
        1000.
    } else {
        1024.
    };
    size_in(bytes, base)
}

fn size_in(bytes: u64, base: f64) -> String {
    const UNITS: [&str; 6] = ["KB", "MB", "GB", "TB", "PB", "EB"];
    if bytes < base as u64 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / base;
    let mut unit = 0;
    while v >= base && unit < UNITS.len() - 1 {
        v /= base;
        unit += 1;
    }
    let digits = if v >= 100. {
        0
    } else if v >= 10. {
        1
    } else {
        2
    };
    format!("{v:.digits$} {}", UNITS[unit])
}

/// A count with thousands separators: 1,234,567.
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `part` as a percentage of `whole`, with one decimal under 10%.
pub fn percent(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "–".into();
    }
    let p = part as f64 * 100. / whole as f64;
    if p < 10. {
        format!("{p:.1}%")
    } else {
        format!("{p:.0}%")
    }
}

/// A date (UTC) from seconds since 1970, as 2026-12-11.
pub fn date(secs: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    let days = secs.div_euclid(86_400);
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_like_a_file_manager() {
        assert_eq!(size_in(0, 1024.), "0 B");
        assert_eq!(size_in(1023, 1024.), "1023 B");
        assert_eq!(size_in(1536, 1024.), "1.50 KB");
        assert_eq!(size_in(15 * 1024 * 1024, 1024.), "15.0 MB");
        assert_eq!(size_in(250 * 1024 * 1024 * 1024, 1024.), "250 GB");
        assert_eq!(size_in(2_000_000_000_000, 1000.), "2.00 TB");
    }

    #[test]
    fn counts_have_thousands_separators() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1000), "1,000");
        assert_eq!(count(1_234_567), "1,234,567");
    }

    #[test]
    fn percentages_keep_a_decimal_when_small() {
        assert_eq!(percent(1, 0), "–");
        assert_eq!(percent(5, 100), "5.0%");
        assert_eq!(percent(1, 3), "33%");
    }

    #[test]
    fn dates_are_written_year_first() {
        assert_eq!(date(0), "");
        assert_eq!(date(86_400), "1970-01-02");
        assert_eq!(date(1_765_411_200), "2025-12-11");
        assert_eq!(date(951_782_400), "2000-02-29");
    }
}
