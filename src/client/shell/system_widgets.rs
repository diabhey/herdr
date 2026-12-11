//! Host CPU, GPU, top app, memory, disk, network, battery and agent usage widgets at
//! the foot of the expanded sidebar.

use std::collections::VecDeque;
use std::time::Duration;

use ratatui::style::Color;

use super::render::{display_width, put_text};
use super::*;
use crate::platform::{BatteryReading, HostResourceUsage, NetworkBytes, ResourceGauge, TopProcess};

/// Columns left free on the right for the sidebar collapse toggle.
const TOGGLE_GUTTER: u16 = 2;
/// Samples kept for sparklines; wider than any sidebar needs.
const HISTORY_LEN: usize = 64;
const LABEL_WIDTH: u16 = 6;
const SPARK_LEVELS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Today's agent token use and the latest Codex rate-limit reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct AgentUsage {
    pub(crate) claude_tokens: u64,
    pub(crate) codex_tokens: u64,
    pub(crate) codex_limit: Option<RateLimit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RateLimit {
    pub(crate) used_percent: u8,
    /// Unix seconds.
    pub(crate) resets_at: Option<i64>,
}

/// One client-side view of host resources, with counters already turned into rates.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SystemReadings {
    pub(crate) memory: ResourceGauge,
    pub(crate) swap: ResourceGauge,
    pub(crate) disk: ResourceGauge,
    pub(crate) cpu_percent: Option<u8>,
    pub(crate) cpu_temperature: Option<i16>,
    pub(crate) gpu_percent: Option<u8>,
    pub(crate) network_per_second: Option<NetworkBytes>,
    pub(crate) battery: Option<BatteryReading>,
    pub(crate) top_process: Option<TopProcess>,
}

impl SystemReadings {
    /// Rates come from the previous sample; the first CPU reading averages since boot.
    pub(crate) fn derive(
        previous: Option<(&HostResourceUsage, Duration)>,
        current: HostResourceUsage,
    ) -> Self {
        let cpu_percent = current.cpu_ticks.and_then(|ticks| {
            let (busy, total) = match previous.and_then(|(usage, _)| usage.cpu_ticks) {
                Some(before) if ticks.total > before.total && ticks.busy >= before.busy => {
                    (ticks.busy - before.busy, ticks.total - before.total)
                }
                _ => (ticks.busy, ticks.total),
            };
            (total > 0).then(|| (busy.saturating_mul(100) / total).min(100) as u8)
        });
        let network_per_second = current.network.map(|now| {
            match previous.and_then(|(usage, elapsed)| Some((usage.network?, elapsed))) {
                Some((before, elapsed)) if !elapsed.is_zero() => {
                    let per_second = |delta: u64| (delta as f64 / elapsed.as_secs_f64()) as u64;
                    NetworkBytes {
                        received: per_second(now.received.saturating_sub(before.received)),
                        sent: per_second(now.sent.saturating_sub(before.sent)),
                    }
                }
                _ => NetworkBytes::default(),
            }
        });
        Self {
            memory: current.memory,
            swap: current.swap,
            disk: current.disk,
            cpu_percent,
            cpu_temperature: current.cpu_temperature,
            gpu_percent: current.gpu_utilization,
            network_per_second,
            battery: current.battery,
            top_process: current.top_process,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct SystemWidgets {
    readings: Option<SystemReadings>,
    agent_usage: Option<AgentUsage>,
    /// The argus office's cash in cents, for the agents section's office row.
    office_cash: Option<u64>,
    cpu_history: VecDeque<u8>,
    gpu_history: VecDeque<u8>,
}

impl SystemWidgets {
    pub(super) fn office_cash(&self) -> Option<u64> {
        self.office_cash
    }

    fn receive(&mut self, readings: SystemReadings) {
        push_history(&mut self.cpu_history, readings.cpu_percent);
        push_history(&mut self.gpu_history, readings.gpu_percent);
        self.readings = Some(readings);
    }

    fn rows(&self) -> Vec<WidgetRow<'_>> {
        let Some(readings) = &self.readings else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        if let Some(percent) = readings.cpu_percent {
            rows.push(WidgetRow::Spark {
                label: "cpu",
                history: &self.cpu_history,
                percent,
                temperature: readings.cpu_temperature,
            });
        }
        if let Some(percent) = readings.gpu_percent {
            rows.push(WidgetRow::Spark {
                label: "gpu",
                history: &self.gpu_history,
                percent,
                temperature: None,
            });
        }
        if let Some(top) = &readings.top_process {
            rows.push(WidgetRow::Top(top));
        }
        rows.push(WidgetRow::Gauge("ram", readings.memory));
        rows.push(WidgetRow::Gauge("swap", readings.swap));
        rows.push(WidgetRow::Gauge("disk", readings.disk));
        if let Some(rate) = readings.network_per_second {
            rows.push(WidgetRow::Network(rate));
        }
        if let Some(battery) = readings.battery {
            rows.push(WidgetRow::Battery(battery));
        }
        if let Some(usage) = self.agent_usage {
            if usage.claude_tokens > 0 || usage.codex_tokens > 0 {
                rows.push(WidgetRow::Tokens(usage));
            }
            if let Some(limit) = usage.codex_limit {
                rows.push(WidgetRow::Limit(limit));
            }
        }
        rows
    }
}

fn push_history(history: &mut VecDeque<u8>, value: Option<u8>) {
    if let Some(value) = value {
        if history.len() == HISTORY_LEN {
            history.pop_front();
        }
        history.push_back(value);
    }
}

enum WidgetRow<'a> {
    Spark {
        label: &'static str,
        history: &'a VecDeque<u8>,
        percent: u8,
        temperature: Option<i16>,
    },
    Gauge(&'static str, ResourceGauge),
    Network(NetworkBytes),
    Battery(BatteryReading),
    Top(&'a TopProcess),
    Tokens(AgentUsage),
    Limit(RateLimit),
}

impl ClientShellState {
    /// Stores a fresh sample; returns true because sparklines advance with every sample.
    pub(crate) fn receive_system_readings(&mut self, readings: SystemReadings) -> bool {
        self.system_widgets.receive(readings);
        true
    }

    /// Returns true when the office's cash changed.
    pub(crate) fn receive_office_cash(&mut self, cents: Option<u64>) -> bool {
        let changed = self.system_widgets.office_cash != cents;
        self.system_widgets.office_cash = cents;
        changed
    }

    /// Returns true when the shown usage changed.
    pub(crate) fn receive_agent_usage(&mut self, usage: AgentUsage) -> bool {
        let changed = self.system_widgets.agent_usage != Some(usage);
        self.system_widgets.agent_usage = Some(usage);
        changed
    }
}

/// Expanded height including the header row, or 0 before the first reading.
pub(super) fn wanted_rows(widgets: &SystemWidgets) -> u16 {
    match widgets.rows().len() as u16 {
        0 => 0,
        rows => rows + 1,
    }
}

pub(super) fn render_system_widgets(
    buffer: &mut Buffer,
    area: Rect,
    widgets: &SystemWidgets,
    collapsed: bool,
    config: &ClientShellConfig,
    hits: &mut ShellHitMap,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let palette = &config.palette;
    put_text(
        buffer,
        area.x,
        area.y,
        area.width,
        &"─".repeat(area.width as usize),
        Style::default().fg(palette.surface_dim),
    );
    let header = Rect::new(area.x, area.y, area.width.saturating_sub(TOGGLE_GUTTER), 1);
    let label_width = super::sidebar_sections::render_section_header(
        buffer,
        header.x,
        header.y,
        header.width,
        super::sidebar_sections::SidebarSection::System,
        "system",
        collapsed,
        config,
        hits,
    );
    if collapsed {
        return;
    }
    if config.mouse_capture {
        super::sidebar_sections::register_foot_handle(
            hits,
            header,
            label_width,
            area,
            super::sidebar_sections::SidebarSection::System,
            wanted_rows(widgets),
        );
    }
    for (offset, row) in widgets.rows().iter().enumerate() {
        let y = area.y + 1 + offset as u16;
        if y >= area.bottom() {
            break;
        }
        let rect = Rect::new(area.x, y, area.width.saturating_sub(TOGGLE_GUTTER), 1);
        let label = match row {
            WidgetRow::Spark { label, .. } | WidgetRow::Gauge(label, _) => label,
            WidgetRow::Network(_) => "net",
            WidgetRow::Battery(_) => "bat",
            WidgetRow::Top(_) => "top",
            WidgetRow::Tokens(_) => "tok",
            WidgetRow::Limit(_) => "lim",
        };
        put_text(
            buffer,
            rect.x,
            rect.y,
            rect.width,
            &format!(" {label:<4} "),
            Style::default().fg(palette.overlay0),
        );
        match row {
            WidgetRow::Spark {
                history,
                percent,
                temperature,
                ..
            } => render_spark_row(buffer, rect, history, *percent, *temperature, palette),
            WidgetRow::Gauge(_, gauge) => {
                let color = load_color(gauge.ratio(), palette);
                render_bar_row(
                    buffer,
                    rect,
                    gauge.ratio(),
                    &gauge_value(*gauge),
                    color,
                    palette,
                );
            }
            WidgetRow::Network(rate) => render_network_row(buffer, rect, *rate, palette),
            WidgetRow::Battery(battery) => {
                let ratio = f64::from(battery.percent) / 100.0;
                // Low charge is the warning, so the scale runs the other way.
                let color = if battery.charging || battery.external_power {
                    palette.green
                } else {
                    load_color(Some(1.0 - ratio), palette)
                };
                render_bar_row(
                    buffer,
                    rect,
                    Some(ratio),
                    &battery_value(*battery),
                    color,
                    palette,
                );
            }
            WidgetRow::Top(top) => render_top_row(buffer, rect, top, palette),
            WidgetRow::Tokens(usage) => render_tokens_row(buffer, rect, *usage, palette),
            WidgetRow::Limit(limit) => {
                let ratio = f64::from(limit.used_percent) / 100.0;
                render_bar_row(
                    buffer,
                    rect,
                    Some(ratio),
                    &limit_value(*limit, now_unix()),
                    load_color(Some(ratio), palette),
                    palette,
                );
            }
        }
    }
}

/// `Google Chrome` then its load flush right; 100% is one full core.
fn render_top_row(buffer: &mut Buffer, rect: Rect, top: &TopProcess, palette: &Palette) {
    let percent = format!(" {}%", top.cpu_percent);
    let color = load_color(Some((f64::from(top.cpu_percent) / 100.0).min(1.0)), palette);
    let Some(value_x) = put_value(buffer, rect, &[(percent, color)]) else {
        return;
    };
    let name_x = rect.x + LABEL_WIDTH;
    let name_width = value_x.saturating_sub(name_x);
    put_text(
        buffer,
        name_x,
        rect.y,
        name_width,
        &crate::ui::truncate_end(&top.name, name_width as usize),
        Style::default().fg(palette.text),
    );
}

/// `claude 1.2M codex 340K`, shortened to `cl 1.2M cx 340K` when narrow.
fn render_tokens_row(buffer: &mut Buffer, rect: Rect, usage: AgentUsage, palette: &Palette) {
    let room = rect.width.saturating_sub(LABEL_WIDTH);
    for (claude, codex) in [("claude ", " codex "), ("cl ", " cx ")] {
        let mut value = Vec::new();
        if usage.claude_tokens > 0 {
            value.push((claude.to_string(), palette.overlay0));
            value.push((token_count(usage.claude_tokens), palette.text));
        }
        if usage.codex_tokens > 0 {
            let label = if value.is_empty() {
                codex.trim_start()
            } else {
                codex
            };
            value.push((label.to_string(), palette.overlay0));
            value.push((token_count(usage.codex_tokens), palette.text));
        }
        let width = value
            .iter()
            .map(|(text, _)| display_width(text))
            .sum::<u16>();
        if width <= room {
            put_value(buffer, rect, &value);
            return;
        }
    }
}

/// Puts `value` flush right and returns the x where the free space before it ends.
fn put_value(buffer: &mut Buffer, rect: Rect, value: &[(String, Color)]) -> Option<u16> {
    let width = value
        .iter()
        .map(|(text, _)| display_width(text))
        .sum::<u16>();
    let start = rect.right().checked_sub(width)?;
    if start < rect.x + LABEL_WIDTH {
        return None;
    }
    let mut x = start;
    for (text, color) in value {
        let text_width = display_width(text);
        put_text(
            buffer,
            x,
            rect.y,
            text_width,
            text,
            Style::default().fg(*color),
        );
        x += text_width;
    }
    Some(start)
}

fn render_spark_row(
    buffer: &mut Buffer,
    rect: Rect,
    history: &VecDeque<u8>,
    percent: u8,
    temperature: Option<i16>,
    palette: &Palette,
) {
    let mut value = vec![(
        format!("{percent:>3}%"),
        load_color(Some(f64::from(percent) / 100.0), palette),
    )];
    if let Some(celsius) = temperature {
        value.push((format!(" {celsius}°"), temperature_color(celsius, palette)));
    }
    let Some(value_x) = put_value(buffer, rect, &value) else {
        return;
    };
    let spark_x = rect.x + LABEL_WIDTH;
    let width = value_x.saturating_sub(spark_x + 1) as usize;
    let samples = history.iter().skip(history.len().saturating_sub(width));
    let start = spark_x + (width - width.min(history.len())) as u16;
    for (index, sample) in samples.enumerate() {
        let level = (usize::from(*sample) * (SPARK_LEVELS.len() - 1) + 50) / 100;
        put_text(
            buffer,
            start + index as u16,
            rect.y,
            1,
            SPARK_LEVELS[level.min(SPARK_LEVELS.len() - 1)],
            Style::default().fg(load_color(Some(f64::from(*sample) / 100.0), palette)),
        );
    }
}

fn render_bar_row(
    buffer: &mut Buffer,
    rect: Rect,
    ratio: Option<f64>,
    value: &str,
    color: Color,
    palette: &Palette,
) {
    let Some(value_x) = put_value(buffer, rect, &[(value.to_string(), color)]) else {
        return;
    };
    let bar_x = rect.x + LABEL_WIDTH;
    let bar_width = value_x.saturating_sub(bar_x + 1);
    if bar_width < 3 {
        return;
    }
    let filled = ratio
        .map_or(0, |ratio| (ratio * f64::from(bar_width)).round() as u16)
        .min(bar_width);
    put_text(
        buffer,
        bar_x,
        rect.y,
        filled,
        &"━".repeat(filled as usize),
        Style::default().fg(color),
    );
    put_text(
        buffer,
        bar_x + filled,
        rect.y,
        bar_width - filled,
        &"─".repeat((bar_width - filled) as usize),
        Style::default().fg(palette.surface_dim),
    );
}

fn render_network_row(buffer: &mut Buffer, rect: Rect, rate: NetworkBytes, palette: &Palette) {
    put_value(
        buffer,
        rect,
        &[
            ("↓".to_string(), palette.teal),
            (format!("{:>5}", byte_rate(rate.received)), palette.text),
            (" ↑".to_string(), palette.mauve),
            (format!("{:>5}", byte_rate(rate.sent)), palette.text),
        ],
    );
}

fn load_color(ratio: Option<f64>, palette: &Palette) -> Color {
    match ratio {
        None => palette.overlay0,
        Some(ratio) if ratio >= 0.85 => palette.red,
        Some(ratio) if ratio >= 0.6 => palette.yellow,
        Some(_) => palette.green,
    }
}

fn temperature_color(celsius: i16, palette: &Palette) -> Color {
    if celsius >= 85 {
        palette.red
    } else if celsius >= 70 {
        palette.yellow
    } else {
        palette.green
    }
}

/// `12.3/16G`, or `off` for an absent resource such as disabled swap.
fn gauge_value(gauge: ResourceGauge) -> String {
    if gauge.total == 0 {
        return "off".to_string();
    }
    format!("{}/{}G", gib(gauge.used), gib(gauge.total))
}

/// `82%`, then `chg` while charging or `ac` on external power.
fn battery_value(battery: BatteryReading) -> String {
    let source = if battery.charging {
        " chg"
    } else if battery.external_power {
        " ac"
    } else {
        ""
    };
    format!("{}%{source}", battery.percent)
}

/// `950`, `12K`, `1.2M`.
fn token_count(tokens: u64) -> String {
    let (value, unit) = match tokens {
        0..1_000 => return tokens.to_string(),
        1_000..1_000_000 => (tokens as f64 / 1e3, "K"),
        1_000_000..1_000_000_000 => (tokens as f64 / 1e6, "M"),
        _ => (tokens as f64 / 1e9, "B"),
    };
    if value < 10.0 {
        format!("{value:.1}{unit}")
    } else {
        format!("{value:.0}{unit}")
    }
}

/// `cx 16% 3d`: Codex's share of its window used and the time until it resets.
fn limit_value(limit: RateLimit, now: i64) -> String {
    let reset = limit
        .resets_at
        .map(|at| at.saturating_sub(now).max(0))
        .map(|seconds| match seconds {
            0..3_600 => format!(" {}m", seconds / 60),
            3_600..86_400 => format!(" {}h", seconds / 3_600),
            _ => format!(" {}d", seconds / 86_400),
        })
        .unwrap_or_default();
    format!("cx {}%{reset}", limit.used_percent)
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

fn gib(bytes: u64) -> String {
    let value = bytes as f64 / GIB;
    if value < 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    }
}

/// Bytes per second in at most four characters: `0B`, `512B`, `1.2K`, `34M`.
fn byte_rate(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    const UNITS: [&str; 4] = ["B", "K", "M", "G"];
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit > 0 && value < 10.0 {
        format!("{value:.1}{}", UNITS[unit])
    } else {
        format!("{value:.0}{}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::CpuTicks;

    const G: u64 = 1024 * 1024 * 1024;

    fn usage(busy: u64, total: u64, received: u64) -> HostResourceUsage {
        HostResourceUsage {
            memory: ResourceGauge::new(8 * G, 16 * G),
            swap: ResourceGauge::default(),
            disk: ResourceGauge::new(450 * G, 500 * G),
            cpu_ticks: Some(CpuTicks { busy, total }),
            cpu_temperature: Some(41),
            gpu_utilization: Some(34),
            network: Some(NetworkBytes { received, sent: 0 }),
            battery: Some(BatteryReading {
                percent: 82,
                charging: true,
                external_power: true,
            }),
            top_process: Some(TopProcess {
                name: "Google Chrome".into(),
                cpu_percent: 140,
            }),
        }
    }

    fn widgets_with(readings: &[SystemReadings]) -> SystemWidgets {
        let mut widgets = SystemWidgets::default();
        for reading in readings {
            widgets.receive(reading.clone());
        }
        widgets
    }

    fn render_lines(widgets: &SystemWidgets, width: u16) -> Vec<String> {
        let area = Rect::new(0, 0, width, wanted_rows(widgets));
        let mut buffer = Buffer::empty(area);
        let config = ClientShellConfig::from_config(&crate::config::Config::default());
        let mut hits = ShellHitMap::default();
        render_system_widgets(&mut buffer, area, widgets, false, &config, &mut hits);
        (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn derives_rates_from_the_previous_sample() {
        let first = SystemReadings::derive(None, usage(25, 100, 1000));
        assert_eq!(first.cpu_percent, Some(25));
        assert_eq!(first.network_per_second, Some(NetworkBytes::default()));
        let second = SystemReadings::derive(
            Some((&usage(25, 100, 1000), Duration::from_secs(2))),
            usage(85, 200, 5000),
        );
        assert_eq!(second.cpu_percent, Some(60));
        assert_eq!(
            second.network_per_second,
            Some(NetworkBytes {
                received: 2000,
                sent: 0
            })
        );
    }

    #[test]
    fn formats_values() {
        assert_eq!(
            gauge_value(ResourceGauge::new(G * 3 / 2, 8 * G)),
            "1.5/8.0G"
        );
        assert_eq!(gauge_value(ResourceGauge::new(12 * G, 64 * G)), "12/64G");
        assert_eq!(gauge_value(ResourceGauge::default()), "off");
        assert_eq!(byte_rate(0), "0B");
        assert_eq!(byte_rate(512), "512B");
        assert_eq!(byte_rate(1229), "1.2K");
        assert_eq!(byte_rate(35 * 1024 * 1024), "35M");
    }

    #[test]
    fn wants_a_header_plus_one_row_per_reading() {
        assert_eq!(wanted_rows(&SystemWidgets::default()), 0);
        let mut widgets = widgets_with(&[SystemReadings::derive(None, usage(1, 2, 0))]);
        assert_eq!(wanted_rows(&widgets), 9);
        widgets.agent_usage = Some(AgentUsage {
            claude_tokens: 0,
            codex_tokens: 0,
            codex_limit: None,
        });
        assert_eq!(wanted_rows(&widgets), 9, "no usage yet adds no rows");
    }

    #[test]
    fn formats_agent_usage() {
        assert_eq!(token_count(950), "950");
        assert_eq!(token_count(12_400), "12K");
        assert_eq!(token_count(1_230_000), "1.2M");
        let limit = RateLimit {
            used_percent: 16,
            resets_at: Some(1_000 + 3 * 86_400 + 60),
        };
        assert_eq!(limit_value(limit, 1_000), "cx 16% 3d");
        assert_eq!(
            limit_value(
                RateLimit {
                    resets_at: Some(1_000 + 600),
                    ..limit
                },
                1_000
            ),
            "cx 16% 10m"
        );
    }

    #[test]
    fn renders_every_row() {
        let readings = [0, 50, 100].map(|percent| SystemReadings {
            cpu_percent: Some(percent),
            network_per_second: Some(NetworkBytes {
                received: 1229,
                sent: 35 * 1024 * 1024,
            }),
            ..SystemReadings::derive(None, usage(1, 2, 0))
        });
        let mut widgets = widgets_with(&readings);
        widgets.agent_usage = Some(AgentUsage {
            claude_tokens: 1_230_000,
            codex_tokens: 340_000,
            codex_limit: Some(RateLimit {
                used_percent: 16,
                resets_at: None,
            }),
        });
        let lines = render_lines(&widgets, 28);
        let lines = lines.iter().map(|line| line.trim_end()).collect::<Vec<_>>();
        assert!(lines[0].starts_with(" ▾ system───"));
        assert_eq!(lines[1], " cpu          ▁▅█ 100% 41°");
        assert!(lines[2].starts_with(" gpu ") && lines[2].ends_with(" 34%"));
        assert_eq!(lines[3], " top  Google Chrome   140%");
        assert!(lines[4].starts_with(" ram  ━") && lines[4].ends_with("8.0/16G"));
        assert!(lines[5].ends_with("off"));
        assert!(lines[6].ends_with("450/500G"));
        assert_eq!(lines[7], " net         ↓ 1.2K ↑  35M");
        assert!(lines[8].starts_with(" bat  ━") && lines[8].ends_with("82% chg"));
        assert_eq!(lines[9], " tok       cl 1.2M cx 340K");
        assert!(lines[10].starts_with(" lim  ━") && lines[10].ends_with("cx 16%"));
    }
}
