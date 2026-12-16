//! UTC timestamps shared by the wire formats, saved configuration and live views.

use time::{OffsetDateTime, UtcDateTime, format_description::well_known::Rfc3339};

pub fn parse(input: &str) -> Option<UtcDateTime> {
    // The parser accepts any separator. Keep the existing T, t and space forms.
    if !matches!(input.as_bytes().get(10), Some(b'T' | b't' | b' ')) {
        return None;
    }
    // Applying a remote offset can move a valid local date outside the UTC range.
    OffsetDateTime::parse(input, &Rfc3339)
        .ok()?
        .checked_to_utc()
        .filter(|utc| (0..=9999).contains(&utc.year()))
}

pub fn clock(at: UtcDateTime) -> String {
    let (hour, minute, second) = at.as_hms();
    format!("{hour:02}:{minute:02}:{second:02}")
}

pub fn rfc3339(at: UtcDateTime) -> String {
    format_timestamp(at, "+00:00")
}

pub fn rfc3339_millis(at: UtcDateTime) -> String {
    let (hour, minute, second, millis) = at.as_hms_milli();
    format!(
        "{}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z",
        at.date()
    )
}

// Keep the existing groups of three fractional digits, including trailing zeros.
// Receipts and logs use a numeric offset. Saved credentials use Z.
fn format_timestamp(at: UtcDateTime, zone: &str) -> String {
    let date = at.date();
    let (hour, minute, second, nanos) = at.as_hms_nano();
    let base = format_args!("{date}T{hour:02}:{minute:02}:{second:02}");
    match nanos {
        0 => format!("{base}{zone}"),
        n if n.is_multiple_of(1_000_000) => format!("{base}.{:03}{zone}", at.millisecond()),
        n if n.is_multiple_of(1_000) => format!("{base}.{:06}{zone}", at.microsecond()),
        n => format!("{base}.{n:09}{zone}"),
    }
}

pub mod optional {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
    use time::UtcDateTime;

    pub fn serialize<S: Serializer>(value: &Option<UtcDateTime>, s: S) -> Result<S::Ok, S::Error> {
        value
            .map(|at| super::format_timestamp(at, "Z"))
            .serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<UtcDateTime>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|s| {
                super::parse(&s).ok_or_else(|| de::Error::custom("invalid RFC 3339 timestamp"))
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_keep_the_numeric_utc_offset_and_fractional_precision() {
        for fraction in ["", ".001", ".120", ".005010", ".000000010"] {
            let input = format!("2026-01-01T00:15:02{fraction}+05:30");
            let at = parse(&input).unwrap();
            assert_eq!(rfc3339(at), format!("2025-12-31T18:45:02{fraction}+00:00"));
        }
    }

    #[test]
    fn accepts_the_supported_timestamp_separators_and_rejects_junk() {
        let expected = Some(UtcDateTime::UNIX_EPOCH);
        assert_eq!(parse("1970-01-01T00:00:00Z"), expected);
        assert_eq!(parse("1970-01-01t00:00:00z"), expected);
        assert_eq!(parse("1970-01-01 01:00:00+01:00"), expected);
        assert_eq!(parse("1970-01-01!00:00:00Z"), None);
        assert_eq!(parse("1970-01-01T00:00:00"), None);
        assert_eq!(parse("1970-01-01T00:00:00Z trailing"), None);
    }

    #[test]
    fn rejects_offsets_that_move_the_utc_year_outside_rfc3339() {
        assert_eq!(parse("9999-12-31T23:59:59-01:00"), None);
        assert_eq!(parse("0000-01-01T00:00:00+01:00"), None);
    }
}
