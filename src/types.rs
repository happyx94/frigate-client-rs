use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize};

/// A Frigate time: Unix seconds with a fractional part, the way Frigate sends it.
///
/// Decodes from a number, a numeric string, an RFC 3339 string or `null` (zero). Converts to and
/// from [`SystemTime`].
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct Timestamp(pub f64);

impl Timestamp {
    /// The current time.
    pub fn now() -> Self {
        SystemTime::now().into()
    }

    /// Seconds since the Unix epoch.
    pub fn from_secs(secs: f64) -> Self {
        Timestamp(secs)
    }

    /// Seconds since the Unix epoch.
    pub fn as_secs(self) -> f64 {
        self.0
    }

    /// True when the timestamp is unset (zero).
    pub fn is_zero(self) -> bool {
        self.0 == 0.0
    }

    /// The timestamp as a [`SystemTime`], rounded to the microsecond, which is the precision Frigate
    /// works in. `None` when it is not finite or out of the platform's range.
    pub fn to_system_time(self) -> Option<SystemTime> {
        let micros = (self.0 * 1e6).round();
        if !micros.is_finite() || micros.abs() >= u64::MAX as f64 {
            return None;
        }
        let d = Duration::from_micros(micros.abs() as u64);
        if micros >= 0.0 {
            UNIX_EPOCH.checked_add(d)
        } else {
            UNIX_EPOCH.checked_sub(d)
        }
    }

    /// Adds seconds, which may be negative.
    pub fn offset(self, secs: f64) -> Self {
        Timestamp(self.0 + secs)
    }
}

impl From<SystemTime> for Timestamp {
    fn from(t: SystemTime) -> Self {
        match t.duration_since(UNIX_EPOCH) {
            Ok(d) => Timestamp(d.as_secs_f64()),
            Err(e) => Timestamp(-e.duration().as_secs_f64()),
        }
    }
}

impl From<f64> for Timestamp {
    fn from(secs: f64) -> Self {
        Timestamp(secs)
    }
}

/// Formats the way Frigate puts times in IDs and URLs: plain decimal, no exponent.
impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Timestamp;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a Unix time in seconds, a numeric string, an RFC 3339 string or null")
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Timestamp, E> {
                Ok(Timestamp(v))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Timestamp, E> {
                Ok(Timestamp(v as f64))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Timestamp, E> {
                Ok(Timestamp(v as f64))
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Timestamp, E> {
                let s = s.trim();
                if s.is_empty() {
                    return Ok(Timestamp(0.0));
                }
                if let Ok(f) = s.parse::<f64>() {
                    if f.is_finite() {
                        return Ok(Timestamp(f));
                    }
                }
                parse_rfc3339(s)
                    .map(Timestamp)
                    .ok_or_else(|| E::custom(format!("bad timestamp {s:?}")))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Timestamp, E> {
                Ok(Timestamp(0.0))
            }
            fn visit_none<E: de::Error>(self) -> Result<Timestamp, E> {
                Ok(Timestamp(0.0))
            }
            fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Timestamp, D::Error> {
                Timestamp::deserialize(d)
            }
        }
        d.deserialize_any(V)
    }
}

/// Parses `YYYY-MM-DD[T ]HH:MM:SS[.frac][Z|±HH:MM]`. No zone means UTC.
fn parse_rfc3339(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let part = b.get(r)?;
        if part.is_empty() || !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    if b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut i = 19;
    let mut frac = 0.0;
    if b.get(i) == Some(&b'.') {
        let start = i + 1;
        i = start;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
        frac = format!("0.{}", &s[start..i]).parse().ok()?;
    }
    let offset = match b.get(i) {
        None => 0,
        Some(b'Z' | b'z') if i + 1 == b.len() => 0,
        Some(&sign @ (b'+' | b'-')) if b.len() == i + 6 && b[i + 3] == b':' => {
            let o = num(i + 1..i + 3)? * 3600 + num(i + 4..i + 6)? * 60;
            if sign == b'+' { o } else { -o }
        }
        _ => return None,
    };
    let days = days_from_civil(y, mo, d);
    Some((days * 86400 + h * 3600 + mi * 60 + sec - offset) as f64 + frac)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// How Frigate rates a review item.
///
/// Two values are equal when their wire values are, so `Severity::Other("alert".into())` equals
/// [`Severity::Alert`]. Build values from strings with `From` to get the known variants. When a
/// later version of the crate learns a new value, it moves out of `Other` into its own variant, so
/// compare with [`as_str`](Self::as_str) if you match on a value the crate doesn't know yet.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Severity {
    /// Shown under Alerts.
    Alert,
    /// Shown under Detections.
    Detection,
    /// A value this version of the crate does not know, kept as Frigate sent it.
    Other(String),
}

impl Severity {
    /// The value Frigate uses on the wire.
    pub fn as_str(&self) -> &str {
        match self {
            Severity::Alert => "alert",
            Severity::Detection => "detection",
            Severity::Other(s) => s,
        }
    }

    /// Whether this is a value the crate knows, `alert` or `detection`.
    pub fn is_known(&self) -> bool {
        !matches!(self, Severity::Other(_))
    }
}

impl PartialEq for Severity {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Severity {}

impl std::hash::Hash for Severity {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.as_str().hash(h);
    }
}

impl From<&str> for Severity {
    fn from(s: &str) -> Self {
        match s {
            "alert" => Severity::Alert,
            "detection" => Severity::Detection,
            other => Severity::Other(other.to_owned()),
        }
    }
}

impl From<String> for Severity {
    fn from(s: String) -> Self {
        match s.as_str() {
            "alert" => Severity::Alert,
            "detection" => Severity::Detection,
            _ => Severity::Other(s),
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Severity {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Severity {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        String::deserialize(d).map(Severity::from)
    }
}

/// A sub-object Frigate saw on a tracked object, such as a face or a license plate.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Attribute {
    /// What it is, such as `face`.
    #[serde(default, deserialize_with = "nullable")]
    pub label: String,
    /// `[x, y, width, height]`, relative to the frame.
    #[serde(default, deserialize_with = "nullable")]
    pub r#box: Vec<f64>,
    /// Detection score, 0 to 1.
    #[serde(default, deserialize_with = "nullable")]
    pub score: f64,
    /// Fields not listed above.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Decodes `null` as the type's default.
pub(crate) fn nullable<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Decodes a count that Frigate may send as `null` (a SQL sum over no rows), a float or a numeric
/// string. Anything that isn't a finite, non-negative number reads as 0.
pub(crate) fn count<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    let n = match v {
        Some(serde_json::Value::Number(n)) => n.as_f64(),
        Some(serde_json::Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    Ok(match n {
        Some(f) if f.is_finite() && f > 0.0 => f.round() as u64,
        _ => 0,
    })
}

/// A sub label is a string over REST but `["name", score]` in some payloads. Keeps the name.
pub(crate) fn sub_label<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Name(String),
        Scored(Vec<serde_json::Value>),
    }
    Ok(match Option::<Raw>::deserialize(d)? {
        None => None,
        Some(Raw::Name(s)) => Some(s),
        Some(Raw::Scored(v)) => v.first().and_then(|n| n.as_str()).map(str::to_owned),
    }
    .filter(|s| !s.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(json: &str) -> Timestamp {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn decode_forms() {
        assert_eq!(ts("1734567890.123456").0, 1734567890.123456);
        assert_eq!(ts("1734567890").0, 1734567890.0);
        assert_eq!(ts("\"1.5\"").0, 1.5);
        assert_eq!(ts("null").0, 0.0);
        assert_eq!(ts("\"\"").0, 0.0);
        assert_eq!(ts("\"1970-01-02T00:00:00Z\"").0, 86400.0);
        assert_eq!(ts("\"2024-12-19T00:24:50.5Z\"").0, 1734567890.5);
        assert_eq!(ts("\"2024-12-19T01:24:50+01:00\"").0, 1734567890.0);
        assert_eq!(ts("\"2024-12-18T16:24:50-08:00\"").0, 1734567890.0);
        assert_eq!(ts("\"2024-12-19 00:24:50\"").0, 1734567890.0);
        assert_eq!(ts("\"1969-12-31T23:59:59Z\"").0, -1.0);
        assert!(serde_json::from_str::<Timestamp>("\"yesterday\"").is_err());
        assert!(serde_json::from_str::<Timestamp>("\"2024-13-01T00:00:00Z\"").is_err());
        assert!(serde_json::from_str::<Timestamp>("\"2024-12-19T00:24:50+0100\"").is_err());
        assert!(serde_json::from_str::<Timestamp>("\"NaN\"").is_err());
        assert!(serde_json::from_str::<Timestamp>("true").is_err());
    }

    #[test]
    fn option_null() {
        let v: Option<Timestamp> = serde_json::from_str("null").unwrap();
        assert!(v.is_none());
        let v: Option<Timestamp> = serde_json::from_str("2.5").unwrap();
        assert_eq!(v, Some(Timestamp(2.5)));
    }

    #[test]
    fn display_and_system_time() {
        assert_eq!(
            Timestamp(1734567890.123456).to_string(),
            "1734567890.123456"
        );
        assert_eq!(Timestamp(1734567890.0).to_string(), "1734567890");
        let t = Timestamp(1734567890.123456).to_system_time().unwrap();
        let back = Timestamp::from(t);
        assert!((back.0 - 1734567890.123456).abs() < 1e-6);
        assert_eq!(
            Timestamp(-1.5).to_system_time(),
            Some(UNIX_EPOCH - Duration::from_millis(1500))
        );
        assert_eq!(Timestamp(f64::NAN).to_system_time(), None);
        assert_eq!(Timestamp(1e300).to_system_time(), None);
        let _ = Timestamp(-2e10).to_system_time();
        assert!(Timestamp::default().is_zero());
    }

    #[test]
    fn severity() {
        let s: Severity = serde_json::from_str("\"alert\"").unwrap();
        assert_eq!(s, Severity::Alert);
        let s: Severity = serde_json::from_str("\"something_new\"").unwrap();
        assert_eq!(s, Severity::Other("something_new".into()));
        assert!(!s.is_known());
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"something_new\"");
        assert_eq!(Severity::Detection.as_str(), "detection");
        assert_eq!(Severity::from("alert"), Severity::Alert);
        assert_eq!(Severity::Alert.to_string(), "alert");
        assert_eq!(Severity::Other("alert".into()), Severity::Alert);
    }
}
