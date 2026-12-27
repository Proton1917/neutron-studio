import AppKit

let usage = """
rs-launch check         仅验证发布包和隔离资料目录
rs-launch run           请求后台启动，标准输出仅写应用 PID，随目标退出
rs-launch run --hidden  请求隐藏启动，不用于窗口截图
"""

func log(_ message: String) {
    FileHandle.standardError.write(Data((message + "\n").utf8))
}

func fail(_ message: String) -> Never {
    log(message)
    exit(1)
}

let args = Array(CommandLine.arguments.dropFirst())
if args == ["--help"] { print(usage); exit(0) }
guard args == ["run"] || args == ["run", "--hidden"] || args == ["check"] else { fail(usage) }
let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appendingPathComponent("../../..").resolvingSymlinksInPath().path
let id = "com.proton1917.neutronstudio.rs"
let path = root + "/rs/target/release/bundle/macos/Neutron Studio RS.app"
let bundle = URL(fileURLWithPath: path, isDirectory: true)
let executable = path + "/Contents/MacOS/neutron-studio-rs"
let manager = FileManager.default
guard let profile = ProcessInfo.processInfo.environment["NEUTRON_RS_DATA_DIR"],
      profile.hasPrefix(root + "/.context/"),
      URL(fileURLWithPath: profile).resolvingSymlinksInPath().path == profile,
      (try? manager.attributesOfItem(atPath: profile)[.type]) as? FileAttributeType == .typeDirectory
else { fail("NEUTRON_RS_DATA_DIR 必须是本工作树 .context 内预建的独立测试目录。") }
guard bundle.resolvingSymlinksInPath().path == path, let app = Bundle(url: bundle),
      app.bundleIdentifier == id, app.executableURL?.resolvingSymlinksInPath().path == executable,
      manager.isExecutableFile(atPath: executable)
else { fail("无法确认本工作树中的 Neutron Studio RS 发布包。") }

let database = profile + "/neutron.sqlite3"
let lock = database + ".lock"
for file in [database, lock, database + "-shm", database + "-wal", database + "-journal"] {
    var info = stat()
    if lstat(file, &info) == 0 {
        guard info.st_mode & S_IFMT == S_IFREG, info.st_nlink == 1
        else { fail("隔离资料库及锁必须是独立的普通文件。") }
    } else if errno != ENOENT {
        fail("无法核对隔离资料库及锁。")
    }
}

let home = profile + "/home", temporary = profile + "/tmp"
for directory in [home, temporary] {
    if (try? manager.attributesOfItem(atPath: directory)) != nil {
        guard (try? manager.attributesOfItem(atPath: directory)[.type]) as? FileAttributeType == .typeDirectory
        else { fail("隔离目录下的 home 或 tmp 不是独立目录。") }
    } else if args != ["check"] {
        try manager.createDirectory(atPath: directory, withIntermediateDirectories: false,
                                    attributes: [.posixPermissions: 0o700])
    }
}
// sandbox_check 没有公开的 SDK 声明。只有明确报告自身不受沙箱限制时才使用 Launch Services。
func sandboxState() -> CInt? {
    typealias Check = @convention(c) (pid_t, UnsafePointer<CChar>?, CInt) -> CInt
    guard let handle = dlopen(nil, RTLD_LAZY) else { return nil }
    defer { dlclose(handle) }
    guard let symbol = dlsym(handle, "sandbox_check") else { return nil }
    let check = unsafeBitCast(symbol, to: Check.self)
    errno = 0
    let result = check(getpid(), nil, 0)
    return errno == 0 && (result == 0 || result == 1) ? result : nil
}

let sandbox = sandboxState()
let useWorkspace = sandbox == 0
log("rs-launch mode=\(useWorkspace ? "workspace" : "direct") sandbox=\(sandbox.map(String.init) ?? "unknown")")
if args == ["check"] { print("已确认发布包路径及隔离目录，未启动应用。"); exit(0) }

let lease = open(profile, O_RDONLY | O_DIRECTORY | O_NOFOLLOW)
guard lease >= 0, flock(lease, LOCK_EX | LOCK_NB) == 0 else { fail("该隔离资料目录已在使用或无法锁定。") }
let environment = [
    "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
    "HOME": home, "CFFIXED_USER_HOME": home,
    "TMPDIR": temporary, "TMP": temporary, "TEMP": temporary,
    "NEUTRON_RS_DATA_DIR": profile, "NEUTRON_RS_BACKGROUND": "1"
]

func openLock() -> Int32? {
    let fd = open(lock, O_RDONLY | O_NOFOLLOW | O_NONBLOCK)
    guard fd >= 0 else { return nil }
    var info = stat()
    guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_nlink == 1 else {
        close(fd)
        return nil
    }
    return fd
}

func lockReleased() -> Bool {
    guard let fd = openLock() else { return false }
    defer { close(fd) }
    // Launch Services 的退出通知可能比内核释放文件锁稍早。
    let limit = ProcessInfo.processInfo.systemUptime + 1
    while flock(fd, LOCK_SH | LOCK_NB) != 0 {
        guard errno == EWOULDBLOCK, ProcessInfo.processInfo.systemUptime < limit else { return false }
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.025))
    }
    return true
}

func holdsLock(_ pid: pid_t) -> Bool {
    guard let fd = openLock() else { return false }
    defer { close(fd) }
    guard flock(fd, LOCK_SH | LOCK_NB) == -1, errno == EWOULDBLOCK else { return false }
    let probe = Process()
    probe.executableURL = URL(fileURLWithPath: "/usr/sbin/lsof")
    probe.arguments = ["-nP", "-a", "-t", "-p", String(pid), "--", lock]
    probe.standardOutput = FileHandle.nullDevice
    guard (try? probe.run()) != nil else { return false }
    let limit = ProcessInfo.processInfo.systemUptime + 2
    while probe.isRunning && ProcessInfo.processInfo.systemUptime < limit {
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.025))
    }
    if probe.isRunning { probe.terminate(); return false }
    return probe.terminationStatus == 0
}

// 内核核对进程代次，避免等待退出期间 PID 被其他程序复用。
func processIdentity(_ pid: pid_t) -> audit_token_t? {
    var name = mach_port_name_t()
    guard task_name_for_pid(mach_task_self_, pid, &name) == KERN_SUCCESS else { return nil }
    defer { mach_port_deallocate(mach_task_self_, name) }
    var token = audit_token_t()
    let capacity = MemoryLayout<audit_token_t>.size / MemoryLayout<integer_t>.size
    var count = mach_msg_type_number_t(capacity)
    let result = withUnsafeMutablePointer(to: &token) {
        $0.withMemoryRebound(to: integer_t.self, capacity: capacity) {
            task_info(name, task_flavor_t(TASK_AUDIT_TOKEN), $0, &count)
        }
    }
    return result == KERN_SUCCESS && count == capacity ? token : nil
}

func matchesBundle(_ app: NSRunningApplication) -> Bool {
    app.processIdentifier > 1 && app.bundleIdentifier == id &&
    app.bundleURL?.resolvingSymlinksInPath().path == path &&
    app.executableURL?.resolvingSymlinksInPath().path == executable
}

let child = useWorkspace ? nil : Process()
var instance: NSRunningApplication?
var activation: NSKeyValueObservation?
var activated = false
var stopping = false

func running() -> Bool {
    child?.isRunning ?? (instance?.isTerminated == false)
}

func requestExit() {
    stopping = true
}

func observe(_ app: NSRunningApplication) {
    instance = app
    activation = app.observe(\.isActive, options: [.initial, .new]) { target, change in
        let active = change.newValue ?? target.isActive
        activated = activated || active
        log("rs-launch pid=\(target.processIdentifier) active=\(active) hidden=\(target.isHidden) uptime_ns=\(clock_gettime_nsec_np(CLOCK_UPTIME_RAW))")
        if active { DispatchQueue.main.async { requestExit() } }
    }
}

let signals = [SIGTERM, SIGINT].map { number in
    signal(number, SIG_IGN)
    let source = DispatchSource.makeSignalSource(signal: number, queue: .main)
    source.setEventHandler(handler: requestExit)
    source.resume()
    return source
}

let deadline = ProcessInfo.processInfo.systemUptime + 10
if let child {
    child.executableURL = URL(fileURLWithPath: executable)
    child.currentDirectoryURL = URL(fileURLWithPath: profile, isDirectory: true)
    child.standardInput = FileHandle.nullDevice
    child.standardOutput = FileHandle.nullDevice
    child.standardError = FileHandle.nullDevice
    child.environment = environment
    do { try child.run() }
    catch { fail("无法直接启动签名应用，系统错误码 \((error as NSError).code)。") }
} else {
    let config = NSWorkspace.OpenConfiguration()
    config.createsNewApplicationInstance = true
    config.activates = false
    config.hides = args.contains("--hidden")
    config.promptsUserIfNeeded = false
    config.addsToRecentItems = false
    config.environment = environment
    NSWorkspace.shared.openApplication(at: bundle, configuration: config) { launched, error in
        DispatchQueue.main.async {
            guard let launched, matchesBundle(launched)
            else { fail("系统启动失败或目标不符，错误码 \((error as NSError?)?.code ?? 0)。") }
            observe(launched)
        }
    }
    // 请求发出后无法取消。即使收到退出信号，也等系统返回本次实例再请求它退出。
    while instance == nil { RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.025)) }
}

guard let pid = child?.processIdentifier ?? instance?.processIdentifier else { fail("无法获取应用 PID。") }
var identity: audit_token_t?
var ready = false
var hideRequested = false
while running() && !stopping && !activated && ProcessInfo.processInfo.systemUptime < deadline {
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.025))
    guard running(), let app = instance ?? NSRunningApplication(processIdentifier: pid) else { continue }
    if instance == nil { observe(app) }
    guard app.processIdentifier == pid, matchesBundle(app), app.activationPolicy == .accessory,
          !app.isActive, !app.isTerminated else { continue }
    if args.contains("--hidden") && !app.isHidden {
        if !hideRequested { hideRequested = app.hide() }
        continue
    }
    let token = processIdentity(pid)
    guard holdsLock(pid), running(), !activated, !stopping else { continue }
    identity = token
    signal(SIGPIPE, SIG_IGN)
    do {
        log("rs-launch pid=\(pid) profile_lock=true accessory=true hidden=\(app.isHidden) signal_identity=\(identity != nil)")
        try FileHandle.standardOutput.write(contentsOf: Data("\(pid)\n".utf8))
        ready = true
    } catch { log("无法向验收进程返回 PID。") }
    break
}
if !ready {
    log("未确认指定资料库锁和未激活的后台实例，停止验收。")
    requestExit()
}

func originalInstance(_ app: NSRunningApplication) -> Bool {
    app.processIdentifier == pid && matchesBundle(app) && !app.isTerminated &&
    app == NSRunningApplication(processIdentifier: pid)
}

func signalIsolatedInstance() {
    guard ready, var token = identity, let app = instance, holdsLock(pid),
          originalInstance(app), running(), !activated, !app.isActive, app.activationPolicy == .accessory else {
        log("rs-launch pid=\(pid) SIGTERM=refused 未确认原后台实例及隔离资料锁。")
        return
    }
    let sent = proc_signal_with_audittoken(&token, SIGTERM) == 0
    log("rs-launch pid=\(pid) SIGTERM=\(sent ? "sent" : "failed errno=\(errno)")")
}

var quitStarted: TimeInterval?
var timedOut = false
while running() {
    let now = ProcessInfo.processInfo.systemUptime
    if let start = quitStarted {
        if now - start >= 12 {
            log("rs-launch pid=\(pid) terminated=unconfirmed observed_active=\(activated)")
            exit(activated ? 2 : 1)
        }
        if now - start >= 6 && !timedOut {
            timedOut = true
            log("rs-launch pid=\(pid) quit=timeout 保留隔离资料。")
            signalIsolatedInstance()
        }
    } else if stopping {
        quitStarted = now
        log("rs-launch pid=\(pid) quit=requested")
        if !ready, let child {
            // A rejected direct launch still belongs to this Process. It has not been handed to the driver.
            if child.isRunning { child.terminate() }
        } else if let app = instance, originalInstance(app) {
            // AppKit 发送请求时可能等待，主循环须继续处理激活通知与退出期限。
            DispatchQueue.global().async {
                let sent = app.terminate()
                log("rs-launch pid=\(pid) quit_sent=\(sent)")
            }
        }
    }
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))
}
if ready && !lockReleased() {
    log("rs-launch pid=\(pid) terminated=unconfirmed 未确认隔离资料锁已释放。")
    exit(activated ? 2 : 1)
}
let status = child?.terminationStatus
log("rs-launch pid=\(pid) terminated=true observed_active=\(activated) status=\(status.map(String.init) ?? "unavailable")")
exit(activated ? 2 : ready && !timedOut && (status == nil || status == 0) ? 0 : 1)
