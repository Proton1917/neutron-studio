mod appearance;
mod attachments;
mod branches;
mod commands;
mod desktop;
mod legacy;
mod library;
mod mcp;
mod python;
mod settings;
mod updates;

use neutron_core::{engine::Engine, python::PythonScheduler, store::Store};
use std::{path::PathBuf, sync::Arc};
use tauri::{AppHandle, Manager};

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(raw) = std::env::var_os("NEUTRON_RS_DATA_DIR") {
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err("NEUTRON_RS_DATA_DIR 必须是独立资料目录的绝对路径。".into());
        }
        return Ok(path);
    }
    app.path()
        .app_data_dir()
        .map_err(|_| "无法定位 Neutron Studio RS 资料目录。".into())
}

pub fn run() {
    let mut context = tauri::generate_context!();
    let isolated = std::env::var_os("NEUTRON_RS_DATA_DIR").is_some();
    let background =
        isolated && std::env::var_os("NEUTRON_RS_BACKGROUND").is_some_and(|v| v == "1");
    // tauri-utils 2.11 emits Vec<u8> for the fixed-size identifier in the config macro.
    for window in &mut context.config_mut().app.windows {
        window.profile_identifier = (!isolated).then_some([
            160, 14, 96, 24, 121, 190, 78, 42, 161, 181, 45, 97, 17, 199, 10, 58,
        ]);
        window.incognito = isolated;
        if background {
            window.focus = false;
            window.always_on_bottom = true;
        }
    }
    let builder =
        desktop::configure(tauri::Builder::default().activate_ignoring_other_apps(!background));
    let built = builder
        .setup(|app| {
            let dir = data_dir(app.handle())?;
            std::fs::create_dir_all(&dir)?;
            let db = Arc::new(Store::open(&dir.join("neutron.sqlite3"))?);
            let python = PythonScheduler::default();
            let handle = app.handle().clone();
            let feed = Arc::new(updates::Feed::default());
            app.manage(feed.clone());
            let engine = Engine::new(db.clone(), dir, python.clone(), move |message| {
                feed.publish(&handle, message);
            });
            app.manage(db);
            app.manage(python);
            app.manage(engine);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            branches::branch_action,
            branches::branch_outline,
            branches::search_preview,
            commands::messages,
            updates::resync_answer,
            commands::send,
            commands::resume,
            commands::regenerate,
            commands::stop,
            commands::approve,
            commands::delete_message,
            commands::token_count,
            commands::image,
            appearance::get_appearance,
            appearance::set_appearance,
            attachments::pdf_read,
            library::library_index,
            library::library_change,
            library::library_search,
            library::select_topic,
            library::select_branch,
            settings::get_settings,
            settings::reset_invalid_settings,
            settings::save_settings,
            settings::set_api_key,
            settings::has_api_key,
            python::python_attach,
            python::python_finish,
            python::python_execute,
            python::python_cancel,
            mcp::mcp_servers,
            mcp::mcp_save,
            mcp::mcp_discover,
            mcp::mcp_read,
            mcp::mcp_stop,
            legacy::legacy_assistants,
            legacy::legacy_topics,
            legacy::legacy_messages,
        ])
        .build(context);
    let mut app = match built {
        Ok(app) => app,
        Err(error) => {
            eprintln!("Neutron Studio RS 启动失败。{error}");
            std::process::exit(1);
        }
    };
    if background {
        app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    }
    app.run(|_, _| {});
}
