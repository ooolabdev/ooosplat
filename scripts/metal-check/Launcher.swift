import AppKit
import Foundation

// Both Finder and the offline CI check start the same driver, in place.
// Never use the current directory, modify the app, or load installed code.
private let contents = Bundle.main.bundleURL.appendingPathComponent("Contents", isDirectory: true)
private let steps: [String: String] = [
    "inventory": "正在识别 Apple 芯片",
    "resources": "正在校验模型和运行库",
    "sample": "正在准备内置样图",
    "probe": "正在检查 Metal 推理环境",
    "cpu": "正在计算 CPU 参考结果",
    "gpu": "正在运行 MoGe-2 GPU 推理",
    "parity": "正在比对深度和法线",
    "geometry": "正在核对小场景几何结果",
    "geometryBenchmark": "正在核对 65,536 个点的几何结果",
]

private func run(_ output: URL, progress: (String) -> Void) -> Int32 {
    let env = ProcessInfo.processInfo.environment
    let home = env["HOME"] ?? NSHomeDirectory()
    let task = Process()
    task.executableURL = contents.appendingPathComponent("Helpers/metal_check")
    task.arguments = [output.path]
    task.currentDirectoryURL = output.deletingLastPathComponent()
    task.environment = [
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": home,
        "OOOSPLAT_METAL_KIT_HOME": home, "TMPDIR": env["TMPDIR"] ?? NSTemporaryDirectory()
    ]
    let pipe = Pipe()
    task.standardError = pipe
    task.standardOutput = FileHandle.nullDevice
    task.standardInput = FileHandle.nullDevice
    do {
        try task.run()
    } catch { return 2 }
    // Drain while the driver is alive. Display only whitelisted stage names.
    var pending = Data()
    var geometry = false
    while true {
        let next = pipe.fileHandleForReading.availableData
        if next.isEmpty { break }
        pending.append(next)
        while let end = pending.firstIndex(of: 10) {
            let line = String(decoding: pending[..<end], as: UTF8.self)
            if let event = steps.first(where: { line == "Checking \($0.key)..." }) {
                if event.key.hasPrefix("geometry") { geometry = true }
                if !(geometry && event.key == "cpu") { progress(event.value) }
            }
            pending.removeSubrange(...end)
        }
        if pending.count > 4096 { pending.removeAll() }
    }
    task.waitUntilExit()
    guard task.terminationReason == .exit, [0, 1].contains(task.terminationStatus),
          let data = try? Data(contentsOf: output),
          let report = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
          report["schemaVersion"] as? Int == 2,
          report["status"] as? String == (task.terminationStatus == 0 ? "PASS" : "FAIL")
    else { return 2 }
    return task.terminationStatus
}

private func reportURL() throws -> URL {
    let manager = FileManager.default
    let support = try manager.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                  appropriateFor: nil, create: true)
    let parent = support.appendingPathComponent("OOOSplat Metal Check/Run-\(UUID().uuidString)")
    try manager.createDirectory(at: parent, withIntermediateDirectories: true,
                                attributes: [.posixPermissions: 0o700])
    return parent.appendingPathComponent("RESULT.json")
}

private final class Controller: NSObject, NSApplicationDelegate {
    private let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 478, height: 204),
                                  styleMask: [.titled, .closable, .miniaturizable],
                                  backing: .buffered, defer: false)
    private let label = NSTextField(labelWithString: "准备测试")
    private let detail = NSTextField(wrappingLabelWithString: "使用内置样图，不访问个人照片，不上传数据。")
    private let timerLabel = NSTextField(labelWithString: "00:00")
    private let bar = NSProgressIndicator()
    private let show = NSButton()
    private var result: URL?
    private var timer: Timer?

    func applicationDidFinishLaunching(_ notification: Notification) {
        window.title = "OOOSplat Metal Check  ·  2"
        window.isReleasedWhenClosed = false
        window.standardWindowButton(.closeButton)?.isEnabled = false
        let view = window.contentView!
        label.frame = NSRect(x: 26, y: 142, width: 352, height: 30)
        label.font = .systemFont(ofSize: 18, weight: .semibold)
        timerLabel.frame = NSRect(x: 377, y: 148, width: 74, height: 19)
        timerLabel.font = .monospacedDigitSystemFont(ofSize: 14, weight: .medium)
        timerLabel.alignment = .right
        timerLabel.textColor = .secondaryLabelColor
        bar.frame = NSRect(x: 28, y: 105, width: 422, height: 20)
        bar.isIndeterminate = true
        detail.frame = NSRect(x: 26, y: 50, width: 426, height: 48)
        detail.textColor = .secondaryLabelColor
        show.frame = NSRect(x: 261, y: 13, width: 198, height: 32)
        show.title = "在 Finder 中显示报告"
        show.bezelStyle = .rounded
        show.target = self
        show.action = #selector(reveal)
        show.isHidden = true
        for field: NSView in [label, timerLabel, bar, detail, show] { view.addSubview(field) }
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        bar.startAnimation(nil)
        let began = ProcessInfo.processInfo.systemUptime
        timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
            let t = Int(ProcessInfo.processInfo.systemUptime - began)
            self?.timerLabel.stringValue = String(format: "%02d:%02d", t / 60, t % 60)
        }
        guard let output = try? reportURL() else { finish(2, nil); return }
        DispatchQueue.global(qos: .userInitiated).async {
            let status = run(output) { stage in
                DispatchQueue.main.async { self.label.stringValue = stage }
            }
            DispatchQueue.main.async { self.finish(status, output) }
        }
    }

    private func finish(_ code: Int32, _ output: URL?) {
        timer?.invalidate()
        bar.stopAnimation(nil)
        bar.isHidden = true
        window.standardWindowButton(.closeButton)?.isEnabled = true
        if code == 2 {
            label.stringValue = "没有生成报告"
            detail.stringValue = "请确认已完整解压应用，并检查磁盘空间。"
            return
        }
        result = output
        label.stringValue = code == 0 ? "全部测试通过" : "测试结束，部分项目未通过"
        detail.stringValue = "报告已保存在本机。请将 Finder 中选中的 RESULT.json 发回，即使部分项目未通过也有助于诊断。"
        if code == 1, let output,
           FileManager.default.fileExists(atPath: contents.appendingPathComponent("Resources/REUSE_MODEL").path),
           let data = try? Data(contentsOf: output),
           let report = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           let inference = report["inference"] as? [String: Any],
           let resources = inference["resources"] as? [String: Any],
           resources["status"] as? String == "FAIL" {
            detail.stringValue = "精简版未能校验本机模型或运行库。请改用自带模型的完整版。这份报告已单独保存。"
        }
        show.isHidden = false
        reveal()
    }

    @objc private func reveal() {
        if let result { NSWorkspace.shared.activateFileViewerSelecting([result]) }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
}

if CommandLine.arguments.dropFirst().first == "--verify-kit" {
    guard CommandLine.arguments.count == 3, CommandLine.arguments[2].hasPrefix("/") else { exit(2) }
    exit(run(URL(fileURLWithPath: CommandLine.arguments[2])) { _ in })
}

let app = NSApplication.shared
private let controller = Controller()
app.setActivationPolicy(.regular)
app.delegate = controller
app.run()
