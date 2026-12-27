use serde::Deserialize;
use tauri::WebviewWindow;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[tauri::command]
pub fn apply_window_appearance(
    window: WebviewWindow,
    zoom: f64,
    theme: Theme,
) -> Result<(), String> {
    if !(0.5..=2.0).contains(&zoom) {
        return Err("界面缩放必须在 50% 到 200% 之间。".into());
    }
    let native = match theme {
        Theme::System => None,
        Theme::Light => Some(tauri::Theme::Light),
        Theme::Dark => Some(tauri::Theme::Dark),
    };
    window.set_theme(native).map_err(|_| "未能更新窗口主题。")?;
    window
        .set_zoom(zoom)
        .map_err(|_| "未能更新界面缩放。".into())
}
