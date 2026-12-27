use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{
    AppHandle, LogicalPosition, LogicalSize, Manager, Monitor, PhysicalPosition, PhysicalSize,
    RunEvent, Window, WindowEvent,
};

// Electron saves points in a single top-left coordinate system, including negative origins.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Rect {
    fn from_pixels(position: PhysicalPosition<i32>, size: PhysicalSize<u32>, scale: f64) -> Self {
        let position = position.to_logical(scale);
        let size = size.to_logical(scale);
        Self {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        }
    }

    fn valid(self) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && (self.x + self.width).is_finite()
            && (self.y + self.height).is_finite()
    }

    fn overlap(self, other: Rect) -> f64 {
        let w = (self.x + self.width).min(other.x + other.width) - self.x.max(other.x);
        let h = (self.y + self.height).min(other.y + other.height) - self.y.max(other.y);
        w.max(0.0) * h.max(0.0)
    }

    fn gap(self, other: Rect) -> f64 {
        let x = (self.x - other.x - other.width).max(other.x - self.x - self.width);
        let y = (self.y - other.y - other.height).max(other.y - self.y - self.height);
        x.max(0.0).hypot(y.max(0.0))
    }

    fn fit(self, area: Rect, minimum: LogicalSize<f64>) -> Self {
        let width = self.width.max(minimum.width).min(area.width);
        let height = self.height.max(minimum.height).min(area.height);
        Self {
            x: self.x.clamp(area.x, area.x + (area.width - width)),
            y: self.y.clamp(area.y, area.y + (area.height - height)),
            width,
            height,
        }
    }
}

#[derive(Clone, Copy)]
struct Display {
    bounds: Rect,
    work: Rect,
}

fn display(monitor: &Monitor) -> Option<Display> {
    let scale = monitor.scale_factor();
    let bounds = Rect::from_pixels(*monitor.position(), *monitor.size(), scale);
    let work = monitor.work_area();
    let work = Rect::from_pixels(work.position, work.size, scale);
    (bounds.valid() && work.valid()).then_some(Display { bounds, work })
}

pub fn limit_minimum(size: LogicalSize<f64>, monitor: Option<Monitor>) -> LogicalSize<f64> {
    let Some(screen) = monitor.as_ref().and_then(display) else {
        return size;
    };
    LogicalSize::new(
        size.width.min(screen.work.width),
        size.height.min(screen.work.height),
    )
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Saved {
    #[serde(flatten)]
    normal: Rect,
    display_bounds: Rect,
    is_maximized: bool,
}

fn decode(bytes: &[u8]) -> Option<Saved> {
    let saved: Saved = serde_json::from_slice(bytes).ok()?;
    (saved.normal.valid() && saved.display_bounds.valid()).then_some(saved)
}

fn placement(
    saved: Option<Saved>,
    primary: Display,
    displays: &[Display],
    minimum: LogicalSize<f64>,
) -> (Saved, LogicalSize<f64>) {
    let screen = match saved {
        None => primary,
        Some(previous) => {
            let origin = previous.display_bounds;
            displays
                .iter()
                .copied()
                .max_by(|a, b| {
                    origin
                        .overlap(a.bounds)
                        .total_cmp(&origin.overlap(b.bounds))
                        .then_with(|| origin.gap(b.bounds).total_cmp(&origin.gap(a.bounds)))
                })
                .unwrap_or(primary)
        }
    };
    let area = screen.work;
    let normal = if let Some(previous) = saved {
        previous.normal.fit(area, minimum)
    } else {
        let width = (area.width * 0.9)
            .floor()
            .clamp(960., 1440.)
            .min(area.width);
        let height = (area.height * 0.9)
            .floor()
            .clamp(600., 900.)
            .min(area.height);
        Rect {
            x: area.x + ((area.width - width) / 2.).floor(),
            y: area.y + ((area.height - height) / 2.).floor(),
            width,
            height,
        }
    };
    (
        Saved {
            normal,
            display_bounds: screen.bounds,
            is_maximized: saved.is_some_and(|s| s.is_maximized),
        },
        LogicalSize::new(
            minimum.width.min(area.width),
            minimum.height.min(area.height),
        ),
    )
}

enum Frame {
    Normal(Rect, Rect),
    Maximized,
    Temporary,
}

fn frame(window: &Window) -> Option<Frame> {
    if window.is_fullscreen().ok()? || window.is_minimized().ok()? {
        return Some(Frame::Temporary);
    }
    if window.is_maximized().ok()? {
        return Some(Frame::Maximized);
    }
    let rect = Rect::from_pixels(
        window.outer_position().ok()?,
        window.outer_size().ok()?,
        window.scale_factor().ok()?,
    );
    let screen = display(&window.current_monitor().ok()??)?;
    rect.valid().then_some(Frame::Normal(rect, screen.bounds))
}

struct Tracker {
    path: PathBuf,
    previous: Option<Saved>,
    current: Saved,
}

impl Tracker {
    fn observe(&mut self, frame: Frame) {
        match frame {
            Frame::Normal(normal, display_bounds) => {
                self.current = Saved {
                    normal,
                    display_bounds,
                    is_maximized: false,
                }
            }
            Frame::Maximized => self.current.is_maximized = true,
            Frame::Temporary => {}
        }
    }

    fn flush(&mut self, persist: impl FnOnce(&Path, &Saved) -> io::Result<()>) {
        if self.previous == Some(self.current) {
            return;
        }
        match persist(&self.path, &self.current) {
            Ok(()) => self.previous = Some(self.current),
            Err(error) => eprintln!("保存主窗口位置失败（{}）", error.kind()),
        }
    }
}

fn write(path: &Path, state: &Saved) -> io::Result<()> {
    let bytes = serde_json::to_vec(state)?;
    let temp = path.with_file_name(format!(".window-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = fs::File::create_new(&temp)?;
    let result = file
        .write_all(&bytes)
        .and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn restore(window: Window) {
    if window.label() != "main" {
        return;
    }
    let Ok(dir) = crate::data_dir(window.app_handle()) else {
        return;
    };
    let path = dir.join("window-bounds.json");
    let previous = fs::read(&path).ok().and_then(|bytes| decode(&bytes));
    let displays: Vec<_> = window
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .filter_map(display)
        .collect();
    let Some(primary) = window
        .primary_monitor()
        .ok()
        .flatten()
        .as_ref()
        .and_then(display)
        .or_else(|| displays.first().copied())
    else {
        return;
    };
    let Some(config) = window
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == window.label())
    else {
        return;
    };
    let minimum = LogicalSize::new(
        config.min_width.unwrap_or_default(),
        config.min_height.unwrap_or_default(),
    );
    let (current, minimum) = placement(previous, primary, &displays, minimum);
    let rect = current.normal;
    let _ = window.set_min_size(Some(minimum));
    let _ = window.set_size(LogicalSize::new(rect.width, rect.height));
    let _ = window.set_position(LogicalPosition::new(rect.x, rect.y));
    if current.is_maximized {
        let _ = window.maximize();
    }
    window.manage(Mutex::new(Tracker {
        path,
        previous,
        current,
    }));
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    let closing = matches!(
        event,
        WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
    );
    if !closing
        && !matches!(
            event,
            WindowEvent::Moved(_)
                | WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. }
        )
    {
        return;
    }
    let Some(state) = window.try_state::<Mutex<Tracker>>() else {
        return;
    };
    let snapshot = if matches!(event, WindowEvent::Destroyed) {
        None
    } else {
        frame(window)
    };
    if let Ok(mut tracker) = state.lock() {
        if let Some(snapshot) = snapshot {
            tracker.observe(snapshot);
        }
        if closing {
            tracker.flush(write);
        }
    }
}

pub fn on_exit(app: &AppHandle, event: &RunEvent) {
    if matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit)
        && let Some(state) = app.try_state::<Mutex<Tracker>>()
        && let Ok(mut tracker) = state.lock()
    {
        tracker.flush(write);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: LogicalSize<f64> = LogicalSize::new(560., 480.);

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x: x.into(),
            y: y.into(),
            width: width.into(),
            height: height.into(),
        }
    }
    fn remembered(normal: Rect, display_bounds: Rect) -> Saved {
        Saved {
            normal,
            display_bounds,
            is_maximized: false,
        }
    }

    #[test]
    fn first_launch_centers_in_the_primary_work_area() {
        for (w, h, expected) in [
            (1920, 1040, rect(280, 95, 1440, 900)),
            (1440, 875, rect(112, 69, 1296, 787)),
            (1366, 728, rect(108, 61, 1229, 655)),
            (800, 540, rect(40, 25, 800, 540)),
            (900, 1400, rect(40, 275, 900, 900)),
        ] {
            let primary = Display {
                bounds: rect(0, 0, w + 40, h + 25),
                work: rect(40, 25, w, h),
            };
            assert_eq!(placement(None, primary, &[], MIN).0.normal, expected);
        }
    }

    #[test]
    fn an_attached_mixed_scale_display_retains_negative_logical_coordinates() {
        let primary = Display {
            bounds: rect(0, 0, 1440, 900),
            work: rect(0, 25, 1440, 875),
        };
        let left = Display {
            bounds: rect(-1920, -1080, 1920, 1080),
            work: rect(-1920, -1055, 1920, 1055),
        };
        let normal = Rect::from_pixels(
            PhysicalPosition::new(-3600, -2000),
            PhysicalSize::new(2200, 1400),
            2.,
        );
        assert_eq!(normal, rect(-1800, -1000, 1100, 700));
        let saved = remembered(normal, left.bounds);
        assert_eq!(
            placement(Some(saved), primary, &[left, primary], MIN).0,
            saved
        );
    }

    #[test]
    fn removing_a_display_uses_the_nearest_survivor_instead_of_the_primary() {
        let primary = Display {
            bounds: rect(0, 0, 1440, 900),
            work: rect(0, 25, 1440, 875),
        };
        let middle = Display {
            bounds: rect(1440, 0, 1280, 900),
            work: rect(1440, 25, 1280, 830),
        };
        let saved = remembered(rect(2960, 900, 840, 620), rect(2820, 0, 1440, 900));
        let (placed, _) = placement(Some(saved), primary, &[middle, primary], MIN);
        assert_eq!(placed.normal, rect(1880, 235, 840, 620));
        assert_eq!(placed.display_bounds, middle.bounds);
    }

    #[test]
    fn a_smaller_work_area_caps_both_size_and_minimum_without_losing_zoom_state() {
        let tiny = Display {
            bounds: rect(-525, 0, 525, 420),
            work: rect(-497, 28, 497, 360),
        };
        let saved = Saved {
            is_maximized: true,
            ..remembered(rect(-700, -200, 1450, 1300), rect(-1920, 0, 1920, 1080))
        };
        let (placed, minimum) = placement(Some(saved), tiny, &[tiny], MIN);
        assert_eq!(placed.normal, tiny.work);
        assert_eq!(minimum, LogicalSize::new(497., 360.));
        assert!(placed.is_maximized);
    }

    #[test]
    fn compact_bounds_survive_and_a_minimum_growth_also_repositions_the_origin() {
        let area = rect(-1400, 24, 1400, 870);
        let narrow = rect(-1080, 125, 620, 505);
        assert_eq!(narrow.fit(area, MIN), narrow);
        assert_eq!(
            rect(-100, 765, 100, 50).fit(area, MIN),
            rect(-560, 414, 560, 480)
        );
    }

    #[test]
    fn partial_or_corrupt_records_are_rejected_as_a_whole() {
        let saved = remembered(rect(-1000, 0, 800, 600), rect(-1440, 0, 1440, 900));
        let mut payload = serde_json::to_value(saved).unwrap();
        assert_eq!(decode(&serde_json::to_vec(&payload).unwrap()), Some(saved));
        for (key, value) in [
            ("width", serde_json::json!(0)),
            ("height", serde_json::json!(-1)),
            (
                "displayBounds",
                serde_json::json!({"x":0,"y":0,"width":1,"height":0}),
            ),
            ("displayBounds", serde_json::json!({"x":0})),
            ("x", serde_json::Value::Null),
        ] {
            let original = payload[key].take();
            payload[key] = value;
            assert!(decode(&serde_json::to_vec(&payload).unwrap()).is_none());
            payload[key] = original;
        }
        assert!(decode(b"{").is_none());
    }

    #[test]
    fn repeated_motion_and_temporary_modes_commit_only_the_last_normal_bounds_once() {
        let screen = rect(0, 0, 1920, 1080);
        let initial = remembered(rect(0, 80, 1000, 700), screen);
        let mut tracker = Tracker {
            path: PathBuf::new(),
            previous: Some(initial),
            current: initial,
        };
        let mut records = Vec::new();
        let mut persist = |_: &Path, state: &Saved| {
            records.push(serde_json::to_vec(state).unwrap());
            Ok(())
        };
        for x in 1..=300 {
            tracker.observe(Frame::Normal(rect(x, 80, 1000, 700), screen));
        }
        tracker.observe(Frame::Temporary);
        tracker.observe(Frame::Maximized);
        tracker.observe(Frame::Temporary);
        tracker.flush(&mut persist);
        tracker.flush(&mut persist);
        tracker.observe(Frame::Normal(rect(110, 20, 850, 630), screen));
        tracker.flush(&mut persist);
        assert_eq!(records.len(), 2);
        let zoomed = decode(&records[0]).unwrap();
        assert!(zoomed.is_maximized);
        assert_eq!(zoomed.normal, rect(300, 80, 1000, 700));
        assert_eq!(
            decode(&records[1]),
            Some(remembered(rect(110, 20, 850, 630), screen))
        );
    }
}
