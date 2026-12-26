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

struct Scene {
    var input = false, send = false, done = false
    var windowAt: UInt64?, webAt: UInt64?, bodyAt: UInt64?
    var layer: Int?
    var web = Set<pid_t>()

    mutating func inspect(_ node: AXUIElement, inWeb: Bool = false) {
        let keys = [kAXRoleAttribute, kAXChildrenAttribute, kAXEnabledAttribute, kAXSubroleAttribute,
                    kAXTitleAttribute, kAXDescriptionAttribute]
        var data: CFArray?
        guard AXUIElementCopyMultipleAttributeValues(node, keys as CFArray, [], &data) == .success,
              let values = data as? [AnyObject], values.count == keys.count,
              let role = values[0] as? String, role != kAXSheetRole,
              values[3] as? String != kAXSecureTextFieldSubrole else { return }
        let inside = inWeb || role == "AXWebArea"
        if role == "AXWebArea" {
            if webAt == nil { webAt = now() }
            var owner: pid_t = 0
            if AXUIElementGetPid(node, &owner) == .success { web.insert(owner) }
        }
        if inside && role == kAXTextAreaRole && values[2] as? Bool != false { input = true }
        if inside && role == kAXButtonRole && values[4...5].contains(where: { $0 as? String == "发送" }) {
            send = true
        }
        if inside && role == kAXStaticTextRole, let text = read(node, kAXValueAttribute) as? String {
            if bodyAt == nil && text.contains("【本机回放】") { bodyAt = now() }
            if text.contains("RS235DONE") { done = true }
        }
        for child in values[1] as? [AXUIElement] ?? [] { inspect(child, inWeb: inside) }
    }
}

func read(_ node: AXUIElement, _ key: String) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyAttributeValue(node, key as CFString, &value) == .success ? value : nil
}

@_silgen_name("_AXUIElementGetWindow")
func windowID(_ element: AXUIElement, _ result: UnsafeMutablePointer<CGWindowID>) -> AXError

func scan(_ pid: pid_t, checkWindow: Bool = false) -> Scene {
    var scene = Scene(), owner: pid_t = 0
    let application = AXUIElementCreateApplication(pid)
    let window: AXUIElement
    if let value = read(application, kAXMainWindowAttribute), CFGetTypeID(value) == AXUIElementGetTypeID() {
        window = value as! AXUIElement
    } else if let windows = read(application, kAXWindowsAttribute) as? [AXUIElement], windows.count == 1,
              read(windows[0], kAXSubroleAttribute) as? String == kAXStandardWindowSubrole {
        window = windows[0]
    } else { return scene }
    guard AXUIElementGetPid(window, &owner) == .success, owner == pid else { return scene }
    var id = CGWindowID(0)
    if checkWindow, windowID(window, &id) == .success, id != 0,
       let rows = CGWindowListCopyWindowInfo(.optionIncludingWindow, id) as? [[String: Any]],
       let row = rows.first, row[kCGWindowOwnerPID as String] as? pid_t == pid,
       row[kCGWindowIsOnscreen as String] as? Bool == true, let layer = row[kCGWindowLayer as String] as? Int,
       layer == 0 || (rs && layer == -1) {
        scene.layer = layer
        scene.windowAt = now()
    }
    scene.inspect(window)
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
        return ["pid": p, "role": row.name, "rss_kib": row.rss]
    }
    let required = rs ? ["WebKit.WebContent", "WebKit.GPU", "WebKit.Networking"] : ["Helper (Renderer)"]
    let missing = required.filter { role in !members.contains { rows[$0]?.name.contains(role) == true } }
    let total = members.reduce(0) { $0 + (rows[$1]?.rss ?? 0) }
    var result: [String: Any] = ["processes": parts, "renderer_found": !missing.contains(required[0]),
                                 "missing_roles": missing, "observed_rss_kib": total]
    if missing.isEmpty && rows[pid] != nil { result["rss_kib"] = total }
    return result
}

func report(_ fields: [String: Any]) {
    let data = try! JSONSerialization.data(withJSONObject: fields, options: [.sortedKeys])
    print(String(decoding: data, as: UTF8.self))
}

let usage = "probe rs|2.3.5 size  或  probe rs|2.3.5 cold|warm PID 隔离目录（冷启动可用 - 从标准输入读取 PID）"
let args = Array(CommandLine.arguments.dropFirst())
if args == ["--help"] { print(usage); exit(0) }
guard args.count >= 2, ["rs", "2.3.5"].contains(args[0]) else { fail(usage) }
let rs = args[0] == "rs", mode = args[1]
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
guard args.count == 4, ["cold", "warm"].contains(mode) else { fail(usage) }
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
if mode == "warm" {
    let before = scan(pid)
    guard before.input, before.send, !before.done, before.bodyAt == nil else { fail("请在新话题的输入框中准备测试题。") }
    let armed = now()
    FileHandle.standardError.write(Data("观察已就绪，可向本机回放服务发送题目。\n".utf8))
    guard let times = readLine()?.split(separator: " "), times.count == 2,
          let received = UInt64(times[0]), let sent = UInt64(times[1]),
          received >= armed, sent >= received, sent <= now() else { fail("本次回放时间无效。") }
    start = received
    metrics["received_ns"] = received
    metrics["server_ms"] = Double(sent - received) / 1e6
}
var lastScene = Scene()
while now() - start < 20_000_000_000 && processStart(pid) == created {
    let scene = scan(pid, checkWindow: mode == "cold" && metrics["first_window_ms"] == nil)
    let seen = now()
    if let layer = scene.layer { metrics["window_layer"] = layer }
    for (key, stamp) in [("first_window", scene.windowAt), ("first_web", mode == "cold" ? scene.webAt : nil),
                         ("first_body", mode == "warm" ? scene.bodyAt : nil)] {
        if let stamp, metrics[key + "_ms"] == nil {
            metrics[key + "_ms"] = Double(stamp - start) / 1e6
            metrics[key + "_probe_interval_ms"] = Double(stamp - (last ?? start)) / 1e6
        }
    }
    if scene.input && scene.send && !scene.web.isEmpty && (mode == "cold" || scene.done) {
        let alreadyReady = mode == "cold" && last == nil
        guard !alreadyReady || (rs && prearmed) else { fail("首次观察已就绪，不能作为冷启动样本。") }
        metrics[alreadyReady ? "latency_upper_bound_ms" : "latency_ms"] = Double(seen - start) / 1e6
        metrics["last_probe_interval_ms"] = Double(seen - (last ?? start)) / 1e6
        metrics["frontmost_at_ready"] = read(AXUIElementCreateApplication(pid), kAXFrontmostAttribute) as? Bool
        sleep(3)
        guard ownsProfile(), processStart(pid) == created else { fail("采样前目标已变化。") }
        metrics["memory_after_3s"] = memory(pid, scene.web, rs)
        report(metrics)
        exit(0)
    }
    lastScene = scene
    last = seen
    usleep(10_000)
}
fail("未达到测量终点。最后一次检查，网页=\(!lastScene.web.isEmpty)，输入框=\(lastScene.input)，发送按钮=\(lastScene.send)，正文=\(lastScene.bodyAt != nil)，末行=\(lastScene.done)。")
