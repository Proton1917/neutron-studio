use tauri::{
    AppHandle, Builder, Emitter, Wry,
    menu::{Menu, MenuBuilder, MenuItem, SubmenuBuilder},
};

fn menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let action =
        |id, title, accelerator| MenuItem::with_id(app, id, title, true, Some(accelerator));
    let application = SubmenuBuilder::new(app, "Neutron Studio RS")
        .item(&action("settings", "设置…", "CmdOrCtrl+Comma")?)
        .separator()
        .hide_with_text("隐藏 Neutron Studio RS")
        .hide_others_with_text("隐藏其他应用")
        .show_all_with_text("全部显示")
        .separator()
        .quit_with_text("退出 Neutron Studio RS")
        .build()?;
    let chat = SubmenuBuilder::new(app, "对话")
        .item(&action("new-topic", "新建话题", "CmdOrCtrl+N")?)
        .item(&action("search", "搜索消息…", "CmdOrCtrl+K")?)
        .build()?;
    let edit = SubmenuBuilder::new(app, "编辑")
        .undo_with_text("撤销")
        .redo_with_text("重做")
        .separator()
        .cut_with_text("剪切")
        .copy_with_text("复制")
        .paste_with_text("粘贴")
        .select_all_with_text("全选")
        .build()?;
    let window = SubmenuBuilder::new(app, "窗口")
        .item(&action("toggle-sidebar", "显示或隐藏侧栏", "CmdOrCtrl+B")?)
        .separator()
        .minimize_with_text("最小化")
        .maximize_with_text("缩放")
        .fullscreen_with_text("切换全屏")
        .separator()
        .close_window_with_text("关闭窗口")
        .build()?;
    MenuBuilder::new(app)
        .items(&[&application, &chat, &edit, &window])
        .build()
}

pub fn configure(builder: Builder<Wry>) -> Builder<Wry> {
    let navigation = tauri::plugin::Builder::<Wry>::new("navigation")
        .on_navigation(|_, url| {
            url.host_str() == Some("localhost")
                && (url.scheme() == "tauri"
                    || (tauri::is_dev() && url.scheme() == "http" && url.port() == Some(1420)))
        })
        .build();

    builder
        .plugin(navigation)
        .menu(menu)
        .on_menu_event(|app, event| {
            let action = event.id().as_ref();
            if matches!(
                action,
                "settings" | "new-topic" | "search" | "toggle-sidebar"
            ) {
                let _ = app.emit("desktop-action", action);
            }
        })
}
