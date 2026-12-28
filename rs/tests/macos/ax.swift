import AppKit
import ApplicationServices
import ImageIO

let bundleID = "com.proton1917.neutronstudio.rs"
let usage = """
rs-ax trust
rs-ax PID tree [关键词]
rs-ax PID press|timed-press|focus|select|scroll|hover|show-menu 目标 [序号]
rs-ax PID hover-title|escape
rs-ax PID rename-topic|topic-menu 已选话题 [序号]
rs-ax PID choose 下拉框 选项名 [序号]
rs-ax PID set|replace 目标 文本 [序号]   （文本为 - 时读取标准输入）
rs-ax PID resize 宽 高
rs-ax PID fit 宽 高
NEUTRON_RS_AX_QUICK=1 rs-ax PID tree|press|capture  （仅隔离后台的快捷助手）
rs-ax PID check-fixtures|pick-fixtures 隔离资料内的公开附件目录
rs-ax PID capture 工作树内.context下的PNG绝对路径
rs-ax PID menu 设置…|新建话题|重命名话题…|搜索消息…|快捷助手…|文件库|旧版资料与导入…|重新加载|显示或隐藏侧栏|退出 Neutron Studio RS
目标按名称、角色（如 AXTextArea）或 角色=名称 精确匹配。重名时序号从 1 开始。
"""

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func check(_ status: AXError, _ operation: String) {
    guard status == .success else { fail("\(operation) 失败，AX 错误 \(status.rawValue)") }
}

func trusted() -> Bool {
    #if compiler(>=6.4)
    if #available(macOS 27.3, *) {
        let options = [kAXTrustedCheckOptionTargetBundleIdentifier as String: bundleID]
        return AXIsProcessTrustedWithOptions(options as CFDictionary)
    }
    #endif
    return AXIsProcessTrusted()
}

let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../..").resolvingSymlinksInPath().path

func target(_ pid: pid_t) -> NSRunningApplication {
    let bundle = root + "/rs/target/release/bundle/macos/Neutron Studio RS.app"
    guard let profile = ProcessInfo.processInfo.environment["NEUTRON_RS_DATA_DIR"],
          profile.hasPrefix(root + "/.context/"),
          URL(fileURLWithPath: profile).resolvingSymlinksInPath().path == profile
    else { fail("请使用工作树 .context 下隔离资料目录的绝对路径 NEUTRON_RS_DATA_DIR。") }

    guard let app = NSRunningApplication(processIdentifier: pid),
          app.bundleIdentifier == bundleID,
          app.bundleURL?.resolvingSymlinksInPath().path == bundle,
          let executable = Bundle(path: bundle)?.executableURL,
          executable.resolvingSymlinksInPath().path.hasPrefix(bundle + "/Contents/MacOS/"),
          app.executableURL?.resolvingSymlinksInPath().path == executable.path
    else { fail("目标不是本工作树的 Neutron Studio RS 发布包。") }

    let lock = profile + "/neutron.sqlite3.lock"
    let probe = Process()
    probe.executableURL = URL(fileURLWithPath: "/usr/sbin/lsof")
    probe.arguments = ["-nP", "-a", "-t", "-p", String(pid), "--", lock]
    probe.standardOutput = FileHandle.nullDevice
    guard URL(fileURLWithPath: lock).resolvingSymlinksInPath().path == lock,
          (try? FileManager.default.attributesOfItem(atPath: lock)[.referenceCount]) as? Int == 1,
          (try? probe.run()) != nil else { fail("不能核对隔离资料库锁。") }
    probe.waitUntilExit()
    guard probe.terminationStatus == 0, !app.isTerminated else { fail("目标进程未持有指定隔离资料库锁。") }
    if ProcessInfo.processInfo.environment["NEUTRON_RS_BACKGROUND"] == "1" {
        guard app.activationPolicy == .accessory, !app.isActive else {
            fail("后台验收只接受未激活的隔离 Accessory 实例。")
        }
    }
    return app
}

// AX 没有公开窗口编号属性。仅用测试机上的 HIServices 符号，避免枚举其他应用的窗口。
@_silgen_name("_AXUIElementGetWindow")
func windowID(_ element: AXUIElement, _ result: UnsafeMutablePointer<CGWindowID>) -> AXError

func capture(_ path: String, _ window: AXUIElement, _ app: NSRunningApplication) throws {
    let output = URL(fileURLWithPath: path)
    let directory = output.deletingLastPathComponent().resolvingSymlinksInPath()
    guard path.hasPrefix(root + "/.context/"), output.pathExtension == "png",
          directory.appendingPathComponent(output.lastPathComponent).path == path,
          FileManager.default.fileExists(atPath: directory.path)
    else { fail("请指定工作树 .context 已有目录下的 PNG 文件绝对路径。") }
    guard CGPreflightScreenCaptureAccess() else { fail("macOS 未允许截图。未请求授权。") }
    var id = CGWindowID(0)
    check(windowID(window, &id), "主窗口编号")
    guard id != 0,
          let info = CGWindowListCopyWindowInfo(.optionIncludingWindow, id) as? [[String: Any]],
          info.count == 1, let row = info.first, row[kCGWindowNumber as String] as? UInt32 == id,
          row[kCGWindowOwnerPID as String] as? pid_t == app.processIdentifier
    else { fail("无法核对 RS 主窗口编号与归属。") }
    let onscreen = row[kCGWindowIsOnscreen as String] as? Bool == true
    if !onscreen {
        let ax = AXUIElementCreateApplication(app.processIdentifier)
        guard ProcessInfo.processInfo.environment["NEUTRON_RS_BACKGROUND"] == "1"
        else { fail("离屏窗口需要隔离后台配置。") }
        guard !app.isActive, !app.isHidden, window.read(kAXMinimizedAttribute) as? Bool == false
        else { fail("离屏窗口处于活动、隐藏或最小化状态。活动 \(app.isActive)，隐藏 \(app.isHidden)。") }
        // AXWindows 可以不列出其他空间的窗口。只接受 AXMainWindow 直接指向的标准窗口。
        let primary = ax.child(kAXMainWindowAttribute)
        var onlyID = CGWindowID(0)
        guard primary.read(kAXSubroleAttribute) as? String == kAXStandardWindowSubrole,
              windowID(primary, &onlyID) == .success, onlyID == id
        else { fail("无法核对离屏标准主窗口。") }
    }
    guard let layer = row[kCGWindowLayer as String] as? Int, layer == 0 || layer == -1
    else { fail("RS 主窗口层级异常。") }
    guard let bounds = row[kCGWindowBounds as String] as? [String: NSNumber],
          let w = bounds["Width"]?.intValue, let h = bounds["Height"]?.intValue, w > 0, h > 0
    else { fail("无法核对 RS 主窗口尺寸。") }

    let temporary = directory.appendingPathComponent("rs-\(UUID().uuidString).png")
    defer { try? FileManager.default.removeItem(at: temporary) }
    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    process.arguments = ["-x", "-o", "-a", "-l", String(id), temporary.path]
    try process.run()
    process.waitUntilExit()
    guard process.terminationStatus == 0, !app.isTerminated,
          let source = CGImageSourceCreateWithURL(temporary as CFURL, nil),
          let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
          image.width % w == 0, image.width / w > 0, image.width / w * h == image.height
    else { throw NSError(domain: "RS 截图失败或原生像素尺寸与主窗口不一致", code: 1) }
    let report: [String: Any] = ["viewport": [w, h], "scale": image.width / w,
                                 "uptimeNs": clock_gettime_nsec_np(CLOCK_UPTIME_RAW),
                                 "pixels": [image.width, image.height], "window": id, "layer": layer,
                                 "onscreen": onscreen, "pid": app.processIdentifier]
    let data = try JSONSerialization.data(withJSONObject: report)
    guard rename(temporary.path, path) == 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
    print(String(decoding: data, as: UTF8.self))
}

extension AXUIElement {
    func read(_ key: String) -> CFTypeRef? {
        var result: CFTypeRef?
        var code = AXUIElementCopyAttributeValue(self, key as CFString, &result)
        if code == .cannotComplete {
            usleep(60000)
            code = AXUIElementCopyAttributeValue(self, key as CFString, &result)
        }
        if code == .attributeUnsupported || code == .noValue { return nil }
        check(code, key)
        return result
    }

    func child(_ key: String) -> AXUIElement {
        guard let value = read(key), CFGetTypeID(value) == AXUIElementGetTypeID() else { fail("未找到 \(key)") }
        return value as! AXUIElement
    }

    func write(_ key: String, _ value: CFTypeRef) {
        check(AXUIElementSetAttributeValue(self, key as CFString, value), key)
    }

    func act(_ action: String) {
        check(AXUIElementPerformAction(self, action as CFString), action)
    }
}

let args = Array(CommandLine.arguments.dropFirst())
if args.isEmpty || args == ["--help"] { print(usage); exit(0) }
guard trusted() else { fail("macOS 未允许访问 RS 辅助功能。未请求授权。") }
if args == ["trust"] { print("RS 辅助功能权限检查通过。"); exit(0) }
guard args.count >= 2, let pid = pid_t(args[0]), pid > 0 else { fail(usage) }
let command = args[1]
let quick = ProcessInfo.processInfo.environment["NEUTRON_RS_AX_QUICK"] == "1"
if quick {
    guard ProcessInfo.processInfo.environment["NEUTRON_RS_BACKGROUND"] == "1",
          ["tree", "press", "capture"].contains(command) else { fail(usage) }
}
let writing = command == "set" || command == "replace"
let required = writing || command == "choose" ? 4 : 3
let query = args.count > 2 ? args[2] : ""
switch command {
case "tree": guard args.count <= 3 else { fail(usage) }
case "capture", "check-fixtures", "pick-fixtures": guard args.count == 3 else { fail(usage) }
case "hover-title", "escape": guard args.count == 2 else { fail(usage) }
case "menu", "resize", "fit": break
case "increment", "decrement", "press", "timed-press", "select", "scroll", "set", "replace", "focus", "hover", "choose", "show-menu", "rename-topic", "topic-menu":
    guard !query.isEmpty, (required...required + 1).contains(args.count) else { fail(usage) }
    if args.count > required, (Int(args[required]) ?? 0) < 1 { fail(usage) }
default: fail(usage)
}
let input = writing && args[3] == "-" ? String(decoding: FileHandle.standardInput.readDataToEndOfFile(), as: UTF8.self) : nil
let app = target(pid)
func requireSession() {
    guard let session = CGSessionCopyCurrentDictionary() as? [String: Any],
          session[kCGSessionOnConsoleKey as String] as? Bool == true,
          session["CGSSessionScreenIsLocked"] as? Bool != true else { fail("当前会话已锁定或不可用。") }
}
requireSession()
let ax = AXUIElementCreateApplication(pid)
check(AXUIElementSetMessagingTimeout(ax, 4), "设置测试进程的辅助功能读取超时")
// The only native dialog this command can operate is the isolated process's open panel.
if command == "check-fixtures" || command == "pick-fixtures" {
    let folder = URL(fileURLWithPath: query)
    let files = ["01.txt", "02.png", "03.pdf"]
    guard ProcessInfo.processInfo.environment["NEUTRON_RS_BACKGROUND"] == "1",
          let profile = ProcessInfo.processInfo.environment["NEUTRON_RS_DATA_DIR"],
          folder.deletingLastPathComponent().path == profile,
          folder.lastPathComponent.range(of: "^composer-[a-z0-9_]{8}$", options: .regularExpression) != nil,
          folder.resolvingSymlinksInPath().path == query,
          (try? FileManager.default.contentsOfDirectory(atPath: query).sorted()) == files,
          CGPreflightPostEventAccess(), CGPreflightScreenCaptureAccess(),
          app.activationPolicy == .accessory, !app.isActive, !app.isHidden, !app.isTerminated
    else { fail("仅允许后台隔离实例选择公开附件，需要已有的发事件和截图权限。") }
    if command == "check-fixtures" { exit(0) }

    func owned(_ element: AXUIElement) -> Bool {
        var owner: pid_t = 0
        return AXUIElementGetPid(element, &owner) == .success && owner == pid
    }
    func activeTarget() -> Bool {
        !app.isActive && !app.isHidden && !app.isTerminated && app.activationPolicy == .accessory
    }
    func control(_ parent: AXUIElement, _ key: String) -> AXUIElement? {
        guard let raw = parent.read(key), CFGetTypeID(raw) == AXUIElementGetTypeID() else { return nil }
        let element = raw as! AXUIElement
        return owned(element) ? element : nil
    }
    func waitFor(_ test: () -> Bool) -> Bool {
        for _ in 0..<30 {
            guard activeTarget() else { return false }
            if test() { return true }
            usleep(100000)
        }
        return false
    }
    func panel() -> AXUIElement? {
        let windows = ax.read(kAXWindowsAttribute) as? [AXUIElement] ?? []
        let dialogs = windows.filter { owned($0) && $0.read(kAXModalAttribute) as? Bool == true }
        guard dialogs.count == 1, let dialog = dialogs.first,
              let button = control(dialog, kAXDefaultButtonAttribute),
              let title = button.read(kAXTitleAttribute) as? String, ["打开", "Open"].contains(title),
              let cancel = control(dialog, kAXCancelButtonAttribute),
              let back = cancel.read(kAXTitleAttribute) as? String, ["取消", "Cancel"].contains(back)
        else { return nil }
        return dialog
    }
    guard waitFor({ panel() != nil }), let dialog = panel()
    else { fail("未能在目标进程内定位唯一的打开面板。") }
    func samePanel() -> Bool {
        guard activeTarget(), let current = panel() else { return false }
        return CFEqual(current, dialog)
    }
    func stop(_ reason: String) -> Never {
        if samePanel(), let cancel = control(dialog, kAXCancelButtonAttribute) {
            _ = AXUIElementPerformAction(cancel, kAXPressAction as CFString)
        }
        fail(reason)
    }
    func send(_ key: CGKeyCode, _ flags: CGEventFlags) {
        requireSession()
        guard samePanel() else { stop("打开面板已变化。") }
        for down in [true, false] {
            guard activeTarget(), let event = CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: down)
            else { stop("无法将按键发送到隔离面板。") }
            event.flags = flags
            event.postToPid(pid)
        }
    }
    // Navigate only by absolute path. Never enumerate the initially displayed directory.
    send(5, [.maskCommand, .maskShift])
    func pathField() -> AXUIElement? {
        guard let field = control(ax, kAXFocusedUIElementAttribute),
              let role = field.read(kAXRoleAttribute) as? String, [kAXTextFieldRole, kAXComboBoxRole].contains(role),
              let sheet = control(field, kAXTopLevelUIElementAttribute),
              sheet.read(kAXRoleAttribute) as? String == kAXSheetRole,
              let window = control(field, kAXWindowAttribute), CFEqual(dialog, window)
        else { return nil }
        return field
    }
    guard waitFor({ pathField() != nil }), let field = pathField(),
          AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, query as CFString) == .success,
          waitFor({ field.read(kAXValueAttribute) as? String == query }),
          let sheet = control(field, kAXTopLevelUIElementAttribute),
          let go = control(sheet, kAXDefaultButtonAttribute),
          let title = go.read(kAXTitleAttribute) as? String, ["前往", "Go", "打开", "Open"].contains(title),
          activeTarget(), AXUIElementPerformAction(go, kAXPressAction as CFString) == .success
    else { stop("无法定位公开附件目录。") }

    func showsPublicFolder(_ element: AXUIElement, depth: Int = 0) -> Bool {
        guard owned(element), depth < 6, let role = element.read(kAXRoleAttribute) as? String else { return false }
        if role == kAXPopUpButtonRole {
            return [kAXValueAttribute, kAXTitleAttribute].contains {
                element.read($0) as? String == folder.lastPathComponent
            }
        }
        guard [kAXWindowRole, kAXGroupRole, kAXToolbarRole, kAXSplitGroupRole].contains(role) else { return false }
        let children = element.read(kAXChildrenAttribute) as? [AXUIElement] ?? []
        return children.contains { showsPublicFolder($0, depth: depth + 1) }
    }
    func fileList() -> AXUIElement? {
        guard let list = control(ax, kAXFocusedUIElementAttribute),
              let role = list.read(kAXRoleAttribute) as? String,
              [kAXOutlineRole, kAXListRole, kAXTableRole, kAXBrowserRole, "AXGrid"].contains(role),
              let window = control(list, kAXWindowAttribute), CFEqual(dialog, window)
        else { return nil }
        return list
    }
    guard waitFor({ fileList() != nil && showsPublicFolder(dialog) })
    else { stop("未在目标面板中确认公开附件目录及文件列表。") }
    send(0, [.maskCommand])
    func paths(_ element: AXUIElement, depth: Int = 0) -> [String] {
        guard owned(element), depth <= 4 else { return [] }
        if let url = element.read(kAXURLAttribute) as? URL, url.isFileURL { return [url.path] }
        if let path = element.read(kAXFilenameAttribute) as? String, path.hasPrefix("/") { return [path] }
        return (element.read(kAXChildrenAttribute) as? [AXUIElement] ?? []).flatMap { paths($0, depth: depth+1) }
    }
    func publicSelection() -> Bool {
        guard let list = fileList(),
              let rows = (list.read(kAXSelectedRowsAttribute) ?? list.read(kAXSelectedChildrenAttribute)) as? [AXUIElement],
              rows.count == files.count else { return false }
        let expected = files.map { folder.appendingPathComponent($0).path }
        return rows.map { Set(paths($0)) } == expected.map { Set([$0]) } && expected.allSatisfy {
            let attrs = try? FileManager.default.attributesOfItem(atPath: $0)
            return attrs?[.type] as? FileAttributeType == .typeRegular && attrs?[.referenceCount] as? Int == 1
        }
    }
    guard waitFor(publicSelection), samePanel(), showsPublicFolder(dialog), publicSelection(),
          let button = control(dialog, kAXDefaultButtonAttribute),
          button.read(kAXEnabledAttribute) as? Bool == true
    else { stop("未能逐一验证所选三个文件的绝对路径和顺序。") }
    requireSession()
    guard activeTarget() else { stop("目标已激活或退出。") }
    button.act(kAXPressAction)
    exit(0)
}

// AppKit reports non-key background windows as AXDialog.
func backgroundStudio(_ element: AXUIElement, title: String = "Neutron Studio RS") -> Bool {
    var id = CGWindowID(0)
    guard ProcessInfo.processInfo.environment["NEUTRON_RS_BACKGROUND"] == "1",
          app.activationPolicy == .accessory, !app.isActive, !app.isHidden,
          element.read(kAXRoleAttribute) as? String == kAXWindowRole,
          element.read(kAXSubroleAttribute) as? String == kAXDialogSubrole,
          element.read(kAXTitleAttribute) as? String == title,
          (ax.read(kAXWindowsAttribute) as? [AXUIElement])?.count == (quick ? 2 : 1),
          windowID(element, &id) == .success, id != 0,
          let info = CGWindowListCopyWindowInfo(.optionIncludingWindow, id) as? [[String: Any]],
          info.count == 1, let row = info.first,
          row[kCGWindowNumber as String] as? UInt32 == id,
          row[kCGWindowOwnerPID as String] as? pid_t == pid,
          row[kCGWindowLayer as String] as? Int == -1,
          row[kCGWindowIsOnscreen as String] as? Bool == true else { return false }
    return true
}
// AppKit removes an accessory window from AXWindows while its Space is off screen.
func resolveWindow() -> AXUIElement {
    let deadline = ProcessInfo.processInfo.systemUptime + 18
    repeat {
        requireSession()
        if !quick, let main = ax.read(kAXMainWindowAttribute), CFGetTypeID(main) == AXUIElementGetTypeID() {
            return main as! AXUIElement
        }
        let windows = ax.read(kAXWindowsAttribute) as? [AXUIElement] ?? []
        if quick {
            let candidates = windows.filter { $0.read(kAXTitleAttribute) as? String == "快捷助手" }
            if candidates.count == 1, let assistant = candidates.first,
               windows.contains(where: { backgroundStudio($0) }),
               backgroundStudio(assistant, title: "快捷助手"),
               assistant.read(kAXMinimizedAttribute) as? Bool == false { return assistant }
            guard windows.count <= 2, !app.isTerminated, !app.isActive, !app.isHidden else { break }
            usleep(200000)
            continue
        }
        if windows.count == 1, windows[0].read(kAXSubroleAttribute) as? String == kAXStandardWindowSubrole ||
            backgroundStudio(windows[0]) {
            return windows[0]
        }
        guard windows.count <= 1, !app.isTerminated, !app.isActive, app.activationPolicy == .accessory,
              ProcessInfo.processInfo.environment["NEUTRON_RS_BACKGROUND"] == "1" else { break }
        usleep(200000)
    } while ProcessInfo.processInfo.systemUptime < deadline
    fail(quick ? "未找到唯一的隔离快捷助手窗口。" : "未找到唯一的 RS 标准窗口。")
}
let window = resolveWindow()
var owner: pid_t = 0
check(AXUIElementGetPid(window, &owner), "主窗口 PID")
guard owner == pid else { fail("主窗口归属不符。") }
if ["capture", "hover", "hover-title", "escape", "choose", "show-menu"].contains(command) {
    guard window.read(kAXSubroleAttribute) as? String == kAXStandardWindowSubrole ||
          backgroundStudio(window, title: quick ? "快捷助手" : "Neutron Studio RS")
    else { fail("目标不是 RS 的主窗口。") }
}
let children = window.read(kAXChildrenAttribute) as? [AXUIElement] ?? []
guard !children.contains(where: { $0.read(kAXRoleAttribute) as? String == kAXSheetRole }) else {
    fail("主窗口已打开系统面板。")
}
if command == "capture" {
    do { try capture(query, window, app) } catch { fail("截图失败，\(error)") }
    exit(0)
}
if ["hover", "hover-title", "escape", "rename-topic", "topic-menu"].contains(command) {
    guard CGPreflightPostEventAccess(), !app.isTerminated else { fail("目标已退出或系统未允许发送事件。") }
}
if command == "escape" {
    var escape: UniChar = 0x1b
    for down in [true, false] {
        guard let event = CGEvent(keyboardEventSource: nil, virtualKey: 53, keyDown: down) else { fail("无法创建 Escape 事件。") }
        event.flags = []
        event.keyboardSetUnicodeString(stringLength: 1, unicodeString: &escape)
        event.postToPid(pid)
        if down { usleep(50000) }
    }
    exit(0)
}
if command == "resize" || command == "fit" {
    guard args.count == 4, let w = Int(args[2]), let h = Int(args[3]), w >= 560, h >= 480 else { fail(usage) }
    if command == "fit" {
        guard let screen = NSScreen.screens.first else { fail("未能确定屏幕尺寸。") }
        let work = screen.visibleFrame
        guard w <= Int(work.width), h <= Int(work.height) + 1 else { fail("窗口尺寸超出可用范围。") }
        var point = CGPoint(x: (work.midX - CGFloat(w) * 0.5).rounded(), y: screen.frame.maxY - work.maxY)
        window.write(kAXPositionAttribute, AXValueCreate(.cgPoint, &point)!)
    }
    var size = CGSize(width: w, height: h)
    window.write(kAXSizeAttribute, AXValueCreate(.cgSize, &size)!)
    exit(0)
}

if command == "menu" {
    let menus = ["设置…": "Neutron Studio RS", "退出 Neutron Studio RS": "Neutron Studio RS",
                 "文件库": "文件", "旧版资料与导入…": "文件", "新建话题": "对话", "重命名话题…": "对话", "搜索消息…": "对话",
                 "快捷助手…": "对话", "重新加载": "显示", "显示或隐藏侧栏": "窗口"]
    guard args.count == 3, let parent = menus[args[2]] else { fail(usage) }
    let items = ax.child(kAXMenuBarAttribute).read(kAXChildrenAttribute) as? [AXUIElement] ?? []
    guard let item = items.first(where: { $0.read(kAXTitleAttribute) as? String == parent }),
          let menu = (item.read(kAXChildrenAttribute) as? [AXUIElement])?.first,
          let entries = menu.read(kAXChildrenAttribute) as? [AXUIElement],
          let action = entries.first(where: { $0.read(kAXTitleAttribute) as? String == args[2] }),
          !app.isTerminated else { fail("未找到 RS 菜单项。") }
    action.act(kAXPressAction)
    exit(0)
}

let fields = [kAXRoleAttribute, kAXSubroleAttribute, kAXTitleAttribute, kAXDescriptionAttribute,
              kAXPlaceholderValueAttribute, kAXHelpAttribute, kAXEnabledAttribute, kAXFocusedAttribute,
              kAXSelectedAttribute, kAXChildrenAttribute] + (command == "tree" ? [kAXPositionAttribute, kAXSizeAttribute] : [])
let editing = [kAXTextFieldRole, kAXTextAreaRole, kAXComboBoxRole, kAXIncrementorRole]
var matches: [AXUIElement] = []
var foundWebArea = false
let requested = args.count > required ? Int(args[required]) : nil

func frame(_ position: AnyObject?, _ size: AnyObject?) -> CGRect? {
    var p = CGPoint.zero, s = CGSize.zero
    guard let position, let size, CFGetTypeID(position) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID(),
          AXValueGetValue(position as! AXValue, .cgPoint, &p),
          AXValueGetValue(size as! AXValue, .cgSize, &s) else { return nil }
    return CGRect(origin: p, size: s)
}

func hover(_ node: AXUIElement) {
    var id = CGWindowID(0)
    check(windowID(window, &id), "主窗口编号")
    guard let outer = frame(window.read(kAXPositionAttribute), window.read(kAXSizeAttribute)),
          let inner = frame(node.read(kAXPositionAttribute), node.read(kAXSizeAttribute)), !inner.isEmpty
    else { fail("无法定位控件。") }
    let point = CGPoint(x: inner.midX, y: command == "hover-title" ? outer.minY + 20 : inner.midY)
    guard id != 0, outer.contains(point), !app.isTerminated,
          let event = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left)
    else { fail("悬停目标不在当前 RS 主窗口内。") }
    event.flags = []
    event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(id))
    event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(id))
    event.postToPid(pid)
}

if command == "hover-title" { hover(window); exit(0) }

// WebKit 可在单独的进程中投射内容。只沿已核对主窗口的 AXChildren 遍历。
func walk(_ node: AXUIElement, depth: Int = 0, inWeb: Bool = false) {
    var data: CFArray?
    var code = AXUIElementCopyMultipleAttributeValues(node, fields as CFArray, [], &data)
    if code == .cannotComplete {
        usleep(60000)
        code = AXUIElementCopyMultipleAttributeValues(node, fields as CFArray, [], &data)
    }
    check(code, "读取控件")
    guard let values = data as? [AnyObject], values.count == fields.count,
          let role = values[0] as? String else { return }
    if role == kAXSheetRole || values[1] as? String == kAXSecureTextFieldSubrole { return }
    if role == "AXWebArea" { foundWebArea = true }
    let web = inWeb || role == "AXWebArea"
    var names = values[2...5].compactMap { ($0 as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) }
        .filter { !$0.isEmpty }
    if names.contains("钥匙串管理") { return }
    if web && [kAXSliderRole, kAXButtonRole, kAXIncrementorRole].contains(role) && command == "tree" {
        if let number = node.read(kAXValueAttribute) as? NSNumber { names.append(number.stringValue) }
    } else if web && [kAXStaticTextRole, kAXPopUpButtonRole, kAXCheckBoxRole, kAXRadioButtonRole].contains(role) {
        if let value = node.read(kAXValueAttribute) {
            if let string = value as? String { names.append(string) }
            if let number = value as? NSNumber { names.append(number.stringValue) }
        }
    }
    if command == "tree" {
        let labels = NSOrderedSet(array: names).array.compactMap { ($0 as? String).map { String($0.prefix(160)).debugDescription } }
        var line = String(repeating: "  ", count: depth) + ([role] + labels).joined(separator: " ")
        if let r = frame(values[10], values[11]) {
            line += String(format: " [%.0f,%.0f %.0f×%.0f]", r.minX, r.minY, r.width, r.height)
        }
        if values[6] as? Bool == false { line += " [不可用]" }
        if values[7] as? Bool == true { line += " [焦点]" }
        if values[8] as? Bool == true { line += " [已选]" }
        if query.isEmpty || line.contains(query) { print(line) }
    } else if web && (query == role || names.contains(query) || names.contains(where: { role + "=" + $0 == query })) {
        if !writing || editing.contains(role) { matches.append(node) }
    }
    for child in values[9] as? [AXUIElement] ?? [] {
        if matches.count == requested { return }
        walk(child, depth: depth + 1, inWeb: web)
    }
}

walk(window)
guard foundWebArea else { fail("RS 主窗口尚未暴露 AXWebArea。") }
if command == "tree" { exit(0) }
let ordinal = args.count > required ? requested : (matches.count == 1 ? 1 : nil)
guard let ordinal, ordinal > 0, ordinal <= matches.count else {
    fail("匹配到 \(matches.count) 个控件，请核对 tree，重名时指定角色或序号。")
}
let node = matches[ordinal - 1]
guard !app.isTerminated, node.read(kAXEnabledAttribute) as? Bool != false else { fail("目标已退出或控件不可用。") }
switch command {
case "increment", "decrement":
    guard node.read(kAXRoleAttribute) as? String == kAXSliderRole else {fail("请指定 AXSlider。")}
    node.act(command == "increment" ? kAXIncrementAction : kAXDecrementAction)
case "press": node.act(kAXPressAction)
case "rename-topic", "topic-menu":
    guard backgroundStudio(window), query.hasPrefix("AXStaticText="), query.hasSuffix(" 归档"),
          node.read(kAXSelectedAttribute) as? Bool == true else {
        fail("请先确认所选的隔离话题行。")
    }
    node.write(kAXFocusedAttribute, kCFBooleanTrue)
    guard node.read(kAXFocusedAttribute) as? Bool == true, !app.isActive, !app.isTerminated
    else { fail("目标话题行未取得键盘焦点。") }
    let menu = command == "topic-menu"
    var functionKey: UniChar = menu ? 0xf70d : 0xf705
    for down in [true, false] {
        guard let event = CGEvent(keyboardEventSource: nil, virtualKey: menu ? 109 : 120, keyDown: down)
        else { fail("不能创建话题按键。") }
        event.flags = menu ? [.maskShift, .maskSecondaryFn] : [.maskSecondaryFn]
        event.keyboardSetUnicodeString(stringLength: 1, unicodeString: &functionKey)
        event.postToPid(pid)
        if down { usleep(50000) }
    }
case "show-menu": node.act(kAXShowMenuAction)
case "timed-press":
    let reportSpan = ProcessInfo.processInfo.environment["NEUTRON_RS_AX_PRESS_SPAN"] == "1"
    let start = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
    node.act(kAXPressAction)
    if reportSpan {
        print(start, clock_gettime_nsec_np(CLOCK_UPTIME_RAW))
    } else {
        print(start)
    }
case "select": node.write(kAXSelectedAttribute, kCFBooleanTrue)
case "scroll": node.act("AXScrollToVisible")
case "focus": node.write(kAXFocusedAttribute, kCFBooleanTrue)
case "hover": hover(node)
case "choose":
    guard node.read(kAXRoleAttribute) as? String == kAXPopUpButtonRole else { fail("请选择 AXPopUpButton。") }
    if node.read(kAXValueAttribute) as? String != args[3] {
        node.write(kAXValueAttribute, args[3] as CFString)
        guard node.read(kAXValueAttribute) as? String == args[3] else { fail("回读下拉框的选项与目标不一致。") }
    }
case "set", "replace":
    let text = input ?? args[3]
    node.write(kAXFocusedAttribute, kCFBooleanTrue)
    if node.read(kAXRoleAttribute) as? String == kAXIncrementorRole {
        guard command == "set", let number = Int(text), (1...3600).contains(number)
        else { fail("请输入有效的正整数。") }
        guard let current = (node.read(kAXValueAttribute) as? NSNumber)?.intValue else { fail("未能读取初始数值。") }
        // WebKit exposes a spinbutton as an incrementor. Its AXValue write can succeed without changing the field.
        if query == "AXIncrementor", node.read(kAXTitleAttribute) as? String == "超时" ||
            node.read(kAXDescriptionAttribute) as? String == "超时" {
            guard current == 60, number == 3, backgroundStudio(window) else { fail("请核对隔离样本的超时字段。") }
            var remaining = current
            while remaining > number {
                guard !app.isActive, !app.isTerminated else { fail("隔离窗口已激活或退出。") }
                node.act(kAXDecrementAction)
                remaining -= 1
                for _ in 0..<16 {
                    if (node.read(kAXValueAttribute) as? NSNumber)?.intValue == remaining { break }
                    usleep(12000)
                }
                guard (node.read(kAXValueAttribute) as? NSNumber)?.intValue == remaining else { fail("单步修改超时后数值未同步。") }
            }
        } else {
            node.write(kAXValueAttribute, NSNumber(value: number))
        }
        guard (node.read(kAXValueAttribute) as? NSNumber)?.intValue == number else { fail("回读数值与目标不一致。") }
        exit(0)
    } else if command == "set" {
        node.write(kAXValueAttribute, text as CFString)
    } else {
        guard let previous = node.read(kAXValueAttribute) as? String else { fail("无法读取输入框长度。") }
        var range = CFRange(location: 0, length: previous.utf16.count)
        node.write(kAXSelectedTextRangeAttribute, AXValueCreate(.cfRange, &range)!)
        node.write(kAXSelectedTextAttribute, text as CFString)
    }
    // A contenteditable paragraph split can finish after the AX write returns.
    func matchesValue() -> Bool {
        if node.read(kAXValueAttribute) as? String == text { return true }
        guard text.contains("\n"), node.read(kAXRoleAttribute) as? String == kAXTextAreaRole,
              let blocks = node.read(kAXChildrenAttribute) as? [AXUIElement] else { return false }
        var lines = [String]()
        for block in blocks {
            guard block.read(kAXRoleAttribute) as? String == kAXGroupRole,
                  let parts = block.read(kAXChildrenAttribute) as? [AXUIElement], !parts.isEmpty
            else { return false }
            var line = ""
            for part in parts {
                guard part.read(kAXRoleAttribute) as? String == kAXStaticTextRole,
                      let raw = part.read(kAXValueAttribute) as? String else { return false }
                line += raw
            }
            lines.append(line)
        }
        return lines.joined(separator: "\n") == text
    }
    for _ in 0..<6 {
        if matchesValue() { exit(0) }
        usleep(40000)
    }
    guard matchesValue() else { fail("回读输入框内容与目标值不一致。") }
default: fail(usage)
}
