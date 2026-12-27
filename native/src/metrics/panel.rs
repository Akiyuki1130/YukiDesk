use super::{Metrics, Snapshot};
use crate::draw::{Canvas, mix};
use std::sync::Arc;

fn num(v: Option<f64>, unit: &str) -> String {
    v.map_or_else(|| "—".into(), |x| format!("{x:.0}{unit}"))
}
fn freq(v: Option<f64>) -> String {
    match v {
        Some(mhz) if mhz >= 1000. => format!("{:.2} GHz", mhz / 1000.),
        Some(mhz) => format!("{mhz:.0} MHz"),
        None => "—".into(),
    }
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
    fn paint(&self, c: &Canvas, rect: [f32; 4], max: f64, color: u32, fill_alpha: f32) {
        let [x, y, w, h] = rect;
        let mut segment: Vec<(f32, f32)> = Vec::new();
        let mut last: Option<(f32, f32)> = None;
        for &(t, v) in &self.points {
            let Some(v) = v else {
                if segment.len() >= 2 {
                    c.draw_area_curve(&segment, y, y + h, color, fill_alpha, 2.0);
                }
                segment.clear();
                continue;
            };
            let nx = x + w * t;
            let ny = y + h * (1. - (v / max).clamp(0., 1.) as f32);
            if let Some(&(px, _)) = segment.last()
                && nx - px >= w * 0.06
            {
                if segment.len() >= 2 {
                    c.draw_area_curve(&segment, y, y + h, color, fill_alpha, 2.0);
                }
                segment.clear();
            }
            segment.push((nx, ny));
            last = Some((nx, ny));
        }
        if segment.len() >= 2 {
            c.draw_area_curve(&segment, y, y + h, color, fill_alpha, 2.0);
        }
        if let Some((lx, ly)) = last {
            c.tint(lx - 6.5, ly - 6.5, 13., 13., 6.5, color, 0.24);
            c.fill(lx - 3.2, ly - 3.2, 6.4, 6.4, 3.2, color);
        }
    }
}

fn detail(c: &Canvas, x: f32, y: f32, h: f32, label: &str, value: &str, color: u32) {
    c.fill(x, y, 169., h, 14., c.card);
    c.border(x + 0.5, y + 0.5, 168., h - 1., 13.5, c.fg, 0.07, 1.);
    c.text(label, x + 16., y + 9., 140., 22., 12.5, c.sub, false);
    c.text_num(value, x + 16., y + 32., 141., 34., 19.5, color, true);
}

fn action_button(c: &Canvas, y: f32, label: &str, pointer: (f32, f32)) {
    let hover = (20. ..366.).contains(&pointer.0) && (y..y + 34.).contains(&pointer.1);
    c.fill(
        20.,
        y,
        346.,
        34.,
        11.,
        if hover {
            mix(c.card, c.accent, 0.16)
        } else {
            c.card
        },
    );
    if hover {
        c.border(20.5, y + 0.5, 345., 33., 10.5, c.accent, 0.45, 1.);
    }
    c.center(label, 20., y, 346., 34., 13., c.accent, true);
}

fn battery(c: &Canvas, s: &Snapshot, pointer: (f32, f32)) {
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
    // 电池仪表卡片底部止于 y=240，与下方三档电源计划按钮（y=248..278）留足 8px 呼吸间距零重叠。
    c.fill(18., 64., 350., 176., 18., c.card);
    c.border(18.5, 64.5, 349., 175., 17.5, c.fg, 0.07, 1.);
    // 半环仪表由独立等距刻度组成，缩放时不依赖位图资源。
    for i in 0..50 {
        let theta = std::f32::consts::PI * (i as f32 / 49. - 1.);
        let (dy, dx) = theta.sin_cos();
        let color = if 2 * i < p.percent { hue } else { c.line };
        c.stroke(
            193. + 84. * dx,
            168. + 84. * dy,
            193. + 95. * dx,
            168. + 95. * dy,
            3.3,
            color,
        );
    }
    c.center_num(
        &format!("{}%", p.percent),
        113.,
        106.,
        160.,
        58.,
        34.,
        c.fg,
        true,
    );
    c.center(&p.status(), 28., 190., 330., 28., 13.5, c.fg, false);
    // 三档系统电源计划一键切换（节能 / 平衡 / 性能），当前激活档高亮呈现
    for (i, label) in ["节能", "平衡", "性能"].iter().enumerate() {
        let bx = 20. + i as f32 * 118.;
        let by = 248.;
        let bw = 110.;
        let bh = 30.;
        let active = p.active_scheme == Some(i);
        let hot = (bx..bx + bw).contains(&pointer.0) && (by..by + bh).contains(&pointer.1);
        c.fill(
            bx,
            by,
            bw,
            bh,
            10.,
            if active {
                mix(c.card, c.accent, if hot { 0.34 } else { 0.24 })
            } else if hot {
                mix(c.card, c.accent, 0.16)
            } else {
                c.card
            },
        );
        if active {
            c.border(bx + 0.5, by + 0.5, bw - 1., bh - 1., 9.5, c.accent, 0.72, 1.);
        }
        c.center(
            label,
            bx,
            by,
            bw,
            bh,
            12.5,
            if active || hot { c.accent } else { c.fg },
            active || hot,
        );
    }
    let hover = (20. ..366.).contains(&pointer.0) && (288. ..328.).contains(&pointer.1);
    c.fill(
        20.,
        288.,
        346.,
        40.,
        13.,
        if hover {
            mix(c.card, c.accent, 0.16)
        } else {
            c.card
        },
    );
    c.center(
        "Windows 电源设置",
        20.,
        288.,
        346.,
        40.,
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

fn overview(c: &Canvas, s: &Snapshot, luid: &str, history: &History, pointer: (f32, f32)) {
    c.text("性能概览", 22., 11., 220., 34., 19., c.fg, true);
    c.center("最近 60 秒", 270., 14., 96., 28., 12., c.sub, false);
    for (i, (id, label)) in [
        ("cpu", "处理器"),
        ("gpu", "显卡"),
        ("memory", "内存"),
        ("network", "下载"),
    ]
    .iter()
    .enumerate()
    {
        let y = 52. + i as f32 * 62.;
        c.fill(18., y, 350., 54., 14., c.card);
        c.border(18.5, y + 0.5, 349., 53., 13.5, c.fg, 0.06, 1.);
        c.text(label, 33., y + 7., 57., 40., 14., c.sub, false);
        let v = reading(id, s, luid);
        let current = if *id == "network" {
            rate(v)
        } else {
            num(v, "%")
        };
        c.text_num(&current, 91., y + 7., 116., 40., 16., c.fg, true);
        let series = Series::from(history, |sample| reading(id, sample, luid));
        let limit = if *id == "network" {
            series.max.unwrap_or(0.).max(1024.)
        } else {
            100.
        };
        c.stroke_alpha(211., y + 41., 349., y + 41., 1., c.line, 0.65);
        series.paint(c, [211., y + 11., 138., 30.], limit, c.accent, 0.22);
    }
    action_button(c, 304., "打开任务管理器", pointer);
}

pub fn draw(
    c: &Canvas,
    id: &str,
    metrics: &Metrics,
    s: &Snapshot,
    luid: &str,
    pointer: (f32, f32),
) {
    if id == "battery" {
        return battery(c, s, pointer);
    }
    let history = metrics.trend();
    if id == "performance" {
        return overview(c, s, luid, &history, pointer);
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
            ("当前频率", freq(s.cpu_mhz)),
        ),
        "gpu" => (
            "显卡",
            gpu.map_or_else(|| "未检测到显卡".into(), |g| g.name.clone()),
            ("核心温度", num(gpu.and_then(|g| g.temp), " °C")),
            ("图形频率", freq(gpu.and_then(|g| g.mhz))),
        ),
        "memory" => (
            "物理内存",
            if let Some(top) = s.top_procs.first() {
                format!(
                    "最高占用: {} ({} MB)  ·  {}",
                    top.name,
                    top.mem_mb,
                    if let Some(d) = s.disk {
                        format!("{}: {:.0}/{:.0}G", d.letter, d.used_gb, d.total_gb)
                    } else {
                        size(s.mem_total)
                    }
                )
            } else if s.mem_total > 0 {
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
            s.nic
                .as_deref()
                .filter(|n| !n.is_empty())
                .unwrap_or("所有网络接口")
                .to_owned(),
            ("下载", rate(s.down)),
            ("上传", rate(s.up)),
        ),
        _ => return,
    };
    let network = id == "network";
    c.text(title, 22., 10., 170., 32., 19., c.fg, true);
    c.text(&subtitle, 22., 40., 344., 22., 12., c.sub, false);
    if !network {
        c.center_num(
            &num(reading(id, s, luid), "%"),
            253.,
            6.,
            115.,
            40.,
            26.,
            c.accent,
            true,
        );
    }
    let primary = Series::from(&history, |sample| reading(id, sample, luid));
    let secondary = network.then(|| Series::from(&history, |sample| sample.up));
    let upload = if c.bg & 255 > 140 { 0x137d85 } else { 0x73cbd0 };
    c.fill(18., 70., 350., 140., 16., c.card);
    c.border(18.5, 70.5, 349., 139., 15.5, c.fg, 0.07, 1.);
    c.text("最近 60 秒", 34., 79., 125., 22., 12., c.sub, false);
    let peak = if network {
        format!("下载峰值  {}", rate(primary.max))
    } else {
        format!("峰值  {}", num(primary.max, "%"))
    };
    c.center_num(&peak, 191., 79., 163., 22., 12., c.sub, false);
    for (gy, tick) in [(114., if network { "" } else { "100" }), (154., if network { "" } else { "50" }), (194., "")] {
        c.stroke_alpha(34., gy, 352., gy, 1., c.line, 0.55);
        if !tick.is_empty() {
            c.text_num(tick, 34., gy - 14., 32., 14., 10., c.sub, false);
        }
    }
    let rect = [34., 114., 318., 80.];
    let max = if let Some(series) = &secondary {
        let cap = primary
            .max
            .unwrap_or(0.)
            .max(series.max.unwrap_or(0.))
            .max(1024.);
        series.paint(c, rect, cap, upload, 0.14);
        cap
    } else {
        100.
    };
    primary.paint(c, rect, max, c.accent, 0.26);
    if primary.max.is_none() {
        c.center("等待读数", 34., 126., 318., 27., 12., c.sub, false);
    }
    let hot_temp = match id {
        "cpu" => s.cpu_temp.is_some_and(|t| t >= 85.),
        "gpu" => gpu.and_then(|g| g.temp).is_some_and(|t| t >= 85.),
        _ => false,
    };
    detail(
        c,
        18.,
        220.,
        76.,
        first.0,
        &first.1,
        if hot_temp {
            0xf87171
        } else if network {
            c.accent
        } else {
            c.fg
        },
    );
    detail(
        c,
        199.,
        220.,
        76.,
        second.0,
        &second.1,
        if network { upload } else { c.fg },
    );
    action_button(
        c,
        304.,
        if network {
            "Windows 网络设置"
        } else {
            "打开任务管理器"
        },
        pointer,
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
        assert_eq!(freq(Some(4516.)), "4.52 GHz");
        assert_eq!(freq(Some(800.)), "800 MHz");
    }
}
