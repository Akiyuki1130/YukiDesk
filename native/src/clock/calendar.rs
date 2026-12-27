use super::years::YEARS;
use windows::Win32::Foundation::SYSTEMTIME;

pub(super) const WEEK: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];

fn year_start(year: i32) -> i32 {
    let y = year - 1;
    365 * y + y / 4 - y / 100 + y / 400
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Date {
    pub y: i32,
    pub m: i32,
    pub d: i32,
}
impl From<SYSTEMTIME> for Date {
    fn from(v: SYSTEMTIME) -> Self {
        Self {
            y: v.wYear.into(),
            m: v.wMonth.into(),
            d: v.wDay.into(),
        }
    }
}
impl Date {
    fn ordinal(self) -> i32 {
        const MONTHS: [i32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
        let base = year_start(self.y);
        base + MONTHS[(self.m - 1) as usize] + self.d - 1
            + i32::from(self.m > 2 && year_start(self.y + 1) - base == 366)
    }
    pub fn weekday(self) -> usize {
        self.ordinal().rem_euclid(7) as usize
    }
    pub fn key(self) -> i32 {
        self.y * 10000 + self.m * 100 + self.d
    }
    pub fn first(self) -> Self {
        Self { d: 1, ..self }
    }
    pub fn month(self, delta: i32) -> Self {
        let cur = self.y * 12 + self.m - 1;
        let id = (cur + delta).clamp(1901 * 12, 2101 * 12 - 1);
        if id == cur {
            return self;
        }
        Self {
            y: id / 12,
            m: id % 12 + 1,
            d: 1,
        }
    }
    pub fn days(self) -> i32 {
        match self.m {
            2 => year_start(self.y + 1) - year_start(self.y) - 337,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }
    fn lunar(self) -> Option<Lunar> {
        let mut y = self.y;
        let day = self.ordinal();
        if y == 2101 || day < new_year(y)? {
            y -= 1;
        }
        let mut offset = day - new_year(y)?;
        let bits = packed(y)?;
        let leap = (bits >> 13) & 15;
        for i in 1..=if leap > 0 { 13 } else { 12 } {
            let n = 29 + ((bits >> (i - 1)) & 1);
            if offset < n {
                return Some(Lunar {
                    y,
                    m: i - i32::from(leap > 0 && i >= leap),
                    d: offset + 1,
                    leap: i == leap,
                });
            }
            offset -= n;
        }
        None
    }
    fn solar_festival(self) -> Option<&'static str> {
        Some(match self.m * 100 + self.d {
            101 => "元旦",
            214 => "情人节",
            308 => "妇女节",
            312 => "植树节",
            401 => "愚人节",
            501 => "劳动节",
            504 => "青年节",
            601 => "儿童节",
            701 => "建党节",
            801 => "建军节",
            910 => "教师节",
            1001 => "国庆节",
            1225 => "圣诞节",
            _ => return None,
        })
    }
    pub fn caption(self) -> String {
        let lunar = self.lunar();
        let mut text = vec![format!(
            "{}月{}日 周{}",
            self.m,
            self.d,
            WEEK[self.weekday()]
        )];
        if let Some(l) = lunar {
            text.push(l.label());
        }
        text.extend(
            [
                lunar.and_then(|l| l.festival(self)),
                self.solar_festival(),
                self.term(),
            ]
            .into_iter()
            .flatten()
            .map(str::to_owned),
        );
        text.join(" · ")
    }
    fn term(self) -> Option<&'static str> {
        let idx = (self.m - 1) * 2;
        [idx, idx + 1]
            .into_iter()
            .find(|i| solar_term(self.y, *i) == self.ordinal())
            .map(|i| TERMS[i as usize])
    }
}

fn packed(y: i32) -> Option<i32> {
    YEARS.get((y - 1901) as usize).map(|x| *x as i32)
}
fn new_year(y: i32) -> Option<i32> {
    Some(year_start(y) + (packed(y)? >> 17))
}

#[derive(Clone, Copy)]
struct Lunar {
    y: i32,
    m: i32,
    d: i32,
    leap: bool,
}

impl Lunar {
    fn label(self) -> String {
        let stem = (self.y - 4) as usize % 10;
        let branch = (self.y - 4) as usize % 12;
        let ch = |src: &str, i: usize| src.chars().nth(i).unwrap_or(' ');
        let day = match self.d {
            10 => "初十".into(),
            20 => "二十".into(),
            30 => "三十".into(),
            _ => format!(
                "{}{}",
                ch("初十廿", (self.d / 10) as usize),
                ch("十一二三四五六七八九", (self.d % 10) as usize)
            ),
        };
        format!(
            "{}{}{}年 {}{}月{}",
            ch("甲乙丙丁戊己庚辛壬癸", stem),
            ch("子丑寅卯辰巳午未申酉戌亥", branch),
            ch("鼠牛虎兔龙蛇马羊猴鸡狗猪", branch),
            if self.leap { "闰" } else { "" },
            ch("正二三四五六七八九十冬腊", (self.m - 1) as usize),
            day
        )
    }
    fn festival(self, date: Date) -> Option<&'static str> {
        if new_year(self.y + 1) == Some(date.ordinal() + 1) {
            return Some("除夕");
        }
        if self.leap {
            return None;
        }
        Some(match self.m * 100 + self.d {
            101 => "春节",
            115 => "元宵节",
            202 => "龙抬头",
            303 => "上巳节",
            505 => "端午节",
            707 => "七夕节",
            715 => "中元节",
            815 => "中秋节",
            909 => "重阳节",
            1208 => "腊八节",
            1223 => "小年",
            _ => return None,
        })
    }
}

const TERMS: [&str; 24] = [
    "小寒", "大寒", "立春", "雨水", "惊蛰", "春分", "清明", "谷雨", "立夏", "小满", "芒种", "夏至",
    "小暑", "大暑", "立秋", "处暑", "白露", "秋分", "寒露", "霜降", "立冬", "小雪", "大雪", "冬至",
];

// 沿用 2.x 的太阳黄经迭代算法。所有节气均按北京时间归日，按年份缓存避免重复迭代。
fn compute_solar_term(year: i32, index: i32) -> i32 {
    fn longitude(day: f64) -> f64 {
        let t = (day - year_start(2000) as f64 - 0.5) / 36525.;
        let mean = 280.46646 + 36000.76983 * t + 0.0003032 * t * t;
        let m = (357.52911 + 35999.05029 * t - 0.0001537 * t * t).to_radians();
        let c = (1.914602 - 0.004817 * t - 0.000014 * t * t) * m.sin()
            + (0.019993 - 0.000101 * t) * (2. * m).sin()
            + 0.000289 * (3. * m).sin();
        (mean + c).rem_euclid(360.)
    }
    let target = ((285 + 15 * index) % 360) as f64;
    let mut day = year_start(year) as f64;
    day += (target - longitude(day)).rem_euclid(360.) / 0.98565;
    for _ in 0..8 {
        let diff = (target - longitude(day) + 540.) % 360. - 180.;
        day += diff / 0.98565;
        if diff.abs() < 0.00002 {
            break;
        }
    }
    (day + 8. / 24.).floor() as i32
}

fn solar_term(year: i32, index: i32) -> i32 {
    use std::sync::{LazyLock, Mutex};
    static CACHE: LazyLock<Mutex<Vec<(i32, [i32; 24])>>> = LazyLock::new(|| Mutex::new(Vec::new()));
    if let Ok(mut cache) = CACHE.lock() {
        if let Some((_, terms)) = cache.iter().find(|(y, _)| *y == year) {
            return terms[index as usize];
        }
        let terms: [i32; 24] = std::array::from_fn(|i| compute_solar_term(year, i as i32));
        if cache.len() >= 8 {
            cache.remove(0);
        }
        let val = terms[index as usize];
        cache.push((year, terms));
        return val;
    }
    compute_solar_term(year, index)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn date(y: i32, m: i32, d: i32) -> Date {
        Date { y, m, d }
    }
    #[test]
    fn recognises_holidays_leap_month_and_solar_terms() {
        assert_eq!(
            date(2026, 2, 17).caption(),
            "2月17日 周二 · 丙午马年 正月初一 · 春节"
        );
        assert!(date(2026, 2, 16).caption().ends_with("除夕"));
        assert!(date(2025, 7, 25).caption().contains("闰六月初一"));
        assert_eq!(date(2026, 4, 5).term(), Some("清明"));
        assert_eq!(date(2026, 6, 21).term(), Some("夏至"));
        assert_eq!(date(2000, 2, 1).days(), 29);
        assert_eq!(date(2100, 2, 1).days(), 28);
        assert_eq!(date(2025, 12, 31).month(1), date(2026, 1, 1));
        assert_eq!(date(2026, 1, 1).month(-1), date(2025, 12, 1));
        assert!(date(1901, 1, 1).lunar().is_none());
    }
    #[test]
    fn validates_all_lunar_year_boundaries() {
        for y in 1901..2100 {
            let bits = packed(y).unwrap();
            let months = 12 + i32::from(bits >> 13 & 15 != 0);
            let days = months * 29 + (bits & 8191).count_ones() as i32;
            assert_eq!(new_year(y).unwrap() + days, new_year(y + 1).unwrap(), "{y}");
        }
    }
}
