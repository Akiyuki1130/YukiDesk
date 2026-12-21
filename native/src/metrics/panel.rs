use super::{Metrics, Snapshot};
use crate::draw::Canvas;
use std::sync::Arc;

fn num(v: Option<f64>, unit: &str) -> String {
    v.map_or_else(|| "—".into(), |x| format!("{x:.0}{unit}"))
}
fn rate(v: Option<f64>) -> String {
    let Some(v) = v else { return "—".into() };
    if v >= 1048576. {
        format!("{:.1} MB/s", v / 1048576.)
    } else if v >= 1024. {
        format!("{:.0} KB/s", v / 1024.)
    } else {
        format!("{v:.0} B/s")
    }
}
fn size(v: u64) -> String {
    format!("{:.1} GB", v as f64 / 1073741824.)
}

type History = [(f32, Arc<Snapshot>)];

struct Series {
    points: Vec<(f32, Option<f64>)>,
    max: Option<f64>,
}
impl Series {
    fn from(history: &History, get: impl Fn(&Snapshot) -> Option<f64>) -> Self {
        let points = history
            .iter()
            .map(|(t, s)| (*t, get(s)))
            .collect::<Vec<_>>();
        let max = points.iter().filter_map(|(_, v)| *v).reduce(f64::max);
        Self { points, max }
    }
    fn paint(&self, c: &Canvas, rect: [f32; 4], max: f64, color: u32) {
        let [x, y, w, h] = rect;
        let mut last = None;
        for &(t, v) in &self.points {
            let Some(v) = v else {
                last = None;
                continue;
            };
            let nx = x + w * t;
            let ny = y + h * (1. - (v / max).clamp(0., 1.) as f32);
            // 暂停、恢复和传感器失联留下的空档不应画成连续读数。
            if let Some((px, py)) = last
                && nx - px < w * 0.06
            {
                c.stroke(px, py, nx, ny, 1.9, color);
            }
            last = Some((nx, ny));
        }
        if let Some((x, y)) = last {
            c.fill(x - 3., y - 3., 6., 6., 3., color);
        }
    }
}

fn detail(c: &Canvas, x: f32, label: &str, value: &str, color: u32) {
    c.fill(x, 237., 169., 94., 16., c.card);
    c.text(label, x + 16., 249., 140., 24., 13., c.sub, false);
    c.text(value, x + 16., 276., 141., 41., 21., color, true);
}

fn battery(c: &Canvas, s: &Snapshot) {
    c.text("电池与供电", 22., 15., 342., 36., 19., c.fg, true);
    let Some(p) = s.battery else {
        c.center("未检测到系统电池", 20., 122., 346., 48., 16., c.sub, false);
        return;
    };
    let hue = if p.percent <= 20 && !p.charging {
        0xe66d53
    } else {
        c.accent
    };
    c.fill(18., 64., 350., 201., 18., c.card);
    // 半环仪表由独立等距刻度组成，缩放时不依赖位图资源。
    for i in 0..50 {
        let theta = std::f32::consts::PI * (i as f32 / 49. - 1.);
        let (dy, dx) = theta.sin_cos();
        let color = if 2 * i < p.percent { hue } else { c.line };
        c.stroke(
            193. + 91. * dx,
            181. + 91. * dy,
            193. + 103. * dx,
            181. + 103. * dy,
            3.4,
            color,
        );
    }
    c.center(
        &format!("{}%", p.percent),
        113.,
        117.,
        160.,
        61.,
        35.,
        c.fg,
        true,
    );
    c.center(&p.status(), 28., 199., 330., 35., 14., c.fg, false);
    c.fill(20., 286., 346., 42., 13., c.card);
    c.center(
        "Windows 电源设置",
        20.,
        286.,
        346.,
        42.,
        14.,
        c.accent,
        true,
    );
}

fn reading(id: &str, s: &Snapshot, luid: &str) -> Option<f64> {
    match id {
        "cpu" => s.cpu,
        "gpu" => s.gpu(luid)?.usage,
        "memory" => s.mem_percent(),
        "network" => s.down,
        _ => None,
    }
}

fn overview(c: &Canvas, s: &Snapshot, luid: &str, history: &History) {
    c.text("性能概览", 22., 13., 220., 36., 19., c.fg, true);
    c.center("最近 60 秒", 270., 16., 96., 30., 12., c.sub, false);
    for (i, (id, label)) in [
        ("cpu", "处理器"),
        ("gpu", "显卡"),
        ("memory", "内存"),
        ("network", "下载"),
    ]
    .iter()
    .enumerate()
    {
        let y = 61. + i as f32 * 69.;
        c.fill(18., y, 350., 61., 14., c.card);
        c.text(label, 33., y + 10., 57., 41., 14., c.sub, false);
        let v = reading(id, s, luid);
        let current = if *id == "network" {
            rate(v)
        } else {
            num(v, "%")
        };
        c.text(&current, 91., y + 10., 116., 41., 16., c.fg, true);
        let series = Series::from(history, |sample| reading(id, sample, luid));
        let limit = if *id == "network" {
            series.max.unwrap_or(0.).max(1024.)
        } else {
            100.
        };
        c.stroke(211., y + 46., 349., y + 46., 1., c.line);
        series.paint(c, [211., y + 14., 138., 32.], limit, c.accent);
    }
}

pub fn draw(c: &Canvas, id: &str, metrics: &Metrics, s: &Snapshot, luid: &str) {
    if id == "battery" {
        return battery(c, s);
    }
    let history = metrics.trend();
    if id == "performance" {
        return overview(c, s, luid, &history);
    }
    let gpu = s.gpu(luid);
    let (title, subtitle, first, second) = match id {
        "cpu" => (
            "处理器",
            if s.native_temp {
                "AMD 原生温度 · Tctl"
            } else if s.soc_temp.is_some() && s.cpu_temp == s.soc_temp {
                "SoC 温度参考"
            } else {
                "系统负载与频率"
            }
            .to_owned(),
            ("温度", num(s.cpu_temp, " °C")),
            ("当前频率", num(s.cpu_mhz, " MHz")),
        ),
        "gpu" => (
            "显卡",
            gpu.map_or_else(|| "未检测到显卡".into(), |g| g.name.clone()),
            ("核心温度", num(gpu.and_then(|g| g.temp), " °C")),
            ("图形频率", num(gpu.and_then(|g| g.mhz), " MHz")),
        ),
        "memory" => (
            "物理内存",
            if s.mem_total > 0 {
                format!("{}  ·  {}", size(s.mem_total), num(s.mem_speed, " MT/s"))
            } else {
                "正在读取内存信息".into()
            },
            (
                "已用",
                if s.mem_total > 0 {
                    size(s.mem_used)
                } else {
                    "—".into()
                },
            ),
            (
                "可用",
                if s.mem_total > 0 {
                    size(s.mem_total.saturating_sub(s.mem_used))
                } else {
                    "—".into()
                },
            ),
        ),
        "network" => (
            "网络流量",
            "所有网络接口".into(),
            ("下载", rate(s.down)),
            ("上传", rate(s.up)),
        ),
        _ => return,
    };
    let network = id == "network";
    c.text(title, 22., 11., 170., 34., 19., c.fg, true);
    c.text(&subtitle, 22., 43., 344., 23., 12., c.sub, false);
    if !network {
        c.center(
            &num(reading(id, s, luid), "%"),
            253.,
            7.,
            115.,
            42.,
            26.,
            c.accent,
            true,
        );
    }
    let primary = Series::from(&history, |sample| reading(id, sample, luid));
    let secondary = network.then(|| Series::from(&history, |sample| sample.up));
    let upload = if c.bg & 255 > 140 { 0x137d85 } else { 0x73cbd0 };
    c.fill(18., 78., 350., 146., 16., c.card);
    c.text("最近 60 秒", 34., 88., 125., 24., 12., c.sub, false);
    let peak = if network {
        format!("下载峰值  {}", rate(primary.max))
    } else {
        format!("峰值  {}", num(primary.max, "%"))
    };
    c.center(&peak, 191., 88., 163., 24., 12., c.sub, false);
    for y in [127., 167., 207.] {
        c.stroke(34., y, 352., y, 1., c.line);
    }
    let rect = [34., 127., 318., 80.];
    let max = if let Some(series) = &secondary {
        let cap = primary
            .max
            .unwrap_or(0.)
            .max(series.max.unwrap_or(0.))
            .max(1024.);
        series.paint(c, rect, cap, upload);
        cap
    } else {
        100.
    };
    primary.paint(c, rect, max, c.accent);
    if primary.max.is_none() {
        c.center("等待读数", 34., 133., 318., 27., 12., c.sub, false);
    }
    detail(
        c,
        18.,
        first.0,
        &first.1,
        if network { c.accent } else { c.fg },
    );
    detail(
        c,
        199.,
        second.0,
        &second.1,
        if network { upload } else { c.fg },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn network_units_and_missing_values() {
        assert_eq!(rate(None), "—");
        assert_eq!(rate(Some(0.)), "0 B/s");
        assert_eq!(rate(Some(4096.)), "4 KB/s");
        assert_eq!(rate(Some(1_572_864.)), "1.5 MB/s");
    }
}
