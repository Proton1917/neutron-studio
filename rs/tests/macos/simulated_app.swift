// 仅与启动器一起编译。用进程内对象模拟 AppKit、子进程及内核信号调用。
import Foundation

let scenario = ProcessInfo.processInfo.environment["SCENARIO"]!
let simulatedPID = Int32.max
var lockFD: Int32 = -1
var finished = false
let instanceID = UUID()

func task_name_for_pid(_ selfPort: mach_port_t, _ requested: pid_t, _ result: inout mach_port_name_t) -> kern_return_t {
    precondition(requested == simulatedPID)
    return scenario == "unavailable" ? KERN_FAILURE : KERN_SUCCESS
}

@discardableResult
func mach_port_deallocate(_ task: mach_port_t, _ name: mach_port_t) -> kern_return_t { KERN_SUCCESS }

func task_info(_ name: mach_port_t, _ flavor: task_flavor_t, _ token: UnsafeMutablePointer<Int32>,
               _ count: inout mach_msg_type_number_t) -> kern_return_t {
    token[0] = 42
    return KERN_SUCCESS
}

func proc_signal_with_audittoken(_ token: inout audit_token_t, _ number: CInt) -> CInt {
    precondition(token.val.0 == 42 && number == SIGTERM)
    log("simulated SIGTERM")
    if scenario == "denied" { errno = EPERM; return -1 }
    if scenario != "ignored" { finish() }
    return 0
}

func finish() {
    if scenario == "lateUnlock" {
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { close(lockFD) }
    } else if scenario != "lockheld" {
        close(lockFD)
    }
    finished = true
}

func launch() {
    lockFD = open(lock, O_WRONLY | O_CREAT, 0o600)
    precondition(flock(lockFD, LOCK_EX | LOCK_NB) == 0)
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) {
        if scenario == "activated" { instance?.isActive = true }
        else { requestExit(); requestExit() }
    }
}

final class NSRunningApplication: NSObject, @unchecked Sendable {
    let processIdentifier = simulatedPID
    let bundleIdentifier: String? = id
    let bundleURL: URL? = bundle
    let executableURL: URL? = URL(fileURLWithPath: executable)
    var isTerminated: Bool { finished }
    @objc dynamic var isActive = scenario == "startupActivation"
    var isHidden = false
    enum Policy { case accessory, regular }
    var activationPolicy: Policy { scenario == "regular" && ready ? .regular : .accessory }
    let key: UUID
    init?(processIdentifier: pid_t) {
        precondition(processIdentifier == simulatedPID)
        key = scenario == "reused" && timedOut ? UUID() : instanceID
    }
    override func isEqual(_ other: Any?) -> Bool { key == (other as? NSRunningApplication)?.key }
    func hide() -> Bool { isHidden = true; return true }
    func terminate() -> Bool {
        log("simulated quit")
        if scenario == "blocked" { Thread.sleep(forTimeInterval: 30) }
        if ["normal", "lockheld", "lateUnlock"].contains(scenario) { DispatchQueue.main.async { finish() } }
        return scenario != "rejected"
    }
}

struct NSWorkspace {
    static let shared = NSWorkspace()
    class OpenConfiguration {
        var createsNewApplicationInstance = false, activates = true, hides = false, promptsUserIfNeeded = true
        var addsToRecentItems = true
        var environment: [String: String] = [:]
    }
    func openApplication(at: URL, configuration: OpenConfiguration,
                         completionHandler: (NSRunningApplication?, Error?) -> Void) {
        precondition(configuration.createsNewApplicationInstance && !configuration.activates)
        launch()
        completionHandler(NSRunningApplication(processIdentifier: simulatedPID), nil)
    }
}

final class Process {
    var executableURL: URL?, currentDirectoryURL: URL?, arguments: [String]?, environment: [String: String]?
    var standardInput: FileHandle?, standardOutput: FileHandle?, standardError: FileHandle?
    var processIdentifier = simulatedPID
    var isRunning: Bool { arguments == nil ? !finished : false }
    var terminationStatus: Int32 { scenario == "wronglock" && ready ? 1 : 0 }
    func run() throws {
        if let arguments {
            precondition(arguments == ["-nP", "-a", "-t", "-p", String(simulatedPID), "--", lock])
        } else {
            launch()
        }
    }
    func terminate() {
        precondition(scenario == "startupActivation" && !ready && isRunning && executableURL?.path == executable)
        log("simulated direct child exit")
        finish()
    }
}
