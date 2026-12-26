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
if args == ["check"] { print("已确认发布包路径及隔离目录，未启动应用。"); exit(0) }

let lease = open(profile, O_RDONLY | O_DIRECTORY | O_NOFOLLOW)
guard lease >= 0, flock(lease, LOCK_EX | LOCK_NB) == 0 else { fail("该隔离资料目录已在使用或无法锁定。") }
let config = NSWorkspace.OpenConfiguration()
config.createsNewApplicationInstance = true
config.activates = false
config.hides = args.contains("--hidden")
config.promptsUserIfNeeded = false
config.addsToRecentItems = false
config.environment = [
    "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
    "HOME": home, "CFFIXED_USER_HOME": home,
    "TMPDIR": temporary, "TMP": temporary, "TEMP": temporary,
    "NEUTRON_RS_DATA_DIR": profile, "NEUTRON_RS_BACKGROUND": "1"
]

// Launch Services 启动的应用不是驱动的子进程。只观察本次返回的实例，不订阅其他应用的通知。
var instance: NSRunningApplication?
var activation: NSKeyValueObservation?
var termination: NSKeyValueObservation?
var activated = false
var stopping = false
func requestExit() {
    stopping = true
    if let instance, !instance.isTerminated { _ = instance.terminate() }
}
let signals = [SIGTERM, SIGINT].map { number in
    signal(number, SIG_IGN)
    let source = DispatchSource.makeSignalSource(signal: number, queue: .main)
    source.setEventHandler(handler: requestExit)
    source.resume()
    return source
}

NSWorkspace.shared.openApplication(at: bundle, configuration: config) { launched, error in
    DispatchQueue.main.async {
        guard let launched, launched.bundleIdentifier == id,
              launched.bundleURL?.resolvingSymlinksInPath().path == path,
              launched.executableURL?.resolvingSymlinksInPath().path == executable,
              launched.processIdentifier > 0
        else { fail("启动失败或目标不符，系统错误码 \((error as NSError?)?.code ?? 0)。") }
        instance = launched
        let pid = launched.processIdentifier
        FileHandle.standardOutput.write(Data("\(pid)\n".utf8))
        activation = launched.observe(\.isActive, options: [.initial, .new]) { target, change in
            let active = change.newValue ?? target.isActive
            activated = activated || active
            log("rs-launch pid=\(pid) active=\(active) hidden=\(target.isHidden) uptime_ns=\(clock_gettime_nsec_np(CLOCK_UPTIME_RAW))")
        }
        termination = launched.observe(\.isTerminated, options: [.initial, .new]) { target, _ in
            if target.isTerminated {
                log("rs-launch pid=\(pid) terminated=true observed_active=\(activated)")
                exit(activated ? 2 : 0)
            }
        }
        if stopping { requestExit() }
    }
}
RunLoop.main.run()
