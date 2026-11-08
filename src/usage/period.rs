//! 日次・月次の境界の計算。設定したタイムゾーンとリセット日で決める。

use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};
use chrono_tz::Tz;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Periods {
    /// 設定タイムゾーンでの今日
    pub today: NaiveDate,
    pub tomorrow: NaiveDate,
    /// 当月の期間の初日（含む）
    pub month_start: NaiveDate,
    /// 次の期間の初日（含まない）= 次のリセット日
    pub next_month_start: NaiveDate,
}

pub fn parse_tz(s: &str) -> Tz {
    s.parse().unwrap_or(chrono_tz::Asia::Tokyo)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("valid month");
    let next = first + Months::new(1);
    (next - first).num_days() as u32
}

/// その月のリセット日（存在しない日なら月末）
fn reset_date(year: i32, month: u32, reset_day: u32) -> NaiveDate {
    let d = reset_day.clamp(1, 31).min(days_in_month(year, month));
    NaiveDate::from_ymd_opt(year, month, d).expect("valid reset date")
}

pub fn periods(now: DateTime<Utc>, tz: Tz, reset_day: u32) -> Periods {
    let today = now.with_timezone(&tz).date_naive();
    let this_reset = reset_date(today.year(), today.month(), reset_day);
    let month_start = if today >= this_reset {
        this_reset
    } else {
        let prev = today
            .with_day(1)
            .expect("day 1 exists")
            .checked_sub_months(Months::new(1))
            .expect("date in range");
        reset_date(prev.year(), prev.month(), reset_day)
    };
    let next_base = month_start
        .with_day(1)
        .expect("day 1 exists")
        .checked_add_months(Months::new(1))
        .expect("date in range");
    Periods {
        today,
        tomorrow: today + Days::new(1),
        month_start,
        next_month_start: reset_date(next_base.year(), next_base.month(), reset_day),
    }
}

pub fn day_str(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }
    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn day_boundary_uses_timezone() {
        let tz = parse_tz("Asia/Tokyo");
        // UTC 14:59 = JST 23:59、UTC 15:00 = 翌日 JST 0:00
        assert_eq!(
            periods(utc(2026, 11, 8, 14), tz, 1).today,
            date(2026, 11, 8)
        );
        assert_eq!(
            periods(utc(2026, 11, 8, 15), tz, 1).today,
            date(2026, 11, 9)
        );
    }

    #[test]
    fn month_boundary_with_reset_day_1() {
        let tz = parse_tz("Asia/Tokyo");
        let p = periods(utc(2026, 11, 30, 15), tz, 1); // JST 12/1 0:00
        assert_eq!(p.month_start, date(2026, 12, 1));
        assert_eq!(p.next_month_start, date(2027, 1, 1));
        let p = periods(utc(2026, 11, 30, 14), tz, 1); // JST 11/30 23:00
        assert_eq!(p.month_start, date(2026, 11, 1));
        assert_eq!(p.next_month_start, date(2026, 12, 1));
    }

    #[test]
    fn reset_day_after_month_end_clamps() {
        let tz = parse_tz("UTC");
        // リセット日31日: 2月は28日がリセット日になる
        let p = periods(utc(2027, 2, 27, 0), tz, 31);
        assert_eq!(p.month_start, date(2027, 1, 31));
        assert_eq!(p.next_month_start, date(2027, 2, 28));
        let p = periods(utc(2027, 2, 28, 0), tz, 31);
        assert_eq!(p.month_start, date(2027, 2, 28));
        assert_eq!(p.next_month_start, date(2027, 3, 31));
        // リセット日15日、月の途中
        let p = periods(utc(2026, 1, 10, 0), tz, 15);
        assert_eq!(p.month_start, date(2025, 12, 15));
        assert_eq!(p.next_month_start, date(2026, 1, 15));
    }

    #[test]
    fn invalid_tz_falls_back_to_tokyo() {
        assert_eq!(parse_tz("Nowhere/Invalid"), chrono_tz::Asia::Tokyo);
    }
}
