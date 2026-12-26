use serde::{Deserialize, Serialize};
use std::{fs, io::ErrorKind, path::Path};
use tauri::{AppHandle, WebviewWindow};
use uuid::Uuid;

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Appearance {
    theme: Theme,
    zoom: u16,
    sidebar_width: u16,
    font_size: u8,
    wide: bool,
    serif: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            zoom: 100,
            sidebar_width: 275,
            font_size: 14,
            wide: false,
            serif: false,
        }
    }
}

impl Appearance {
    fn validate(&self) -> Result<(), String> {
        if !(70..=150).contains(&self.zoom)
            || !(200..=360).contains(&self.sidebar_width)
            || !(12..=22).contains(&self.font_size)
        {
            return Err("外观参数超出可用范围。".into());
        }
        Ok(())
    }
    fn read(dir: &Path) -> Result<Self, String> {
        let appearance: Self = match fs::read(dir.join("appearance.json")) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|_| "外观偏好格式错误，已保留原文件。")?
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Self::default(),
            Err(_) => return Err("未能打开外观偏好。".into()),
        };
        appearance.validate()?;
        Ok(appearance)
    }
    fn apply(&self, window: &WebviewWindow) -> Result<(), String> {
        window
            .set_zoom(f64::from(self.zoom) / 100.0)
            .map_err(|_| "未能更新界面缩放。".into())
    }
}

#[tauri::command]
pub fn get_appearance(app: AppHandle, window: WebviewWindow) -> Result<Appearance, String> {
    let options = Appearance::read(&crate::data_dir(&app)?)?;
    if options.zoom != 100 {
        options.apply(&window)?;
    }
    Ok(options)
}

#[tauri::command]
pub fn set_appearance(
    app: AppHandle,
    window: WebviewWindow,
    options: Appearance,
) -> Result<(), String> {
    options.validate()?;
    let dir = crate::data_dir(&app)?;
    let temp = dir.join(format!(".appearance-{}.json", Uuid::new_v4()));
    let bytes = serde_json::to_vec(&options).map_err(|_| "无法编码外观设置。")?;
    let saved =
        fs::write(&temp, bytes).and_then(|()| fs::rename(&temp, dir.join("appearance.json")));
    if saved.is_err() {
        let _ = fs::remove_file(temp);
        return Err("外观设置未能保存，请检查资料目录。".into());
    }
    options.apply(&window)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reading_defaults_and_limits_are_safe() {
        let defaults: Appearance = serde_json::from_str("{}").unwrap();
        assert_eq!(defaults.zoom, 100);
        assert_eq!(defaults.sidebar_width, 275);
        assert!(defaults.validate().is_ok());
        for bad in [
            r#"{"zoom":0}"#,
            r#"{"sidebarWidth":600}"#,
            r#"{"fontSize":11}"#,
        ] {
            assert!(
                serde_json::from_str::<Appearance>(bad)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
    }
}
