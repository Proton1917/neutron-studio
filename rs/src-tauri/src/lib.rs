mod appearance;
mod attachments;
mod backup;
mod branches;
mod cloud_backup;
mod commands;
mod desktop;
mod export;
mod files;
mod legacy;
mod library;
mod mcp;
mod mcp_packages;
mod model_bridge;
mod notifications;
mod painting;
mod profile;
mod python;
mod quick;
mod records;
mod settings;
mod sharing;
mod system_options;
mod updates;
mod utility;
mod web;

use neutron_core::{engine::Engine, python::PythonScheduler, store::Store};
use std::{path::PathBuf, sync::Arc};
use tauri::{AppHandle, Manager};

pub(crate) struct Temporary {
    pub store: Arc<Store>,
    pub engine: Arc<Engine>,
}

impl Temporary {
    fn owns(&self, topic_id: &str) -> bool {
        topic_id != "default" && self.store.topic(topic_id).is_ok()
    }
}

pub(crate) fn store_for<'a>(
    db: &'a Arc<Store>,
    temp: &'a Temporary,
    topic_id: &str,
) -> &'a Arc<Store> {
    if temp.owns(topic_id) { &temp.store } else { db }
}

pub(crate) fn store_for_message<'a>(
    db: &'a Arc<Store>,
    temp: &'a Temporary,
    message_id: &str,
) -> &'a Arc<Store> {
    if temp.store.contains_message(message_id) {
        &temp.store
    } else {
        db
    }
}

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(profile) = app.try_state::<profile::Profile>() {
        return Ok(profile.dir.clone());
    }
    if let Some(raw) = std::env::var_os("NEUTRON_RS_DATA_DIR") {
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err("NEUTRON_RS_DATA_DIR 必须是独立资料目录的绝对路径。".into());
        }
        return profile::startup(app, path);
    }
    let base = app
        .path()
        .app_data_dir()
        .map_err(|_| "无法定位 Neutron Studio RS 资料目录。")?;
    profile::startup(app, base)
}

pub fn run() {
    application(true).run(|app, event| {
        if let tauri::RunEvent::Opened { ref urls } = event {
            mcp_packages::opened(app, urls);
        }
        if matches!(event, tauri::RunEvent::Exit) {
            tauri::async_runtime::block_on(neutron_core::mcp::shutdown());
        }
    });
}

pub fn application(visible: bool) -> tauri::App {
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
            window.visible = visible;
            window.visible_on_all_workspaces = false;
            window.focus = false;
            window.focusable = false;
            window.always_on_bottom = true;
        }
    }
    let builder =
        desktop::configure(tauri::Builder::default().activate_ignoring_other_apps(!background));
    let builder =
        files::configure(builder).register_uri_scheme_protocol("rsmcp", mcp_packages::app_document);
    let built = builder
        .manage(export::ExportAccess::default())
        .manage(painting::PaintingRequests::default())
        .manage(utility::UtilityRequests::default())
        .setup(move |app| {
            if background && visible {
                let main = app.get_webview_window("main").ok_or("未找到后台主窗口")?;
                main.set_always_on_bottom(true)?;
            }
            let dir = data_dir(app.handle())?;
            std::fs::create_dir_all(&dir)?;
            let db = Arc::new(Store::open(&dir.join("neutron.sqlite3"))?);
            records::sync_power_preference(&db)?;
            let python = PythonScheduler::default();
            let handle = app.handle().clone();
            let feed = Arc::new(updates::Feed::default());
            app.manage(feed.clone());
            let session = Arc::new(Store::open(std::path::Path::new(":memory:"))?);
            let main_feed = feed.clone();
            let main = handle.clone();
            let engine = Engine::new(db.clone(), dir.clone(), python.clone(), move |message| {
                main_feed.publish(&main, message)
            });
            let ephemeral = Engine::with_preferences(
                session.clone(),
                db.clone(),
                dir,
                python.clone(),
                move |message| feed.publish_temporary(&handle, message),
            );
            app.manage(Temporary {
                store: session,
                engine: ephemeral,
            });
            app.manage(db);
            quick::setup(app.handle())?;
            mcp_packages::attach(app.handle());
            app.manage(python);
            app.manage(engine);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            sharing::sharing_write,
            export::export_action,
            notifications::show_notification,
            painting::painting_generate,
            painting::painting_abort,
            utility::utility_text,
            utility::utility_abort,
            model_bridge::list_provider_models,
            model_bridge::check_provider_model,
            model_bridge::cancel_provider_check,
            model_bridge::test_proxy_connection,
            desktop::desktop_info,
            desktop::desktop_window,
            desktop::desktop_open,
            desktop::desktop_popup,
            files::file_attachment,
            files::file_index,
            files::file_item,
            files::file_save,
            files::file_open,
            mcp::mcp_tool_result,
            mcp::mcp_prompt,
            library::temporary_topic,
            library::library_stats,
            records::read_records,
            records::patch_records,
            appearance::apply_window_appearance,
            branches::message_data,
            branches::usage_records,
            settings::provider_keys,
            settings::update_provider_keys,
            branches::branch_action,
            commands::messages,
            updates::resync_answer,
            commands::chat_send,
            commands::estimate_context,
            commands::resume,
            commands::stop,
            commands::approve,
            attachments::pdf_read,
            attachments::docx_read,
            library::library_index,
            library::library_change,
            library::library_search,
            library::select_topic,
            settings::get_settings,
            settings::reset_invalid_settings,
            settings::save_settings,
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
            system_options::login_item,
            system_options::external_tools,
            quick::quick_assistant,
            cloud_backup::cloud_backup,
            settings::provider_headers,
            settings::update_provider_headers,
            settings::reveal_provider_key,
            profile::profile_action,
            backup::local_backup,
            painting::painting_download_decision,
            web::web_lookup,
            web::set_web_credentials,
            mcp::mcp_disconnect,
            mcp::mcp_observe,
            mcp::mcp_unobserve,
            mcp::mcp_app_resource,
            legacy::legacy_import,
            mcp_packages::mcp_package_import,
            mcp_packages::mcp_package_discard,
            mcp_packages::mcp_interaction_respond,
            mcp_packages::mcp_app_publish,
            mcp_packages::mcp_app_close,
            mcp_packages::mcp_protocol_drain,
            legacy::legacy_attachment,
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
        app.set_activation_policy(if visible {
            tauri::ActivationPolicy::Accessory
        } else {
            tauri::ActivationPolicy::Prohibited
        });
    }
    app
}
