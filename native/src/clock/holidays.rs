//! 中国法定节假日「休 / 班」徽章表与“距下一假期还有 N 天”计算器（内置 2025–2027 历表）。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DayMark {
    Rest, // 休（法定放假）
    Work, // 班（调休补班）
}

struct HolidaySpan {
    name: &'static str,
    year: i32,
    month: u32,
    start_day: u32,
    end_day: u32,
}

// 主要法定放假区间（YYYY, MM, start_day..=end_day）
const REST_SPANS: &[HolidaySpan] = &[
    // 2025
    HolidaySpan { name: "元旦", year: 2025, month: 1, start_day: 1, end_day: 1 },
    HolidaySpan { name: "春节", year: 2025, month: 1, start_day: 28, end_day: 31 },
    HolidaySpan { name: "春节", year: 2025, month: 2, start_day: 1, end_day: 4 },
    HolidaySpan { name: "清明节", year: 2025, month: 4, start_day: 4, end_day: 6 },
    HolidaySpan { name: "劳动节", year: 2025, month: 5, start_day: 1, end_day: 5 },
    HolidaySpan { name: "端午节", year: 2025, month: 5, start_day: 31, end_day: 31 },
    HolidaySpan { name: "端午节", year: 2025, month: 6, start_day: 1, end_day: 2 },
    HolidaySpan { name: "国庆中秋", year: 2025, month: 10, start_day: 1, end_day: 8 },
    // 2026
    HolidaySpan { name: "元旦", year: 2026, month: 1, start_day: 1, end_day: 3 },
    HolidaySpan { name: "春节", year: 2026, month: 2, start_day: 15, end_day: 23 },
    HolidaySpan { name: "清明节", year: 2026, month: 4, start_day: 4, end_day: 6 },
    HolidaySpan { name: "劳动节", year: 2026, month: 5, start_day: 1, end_day: 5 },
    HolidaySpan { name: "端午节", year: 2026, month: 6, start_day: 19, end_day: 21 },
    HolidaySpan { name: "中秋节", year: 2026, month: 9, start_day: 25, end_day: 27 },
    HolidaySpan { name: "国庆节", year: 2026, month: 10, start_day: 1, end_day: 7 },
    // 2027
    HolidaySpan { name: "元旦", year: 2027, month: 1, start_day: 1, end_day: 3 },
    HolidaySpan { name: "春节", year: 2027, month: 2, start_day: 5, end_day: 11 },
    HolidaySpan { name: "清明节", year: 2027, month: 4, start_day: 3, end_day: 5 },
    HolidaySpan { name: "劳动节", year: 2027, month: 5, start_day: 1, end_day: 5 },
    HolidaySpan { name: "端午节", year: 2027, month: 6, start_day: 9, end_day: 11 },
    HolidaySpan { name: "中秋节", year: 2027, month: 9, start_day: 15, end_day: 17 },
    HolidaySpan { name: "国庆节", year: 2027, month: 10, start_day: 1, end_day: 7 },
];

// 调休补班日期 (YYYY, MM, DD)
const WORK_DAYS: &[(i32, u32, u32)] = &[
    (2025, 1, 26),
    (2025, 2, 8),
    (2025, 4, 27),
    (2025, 9, 28),
    (2025, 10, 11),
    (2026, 1, 4),
    (2026, 2, 14),
    (2026, 2, 28),
    (2026, 5, 9),
    (2026, 9, 20),
    (2026, 10, 10),
    (2027, 2, 14),
    (2027, 9, 26),
    (2027, 10, 9),
];

pub fn mark(year: i32, month: u32, day: u32) -> Option<DayMark> {
    if WORK_DAYS.contains(&(year, month, day)) {
        return Some(DayMark::Work);
    }
    if REST_SPANS
        .iter()
        .any(|s| s.year == year && s.month == month && (s.start_day..=s.end_day).contains(&day))
    {
        return Some(DayMark::Rest);
    }
    None
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i32 {
    let y = y - i32::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u32;
    let m2 = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i32
}

/// 返回距离当前日期最近的下一法定假期 `(名称, 剩余天数)`，当天在假期中返回 `(名称, 0)`。
pub fn next_holiday(year: i32, month: u32, day: u32) -> Option<(&'static str, i32)> {
    let today = days_from_civil(year, month, day);
    let mut best: Option<(&'static str, i32)> = None;
    for s in REST_SPANS {
        let start = days_from_civil(s.year, s.month, s.start_day);
        let end = days_from_civil(s.year, s.month, s.end_day);
        if today >= start && today <= end {
            return Some((s.name, 0));
        }
        if start > today {
            let diff = start - today;
            if best.is_none_or(|(_, d)| diff < d) {
                best = Some((s.name, diff));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_rest_work_and_countdown() {
        assert_eq!(mark(2026, 10, 1), Some(DayMark::Rest));
        assert_eq!(mark(2026, 10, 10), Some(DayMark::Work));
        assert_eq!(next_holiday(2026, 9, 28), Some(("国庆节", 3)));
        assert_eq!(next_holiday(2026, 10, 2), Some(("国庆节", 0)));
    }
}
