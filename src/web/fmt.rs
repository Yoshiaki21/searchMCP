//! WebUI の表示・入力の変換（金額、日時、数値）

use chrono::DateTime;
use chrono_tz::Tz;

/// マイクロドル → "$1.2345"
pub fn usd(micros: i64) -> String {
    let sign = if micros < 0 { "-" } else { "" };
    let m = micros.unsigned_abs();
    format!("{sign}${}.{:04}", m / 1_000_000, (m % 1_000_000) / 100)
}

/// マイクロドル → 円換算 "¥12.3" / "¥1,234"
pub fn jpy(micros: i64, fx: f64) -> String {
    let yen = micros as f64 / 1e6 * fx;
    if yen.abs() < 100.0 {
        format!("¥{yen:.1}")
    } else {
        format!("¥{}", group(yen.round() as i64))
    }
}

/// 3桁区切り
pub fn group(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// マイクロドル → 入力欄の値 "1.5"（None は空欄）
pub fn usd_input(micros: Option<i64>) -> String {
    match micros {
        None => String::new(),
        Some(m) => {
            let s = format!("{}.{:06}", m / 1_000_000, (m % 1_000_000).abs());
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        }
    }
}

/// 入力欄の "1.5" → マイクロドル。空欄は None。負の値・小数7桁以上はエラー
pub fn parse_usd(s: &str) -> Result<Option<i64>, String> {
    let s = s.trim().trim_start_matches('$').replace(',', "");
    if s.is_empty() {
        return Ok(None);
    }
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    if int.is_empty() && frac.is_empty()
        || !int.chars().all(|c| c.is_ascii_digit())
        || !frac.chars().all(|c| c.is_ascii_digit())
    {
        return Err(format!("金額「{s}」を数値として読めません"));
    }
    if frac.len() > 6 {
        return Err(format!("金額「{s}」は小数6桁（マイクロドル）までです"));
    }
    let int: i64 = if int.is_empty() {
        0
    } else {
        int.parse()
            .map_err(|_| format!("金額「{s}」が大きすぎます"))?
    };
    let frac: i64 = format!("{frac:0<6}").parse().unwrap_or(0);
    int.checked_mul(1_000_000)
        .and_then(|v| v.checked_add(frac))
        .map(Some)
        .ok_or_else(|| format!("金額「{s}」が大きすぎます"))
}

/// 整数の入力欄。空欄は None
pub fn parse_int(s: &str, label: &str, min: i64, max: i64) -> Result<Option<i64>, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let v: i64 = s
        .parse()
        .map_err(|_| format!("{label}「{s}」を整数として読めません"))?;
    if v < min || v > max {
        return Err(format!("{label}は {min}〜{max} の範囲で指定してください"));
    }
    Ok(Some(v))
}

/// UTC の RFC3339 → 設定タイムゾーンの "2026-11-08 12:34:56"
pub fn local_time(rfc3339: &str, tz: Tz) -> String {
    DateTime::parse_from_rfc3339(rfc3339)
        .map(|t| t.with_timezone(&tz).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|_| rfc3339.to_string())
}

pub fn opt_int(v: Option<i64>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_roundtrip() {
        assert_eq!(usd(4000), "$0.0040");
        assert_eq!(usd(10_000_000), "$10.0000");
        assert_eq!(parse_usd("10").unwrap(), Some(10_000_000));
        assert_eq!(parse_usd("0.004").unwrap(), Some(4000));
        assert_eq!(parse_usd("$1,000.5").unwrap(), Some(1_000_500_000));
        assert_eq!(parse_usd(" ").unwrap(), None);
        assert!(parse_usd("-1").is_err());
        assert!(parse_usd("1.0000001").is_err());
        assert!(parse_usd("abc").is_err());
        assert!(parse_usd(".").is_err());
        assert_eq!(usd_input(Some(1_500_000)), "1.5");
        assert_eq!(usd_input(Some(10_000_000)), "10");
        assert_eq!(usd_input(Some(4000)), "0.004");
        assert_eq!(usd_input(None), "");
    }

    #[test]
    fn yen_and_grouping() {
        assert_eq!(jpy(4000, 150.0), "¥0.6");
        assert_eq!(jpy(10_000_000, 150.0), "¥1,500");
        assert_eq!(group(1234567), "1,234,567");
        assert_eq!(group(12), "12");
    }

    #[test]
    fn ints() {
        assert_eq!(parse_int("20", "x", 1, 100).unwrap(), Some(20));
        assert_eq!(parse_int("", "x", 1, 100).unwrap(), None);
        assert!(parse_int("0", "x", 1, 100).is_err());
        assert!(parse_int("a", "x", 1, 100).is_err());
    }

    #[test]
    fn time_in_tz() {
        assert_eq!(
            local_time("2026-11-08T15:00:00+00:00", chrono_tz::Asia::Tokyo),
            "2026-11-09 00:00:00"
        );
    }
}
