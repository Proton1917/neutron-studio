import AppKit
import ApplicationServices

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func output(_ path: String, _ arguments: String...) -> String? {
    let p = Process(), pipe = Pipe()
    p.executableURL = URL(fileURLWithPath: path)
    p.arguments = arguments
    p.standardOutput = pipe
    p.standardError = FileHandle.nullDevice
    guard (try? p.run()) != nil else { return nil }
    let data = pipe.fileHandleForReading.readDataToEndOfFile()
    p.waitUntilExit()
    return p.terminationStatus == 0 ? String(decoding: data, as: UTF8.self) : nil
}

func processStart(_ pid: pid_t) -> UInt64 {
    var info = rusage_info_v0()
    let result = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V0, $0) }
    }
    guard result == 0 else { fail("无法读取进程起点。") }
    var tb = mach_timebase_info_data_t()
    mach_timebase_info(&tb)
    return info.ri_proc_start_abstime * UInt64(tb.numer) / UInt64(tb.denom)
}

func now() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }

func trusted(_ identifier: String) -> Bool {
    #if compiler(>=6.4)
    if #available(macOS 27.3, *) {
        let options = [kAXTrustedCheckOptionTargetBundleIdentifier as String: identifier]
        return AXIsProcessTrustedWithOptions(options as CFDictionary)
    }
    #endif
    return AXIsProcessTrusted()
}

// Store only the inspected control states and timings. Message text stays out of the trace.
final class SidebarScan {
    var nodes = 0, failures = 0
    var longestRead: UInt64 = 0
    var controls: [String: Any] = [:]

    func observed(_ began: UInt64, ok: Bool) {
        longestRead = max(longestRead, now() - began)
        if !ok { failures += 1 }
    }

    func record(_ scene: Scene, start: UInt64, end: UInt64) -> [String: Any] {
        ["start_ns": start, "end_ns": end, "nodes": nodes, "failed_reads": failures,
         "longest_read_ms": Double(longestRead) / 1e6, "web": !scene.web.isEmpty, "input": scene.input,
         "send": scene.send, "search": scene.topics, "assistant_row": scene.assistants,
         "reached": scene.reached, "controls": controls]
    }
}

struct Scene {
    let sidebar: SidebarScan? = traceSidebar ? SidebarScan() : nil
    var input = false, send = false, done = false
    var webArea: AXUIElement?, messages: AXUIElement?, editor: AXUIElement?, sendButton: AXUIElement?
    var topics = false, assistants = false, longQuestion = false, longAnswer = false
    var windowAt: UInt64?, webAt: UInt64?, bodyAt: UInt64?
    var layer: Int?
    var web = Set<pid_t>()

    mutating func inspect(_ node: AXUIElement, inWeb: Bool = false) {
        let keys = [kAXRoleAttribute, kAXChildrenAttribute, kAXEnabledAttribute, kAXSubroleAttribute,
                    kAXTitleAttribute, kAXDescriptionAttribute]
        var data: CFArray?
        let began = sidebar == nil ? 0 : now()
        let status = AXUIElementCopyMultipleAttributeValues(node, keys as CFArray, [], &data)
        sidebar?.observed(began, ok: status == .success)
        sidebar?.nodes += 1
        guard status == .success,
              let values = data as? [AnyObject], values.count == keys.count,
              let role = values[0] as? String, role != kAXSheetRole,
              values[3] as? String != kAXSecureTextFieldSubrole else { return }
        let inside = inWeb || role == "AXWebArea"
        if let sidebar, inside {
            if role == kAXCheckBoxRole {
                for (label, key) in [("助手", "assistants"), ("话题", "topics")]
                    where values[4...5].contains(where: { $0 as? String == label }) {
                    let began = now()
                    let value = read(node, kAXValueAttribute)
                    sidebar.observed(began, ok: value != nil)
                    sidebar.controls[key + "_ns"] = now()
                    sidebar.controls[key] = (value as? NSNumber)?.intValue ?? Int(value as? String ?? "")
                }
            }
            if role == kAXButtonRole && values[4...5].contains(where: { $0 as? String == "添加助手" }) {
                sidebar.controls["add_assistant_ns"] = now()
            }
        }
        if mode == "observe" && inside {
            if role == "AXWebArea" { webArea = node }
            if role == kAXGroupRole && values[4...5].contains(where: { $0 as? String == "消息" }) {
                messages = node
            }
            if role == kAXTextAreaRole { editor = node }
            if role == kAXButtonRole && values[4...5].contains(where: { $0 as? String == "发送" }) {
                sendButton = node
            }
        }
        if role == "AXWebArea" {
            if webAt == nil { webAt = now() }
            var owner: pid_t = 0
            if AXUIElementGetPid(node, &owner) == .success { web.insert(owner) }
        }
        if inside && role == kAXTextAreaRole && values[2] as? Bool != false { input = true }
        if inside && role == kAXButtonRole && values[4...5].contains(where: { $0 as? String == "发送" }) {
            send = true
        }
        if inside && role == kAXStaticTextRole {
            let began = sidebar == nil ? 0 : now()
            let value = read(node, kAXValueAttribute)
            sidebar?.observed(began, ok: value != nil)
            let text = value as? String ?? ""
            if bodyAt == nil && text.contains("【本机回放】") { bodyAt = now() }
            if text.contains("RS235DONE") { done = true }
            if mode == "long" && text.contains("第 48 轮。求前") { longQuestion = true }
            // KaTeX may expose a separate AXStaticText for each digit of the final number.
            if mode == "long" && text.contains("由等差数列求和公式") { longAnswer = true }
        }
        if inside && role == kAXTextFieldRole && values[4...5].contains(where: { $0 as? String == "搜索" }) {
            if !topics { sidebar?.controls["search_ns"] = now() }
            topics = true
        }
        if inside && role == kAXCheckBoxRole && values[4...5].contains(where: {
            ($0 as? String)?.hasPrefix("默认助手 更多 ") == true
        }) {
            if !assistants { sidebar?.controls["assistant_row_ns"] = now() }
            assistants = true
        }
        for child in values[1] as? [AXUIElement] ?? [] { inspect(child, inWeb: inside) }
    }

    var reached: Bool {
        guard input && send && !web.isEmpty else { return false }
        switch mode {
        case "cold", "idle": return true
        case "topics": return topics
        case "assistants": return assistants
        case "long": return longQuestion && longAnswer && !done
        default: return done
        }
    }
}

func read(_ node: AXUIElement, _ key: String) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyAttributeValue(node, key as CFString, &value) == .success ? value : nil
}

@_silgen_name("_AXUIElementGetWindow")
func windowID(_ element: AXUIElement, _ result: UnsafeMutablePointer<CGWindowID>) -> AXError

// AppKit exposes the nonactivating RS window as AXDialog. A normal dialog is not a benchmark target.
func backgroundStudio(_ window: AXUIElement, application: AXUIElement, pid: pid_t) -> Bool {
    var id = CGWindowID(0)
    guard rs, ProcessInfo.processInfo.environment["NEUTRON_RS_BACKGROUND"] == "1",
          let app = NSRunningApplication(processIdentifier: pid), app.bundleIdentifier == bundleID,
          app.activationPolicy == .accessory, !app.isActive, !app.isHidden,
          read(window, kAXRoleAttribute) as? String == kAXWindowRole,
          read(window, kAXTitleAttribute) as? String == "Neutron Studio RS",
          let windows = read(application, kAXWindowsAttribute) as? [AXUIElement],
          windows.count == 1, CFEqual(windows[0], window),
          windowID(window, &id) == .success, id != 0,
          let rows = CGWindowListCopyWindowInfo(.optionIncludingWindow, id) as? [[String: Any]],
          rows.count == 1, let row = rows.first,
          row[kCGWindowNumber as String] as? UInt32 == id,
          row[kCGWindowOwnerPID as String] as? pid_t == pid,
          row[kCGWindowLayer as String] as? Int == -1,
          row[kCGWindowIsOnscreen as String] as? Bool == true else { return false }
    return true
}

func scan(_ pid: pid_t, checkWindow: Bool = false) -> Scene {
    var scene = Scene(), owner: pid_t = 0
    let application = AXUIElementCreateApplication(pid)
    let window: AXUIElement
    let main = read(application, kAXMainWindowAttribute)
    let hasMain = main.map { CFGetTypeID($0) == AXUIElementGetTypeID() } ?? false
    if let value = main, hasMain {
        window = value as! AXUIElement
    } else if let windows = read(application, kAXWindowsAttribute) as? [AXUIElement], windows.count == 1 {
        window = windows[0]
    } else { return scene }
    guard AXUIElementGetPid(window, &owner) == .success, owner == pid else { return scene }
    let subrole = rs || !hasMain ? read(window, kAXSubroleAttribute) as? String : nil
    let dialog = rs && subrole == kAXDialogSubrole
    guard (!rs && hasMain) || subrole == kAXStandardWindowSubrole || dialog else { return scene }
    var id = CGWindowID(0)
    if dialog {
        guard backgroundStudio(window, application: application, pid: pid) else { return scene }
        if checkWindow {
            scene.layer = -1
            scene.windowAt = now()
        }
    } else if checkWindow, windowID(window, &id) == .success, id != 0,
       let rows = CGWindowListCopyWindowInfo(.optionIncludingWindow, id) as? [[String: Any]],
       let row = rows.first, row[kCGWindowOwnerPID as String] as? pid_t == pid,
       row[kCGWindowIsOnscreen as String] as? Bool == true, let layer = row[kCGWindowLayer as String] as? Int,
       layer == 0 || (rs && layer == -1) {
        scene.layer = layer
        scene.windowAt = now()
    }
    scene.inspect(window)
    if dialog && scene.web.isEmpty { return Scene() }
    return scene
}

// WebKit XPC 服务可由 launchd 代管。只纳入已核对 AX 页面或负责进程的服务。
@_silgen_name("responsibility_get_pid_responsible_for_pid")
func responsible(_ pid: pid_t) -> pid_t

func memory(_ pid: pid_t, _ web: Set<pid_t>, _ rs: Bool) -> [String: Any] {
    guard let lines = output("/bin/ps", "-xww", "-o", "pid=,ppid=,rss=,comm=") else { fail("无法读取进程表。") }
    var rows: [pid_t: (parent: pid_t, rss: Int, name: String)] = [:]
    for line in lines.split(separator: "\n") {
        let fields = line.split(maxSplits: 3, whereSeparator: { $0 == " " })
        if fields.count == 4, let p = pid_t(fields[0]), let parent = pid_t(fields[1]), let rss = Int(fields[2]) {
            rows[p] = (parent, rss, String(fields[3].split(separator: "/").last ?? ""))
        }
    }
    var members: Set<pid_t> = [pid]
    for (p, row) in rows where row.name.hasPrefix("com.apple.WebKit.") && (web.contains(p) || responsible(p) == pid) {
        members.insert(p)
    }
    while true {
        let before = members.count
        for (p, row) in rows where members.contains(row.parent) { members.insert(p) }
        if members.count == before { break }
    }
    let parts = members.sorted().compactMap { p -> [String: Any]? in
        guard let row = rows[p] else { return nil }
        let source = p == pid ? "main" : members.contains(row.parent) ? "child" :
                     web.contains(p) ? "ax_web_area" : "responsible_pid"
        return ["pid": p, "role": row.name, "rss_kib": row.rss, "source": source]
    }
    let required = rs ? ["WebKit.WebContent", "WebKit.GPU", "WebKit.Networking"] : ["Helper (Renderer)"]
    let missing = required.filter { role in !members.contains { rows[$0]?.name.contains(role) == true } }
    let total = members.reduce(0) { $0 + (rows[$1]?.rss ?? 0) }
    var result: [String: Any] = ["processes": parts, "renderer_found": !missing.contains(required[0]),
                                 "missing_roles": missing, "observed_rss_kib": total]
    if missing.isEmpty && rows[pid] != nil { result["rss_kib"] = total }
    return result
}

// Record the start of the last negative read. The marker may appear while an AX call is in flight.
struct ProbeHit {
    var absent: UInt64 = 0
    var seen: UInt64 = 0

    mutating func record(_ present: Bool, began: UInt64) {
        guard seen == 0 else { return }
        if present { seen = now() } else { absent = began }
    }

    func interval(_ start: UInt64) -> Double {
        Double(seen - max(start, absent)) / 1e6
    }
}

func attributes(_ node: AXUIElement, _ keys: [String]) -> [AnyObject]? {
    var result: CFArray?
    guard AXUIElementCopyMultipleAttributeValues(node, keys as CFArray, [], &result) == .success,
          let values = result as? [AnyObject], values.count == keys.count else { return nil }
    return values
}

func frame(_ values: ArraySlice<AnyObject>) -> CGRect? {
    guard let position = values.first, let size = values.last,
          CFGetTypeID(position) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID() else { return nil }
    var origin = CGPoint.zero, dimensions = CGSize.zero
    guard AXValueGetValue(position as! AXValue, .cgPoint, &origin),
          AXValueGetValue(size as! AXValue, .cgSize, &dimensions) else { return nil }
    return CGRect(origin: origin, size: dimensions)
}

final class MessageObserver {
    let page: AXUIElement
    let region: AXUIElement?
    let editor: AXUIElement
    let sendParent: AXUIElement
    let viewport: CGRect
    var body = ProbeHit(), tail = ProbeHit(), done = ProbeHit()
    private var observers: [pid_t: AXObserver] = [:]
    private var registered = 0
    private var events: [String: Int] = [:]
    private var searchKey: Any?
    private var polls = 0, failures = 0
    private var searchFallback = false

    init(_ scene: Scene) {
        guard let page = scene.webArea, let editor = scene.editor, let send = scene.sendButton,
              let parent = read(send, kAXParentAttribute), CFGetTypeID(parent) == AXUIElementGetTypeID(),
              let bounds = attributes(page, [kAXPositionAttribute, kAXSizeAttribute]),
              let viewport = frame(bounds[...]), !viewport.isEmpty else { fail("无法在目标网页中定位会话控件。") }
        self.page = page
        self.region = scene.messages
        self.editor = editor
        self.sendParent = parent as! AXUIElement
        self.viewport = viewport
        // Calibrate against a known positive and a known negative before arming the timer.
        for key: Any in [["AXAnyTypeSearchKey"], "AXAnyTypeSearchKey"] {
            self.searchKey = key
            if search("发送")?.contains(where: sendReady) == true && search("RS235DONE")?.isEmpty == true { break }
            self.searchKey = nil
        }
        guard searchKey != nil || region != nil else { fail("目标不支持 AX 文本查找，且没有独立消息区域。") }
        listen(page, [kAXLayoutChangedNotification, kAXCreatedNotification])
        if let region { listen(region, [kAXLayoutChangedNotification, kAXValueChangedNotification]) }
        listen(editor, [kAXValueChangedNotification])
        listen(sendParent, [kAXLayoutChangedNotification])
    }

    deinit {
        for observer in observers.values {
            CFRunLoopRemoveSource(CFRunLoopGetCurrent(), AXObserverGetRunLoopSource(observer), .defaultMode)
        }
    }

    private func listen(_ element: AXUIElement, _ names: [String]) {
        var owner: pid_t = 0
        guard AXUIElementGetPid(element, &owner) == .success, owner > 1 else { return }
        if observers[owner] == nil {
            var observer: AXObserver?
            let status = AXObserverCreate(owner, { _, _, notification, context in
                guard let context else { return }
                let watch = Unmanaged<MessageObserver>.fromOpaque(context).takeUnretainedValue()
                watch.events[notification as String, default: 0] += 1
            }, &observer)
            guard status == .success, let observer else { return }
            CFRunLoopAddSource(CFRunLoopGetCurrent(), AXObserverGetRunLoopSource(observer), .defaultMode)
            observers[owner] = observer
        }
        guard let observer = observers[owner] else { return }
        for name in names {
            if AXObserverAddNotification(observer, element, name as CFString,
                                          Unmanaged.passUnretained(self).toOpaque()) == .success {
                registered += 1
            }
        }
    }

    private func search(_ marker: String) -> [AXUIElement]? {
        guard let searchKey else { return nil }
        let params: [String: Any] = ["AXSearchKey": searchKey, "AXDirection": "AXDirectionNext",
                                     "AXSearchText": marker, "AXResultsLimit": 8]
        var result: CFTypeRef?
        guard AXUIElementCopyParameterizedAttributeValue(page, "AXUIElementsForSearchPredicate" as CFString,
              params as CFDictionary, &result) == .success else { return nil }
        return result as? [AXUIElement]
    }

    private func sendReady(_ node: AXUIElement) -> Bool {
        guard let attrs = attributes(node, [kAXRoleAttribute, kAXTitleAttribute, kAXDescriptionAttribute]),
              attrs[0] as? String == kAXButtonRole else { return false }
        return attrs[1...2].contains(where: { $0 as? String == "发送" })
    }

    private func controls() -> Bool? {
        guard let field = attributes(editor, [kAXRoleAttribute, kAXEnabledAttribute]),
              field[0] as? String == kAXTextAreaRole else { return nil }
        if field[1] as? Bool == false { return false }
        if let nodes = search("发送") { return nodes.contains(where: sendReady) }
        guard let children = read(sendParent, kAXChildrenAttribute) as? [AXUIElement] else { return nil }
        return children.reversed().contains(where: sendReady)
    }

    private func markerText(_ values: [AnyObject]) -> String? {
        guard values[0] as? String == kAXStaticTextRole,
              let text = values[1] as? String, let rect = frame(values[2...3]), !rect.isEmpty,
              viewport.intersects(rect) else { return nil }
        return text
    }

    private func find(_ marker: String) -> Bool? {
        guard let matches = search(marker) else { return nil }
        var failed = false
        for node in matches {
            guard let values = attributes(node, [kAXRoleAttribute, kAXValueAttribute,
                                                kAXPositionAttribute, kAXSizeAttribute]) else {
                failed = true
                continue
            }
            if markerText(values)?.contains(marker) == true { return true }
        }
        return failed ? nil : false
    }

    // The two short-answer paragraphs are direct children of the message row. Skip KaTeX descendants.
    private func paragraphs(_ node: AXUIElement, depth: Int = 0) -> (body: Bool, tail: Bool)? {
        guard let values = attributes(node, [kAXRoleAttribute, kAXValueAttribute,
                                              kAXPositionAttribute, kAXSizeAttribute, kAXChildrenAttribute]),
              let role = values[0] as? String else { return nil }
        if let text = markerText(values) { return (text.contains("【本机回放】"), text.contains("RS235DONE")) }
        guard depth < 3 && role == kAXGroupRole else { return (false, false) }
        guard let children = values[4] as? [AXUIElement] else { return nil }
        var found = (body: false, tail: false)
        for child in children {
            guard let hit = paragraphs(child, depth: depth + 1) else { return nil }
            found.body = found.body || hit.body
            found.tail = found.tail || hit.tail
            if found.body && found.tail { break }
        }
        return found
    }

    func measure(from start: UInt64, pid: pid_t, created: UInt64) -> [String: Any] {
        let first = now()
        var maxDuration: UInt64 = 0
        while now() - start < 15_000_000_000 && processStart(pid) == created {
            let began = now()
            polls += 1
            if searchKey != nil {
                if body.seen == 0 {
                    if let hit = find("【本机回放】") { body.record(hit, began: began) } else { failures += 1 }
                }
                if tail.seen == 0 {
                    let lookup = now()
                    if let hit = find("RS235DONE") { tail.record(hit, began: lookup) } else { failures += 1 }
                }
                if began - start > 500_000_000 && (body.seen == 0 || tail.seen == 0) && region != nil {
                    searchKey = nil
                    searchFallback = true
                    if body.seen == 0 { body.absent = 0 }
                    if tail.seen == 0 { tail.absent = 0 }
                }
            } else if let region, let hit = paragraphs(region) {
                body.record(hit.body, began: began)
                tail.record(hit.tail, began: began)
            } else { failures += 1 }
            if tail.seen > 0 && done.seen == 0 {
                let lookup = now()
                if let ready = controls() { done.record(ready, began: lookup) } else { failures += 1 }
            }
            maxDuration = max(maxDuration, now() - began)
            if done.seen > 0 && body.seen > 0 { break }
            if registered == 0 { usleep(4_000) }
            else { CFRunLoopRunInMode(.defaultMode, 0.004, true) }
        }
        guard done.seen > 0 && body.seen > 0 else {
            fail("未找到完整回放。定点读取 \(polls) 次，读取失败 \(failures) 次，通知 \(events)。")
        }
        // With no missed sample the only honest lower bound is the original request start.
        done.absent = max(done.absent, tail.absent)
        return ["method": searchKey == nil ? "message_region" : "ax_search",
                "subscription_count": registered, "notifications": events, "targeted_checks": polls,
                "read_failures": failures, "search_fallback": searchFallback,
                "first_probe_start_ms": Double(first-start)/1e6, "max_probe_ms": Double(maxDuration)/1e6,
                "first_body_ms": Double(body.seen-start)/1e6, "first_body_probe_interval_ms": body.interval(start),
                "last_line_ms": Double(tail.seen-start)/1e6, "last_line_probe_interval_ms": tail.interval(start),
                "latency_ms": Double(done.seen-start)/1e6, "last_probe_interval_ms": done.interval(start)]
    }
}

func report(_ fields: [String: Any]) {
    let data = try! JSONSerialization.data(withJSONObject: fields, options: [.sortedKeys])
    print(String(decoding: data, as: UTF8.self))
}

let usage = "probe rs|2.3.5 size  或  probe rs|2.3.5 cold|warm|observe PID 隔离目录（冷启动可用 - 从标准输入读取 PID）。RS 另支持 idle|topics|assistants|long|short。"
let args = Array(CommandLine.arguments.dropFirst())
if args == ["--help"] { print(usage); exit(0) }
guard args.count >= 2, ["rs", "2.3.5"].contains(args[0]) else { fail(usage) }
let rs = args[0] == "rs", mode = args[1]
let traceSidebar = rs && (mode == "topics" || mode == "assistants")
    && ProcessInfo.processInfo.environment["NEUTRON_RS_TRACE_SIDEBAR"] == "1"
let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../..").resolvingSymlinksInPath().path
let bundlePath = root + (rs ? "/rs/target/release/bundle/macos/Neutron Studio RS.app" :
                              "/.context/performance/2.3.5/Neutron Studio.app")
let bundleID = rs ? "com.proton1917.neutronstudio.rs" : "com.proton1917.cherrystudio"
guard URL(fileURLWithPath: bundlePath).resolvingSymlinksInPath().path == bundlePath,
      let bundle = Bundle(path: bundlePath), bundle.bundleIdentifier == bundleID,
      let version = bundle.infoDictionary?["CFBundleShortVersionString"] as? String, rs || version == "2.3.5",
      let exe = bundle.executableURL?.resolvingSymlinksInPath(), exe.path.hasPrefix(bundlePath + "/Contents/MacOS/")
else { fail("隔离测试包缺失，或应用标识、版本或路径不符。") }
var metrics: [String: Any] = ["target": args[0], "version": version, "mode": mode]
if mode == "size" {
    for (field, flag) in [("logical_kib", "-Aks"), ("allocated_kib", "-ks")] {
        guard let value = output("/usr/bin/du", flag, bundlePath)?.split(separator: "\t").first,
              let size = Int(value) else { fail("无法统计应用体积。") }
        metrics[field] = size
    }
    report(metrics)
    exit(0)
}
let interaction = ["topics", "assistants", "long", "short"].contains(mode)
guard args.count == 4, ["cold", "warm", "observe"].contains(mode) || (rs && (interaction || mode == "idle")) else { fail(usage) }
let profile = args[3]
let lock = profile + (rs ? "/neutron.sqlite3.lock" : "/Data/cherrystudio.sqlite")
guard profile.hasPrefix(root + "/.context/"), rs || profile == root + "/.context/old-profile/benchmark/userData",
      URL(fileURLWithPath: profile).resolvingSymlinksInPath().path == profile,
      URL(fileURLWithPath: lock).resolvingSymlinksInPath().path == lock
else { fail("请指定本工作树 .context 中的独立资料目录。") }
guard trusted(bundleID) else { fail("未获辅助功能权限。") }
let prearmed = mode == "cold" && args[2] == "-"
let armedAt = now()
if prearmed { print("ready"); fflush(stdout) }
guard let pid = pid_t(prearmed ? (readLine() ?? "") : args[2]), pid > 1 else { fail(usage) }
let created = processStart(pid)
guard !prearmed || created >= armedAt else { fail("目标进程已在观察前启动。") }
var start = created
let timeout = now() + 20_000_000_000
func ownsProfile() -> Bool {
    guard let app = NSRunningApplication(processIdentifier: pid),
          app.bundleIdentifier == bundleID, app.executableURL?.resolvingSymlinksInPath() == exe,
          !rs || ProcessInfo.processInfo.environment["NEUTRON_RS_BACKGROUND"] != "1" ||
              (app.activationPolicy == .accessory && !app.isActive),
          URL(fileURLWithPath: lock).resolvingSymlinksInPath().path == lock,
          (try? FileManager.default.attributesOfItem(atPath: lock)[.referenceCount]) as? Int == 1
    else { return false }
    return output("/usr/sbin/lsof", "-nP", "-a", "-t", "-p", String(pid), "--", lock) == "\(pid)\n"
}
var last: UInt64?
while !ownsProfile() {
    guard now() < timeout, processStart(pid) == created else { fail("未核实目标程序和隔离资料库。") }
    usleep(10_000)
}
metrics["pid"] = pid
metrics["process_start_ns"] = created
var sidebarScans: [[String: Any]] = []
if interaction {
    let began = now()
    let before = scan(pid)
    if let sidebar = before.sidebar { sidebarScans.append(sidebar.record(before, start: began, end: now())) }
    guard before.input, before.send, !before.reached else { fail("交互前页面不符或目标内容已经存在。") }
    start = now()
    FileHandle.standardError.write(Data("观察已就绪，等待交互。\n".utf8))
} else if mode == "idle" {
    start = now()
}
if mode == "warm" || mode == "observe" {
    let before = scan(pid)
    guard before.input, before.send, !before.done, before.bodyAt == nil else { fail("请在新话题的输入框中准备测试题。") }
    let observer = mode == "observe" ? MessageObserver(before) : nil
    let armed = now()
    FileHandle.standardError.write(Data("观察已就绪，可向本机回放服务发送题目。\n".utf8))
    guard let times = readLine()?.split(separator: " "), times.count == 2,
          let received = UInt64(times[0]), let sent = UInt64(times[1]),
          received >= armed, sent >= received, sent <= now() else { fail("本次回放时间无效。") }
    start = received
    metrics["received_ns"] = received
    metrics["server_ms"] = Double(sent - received) / 1e6
    if let observer {
        let observation = observer.measure(from: received, pid: pid, created: created)
        metrics.merge(observation) { _, measured in measured }
        metrics["mode"] = "warm"
        metrics["frontmost_at_ready"] = read(AXUIElementCreateApplication(pid), kAXFrontmostAttribute) as? Bool
        guard ownsProfile(), processStart(pid) == created else { fail("测量期间目标已变更。") }
        let after = scan(pid)
        guard after.input, after.send, after.done, after.bodyAt != nil, !after.web.isEmpty
        else { fail("定点观察后未从完整控件树复核正文、末行和发送状态。") }
        let deadline = observer.done.seen + 3_000_000_000
        let sampled = now()
        if sampled < deadline { usleep(useconds_t((deadline - sampled) / 1_000)) }
        guard ownsProfile(), processStart(pid) == created else { fail("内存采样前目标已变更。") }
        metrics["memory_after_3s"] = memory(pid, after.web, rs)
        report(metrics)
        exit(0)
    }
}
var lastScene = Scene()
var previousScanStart: UInt64?
while now() - start < 20_000_000_000 && processStart(pid) == created {
    let scanStart = now()
    let scene = scan(pid, checkWindow: mode == "cold" && metrics["first_window_ms"] == nil)
    let seen = now()
    if let sidebar = scene.sidebar { sidebarScans.append(sidebar.record(scene, start: scanStart, end: seen)) }
    if let layer = scene.layer { metrics["window_layer"] = layer }
    for (key, stamp) in [("first_window", scene.windowAt), ("first_web", mode == "cold" ? scene.webAt : nil),
                         ("first_body", mode == "warm" ? scene.bodyAt : nil)] {
        if let stamp, metrics[key + "_ms"] == nil {
            metrics[key + "_ms"] = Double(stamp - start) / 1e6
            metrics[key + "_probe_interval_ms"] = Double(stamp - (last ?? start)) / 1e6
            if key == "first_body" { metrics["first_body_previous_scan_ns"] = previousScanStart }
        }
    }
    if scene.reached {
        let alreadyReady = mode == "cold" && last == nil
        guard !alreadyReady || (rs && prearmed) else { fail("首次观察已就绪，不能作为冷启动样本。") }
        if interaction {
            metrics["seen_ns"] = seen
        } else if mode != "idle" {
            metrics[alreadyReady ? "latency_upper_bound_ms" : "latency_ms"] = Double(seen - start) / 1e6
        }
        metrics["last_probe_interval_ms"] = Double(seen - (last ?? start)) / 1e6
        if mode == "warm" || interaction { metrics["previous_scan_ns"] = previousScanStart }
        metrics["frontmost_at_ready"] = read(AXUIElementCreateApplication(pid), kAXFrontmostAttribute) as? Bool
        if mode == "topics" || mode == "assistants" {
            guard ownsProfile(), processStart(pid) == created else { fail("交互期间目标已变化。") }
            if traceSidebar { metrics["scans"] = sidebarScans }
            report(metrics)
            exit(0)
        }
        sleep(3)
        guard ownsProfile(), processStart(pid) == created else { fail("采样前目标已变化。") }
        metrics["memory_after_3s"] = memory(pid, scene.web, rs)
        if mode == "idle" || mode == "long" || mode == "short" {
            for second in 4...5 {
                usleep(useconds_t(max(0, (Int64(seen) + Int64(second) * 1_000_000_000 - Int64(now())) / 1_000)))
                guard ownsProfile(), processStart(pid) == created else { fail("连续采样期间目标已变化。") }
                metrics["memory_after_\(second)s"] = memory(pid, scene.web, rs)
            }
            guard scan(pid).reached else { fail("连续采样期间页面已变化。") }
        }
        report(metrics)
        exit(0)
    }
    lastScene = scene
    previousScanStart = scanStart
    last = seen
    usleep(10_000)
}
fail("未达到测量终点。最后一次检查，网页=\(!lastScene.web.isEmpty)，输入框=\(lastScene.input)，发送按钮=\(lastScene.send)，正文=\(lastScene.bodyAt != nil)，末行=\(lastScene.done)。")
