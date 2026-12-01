// The Parley app: two jobs in one small program, AppKit and AVFoundation only.
//
// 1. What a click on the control strip reaches. A terminal passes a mouse click on to Claude
//    Code only in its fullscreen layout. But any terminal opens a link, and the strip's
//    labels are links: `parley://switch/<session>/<what>` (command-click in iTerm2). macOS
//    hands such a link to this app, which hands it to `parley url`; that command accepts only
//    `parley://switch/<session>/<what>` and then does exactly what a spoken "Claude, mute"
//    does (the same command is the link handler on Linux). Started for a link, the app has
//    no window, no Dock icon and no menu, never takes the keyboard from the terminal, and
//    leaves when nobody has clicked for ten minutes.
//
// 2. The bridge, with `--bridge`: started at login by a LaunchAgent that `parley login on`
//    writes (engine/src/login.rs). It runs `parley standby always` as its child and starts it
//    again when it ends, with a pause that grows (Bridge.swift), unless the standby said it is
//    not wanted (exit 3). Because the app runs it, macOS asks once whether Parley may use the
//    microphone, for Parley itself and not for a terminal. A microphone in the menu bar says
//    what it is doing; its menu has Stop listening, Start at login and Quit. It also takes
//    the strip's links, as above.

import AppKit
import AVFoundation

final class Delegate: NSObject, NSApplicationDelegate {
    var last = Date()
    let bridge = CommandLine.arguments.contains("--bridge")
    let home = FileManager.default.homeDirectoryForCurrentUser.path
    lazy var parley: String? = parleyPath(home: home, executable: { FileManager.default.isExecutableFile(atPath: $0) })

    // The bridge's state.
    var item: NSStatusItem?
    var child: Process?
    var startedAt = Date()
    var backoff = Backoff()
    var stoppedByUser = false
    var notWanted = false
    var micDenied = false
    /// The standby said another one at login listens already: tried again after a pause.
    var another = false
    var stateDir: String?
    var signals: [DispatchSourceSignal] = []
    var lastShown: Shown?
    var lastAtLogin = false

    func applicationWillFinishLaunching(_ note: Notification) {
        NSAppleEventManager.shared().setEventHandler(self, andSelector: #selector(open(_:reply:)), forEventClass: AEEventClass(kInternetEventClass), andEventID: AEEventID(kAEGetURL))
        if bridge { return }
        Timer.scheduledTimer(withTimeInterval: 30, repeats: true) { _ in
            if Date().timeIntervalSince(self.last) > 600 { NSApp.terminate(nil) }
        }
    }

    func applicationDidFinishLaunching(_ note: Notification) {
        guard bridge else { return }
        stateDir = run(["where", "state"])?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let dir = stateDir {
            try? String(ProcessInfo.processInfo.processIdentifier).write(toFile: "\(dir)/bridge.pid", atomically: true, encoding: .utf8)
        }
        // launchctl bootout and logging out send SIGTERM: the standby ends with the app.
        for sig in [SIGTERM, SIGINT] {
            signal(sig, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: sig, queue: .main)
            source.setEventHandler { NSApp.terminate(nil) }
            source.resume()
            signals.append(source)
        }
        item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        refresh()
        Timer.scheduledTimer(withTimeInterval: 1.5, repeats: true) { _ in self.refresh() }
        // Started at login (or by `parley login on`): a `parley off` from before no longer holds.
        clearOff()
        askForMicrophoneThenStart()
    }

    func applicationWillTerminate(_ note: Notification) {
        child?.terminate()
        child?.waitUntilExit()
        if let dir = stateDir { try? FileManager.default.removeItem(atPath: "\(dir)/bridge.pid") }
    }

    /// A `parley://` link, handed as it is to `parley url` (engine/src/doctor.rs, `link`).
    @objc func open(_ event: NSAppleEventDescriptor, reply: NSAppleEventDescriptor) {
        last = Date()
        if NSApp.isActive { NSApp.hide(nil) } // should macOS have brought it forward all the same, hand the focus back
        guard let text = event.paramDescriptor(forKeyword: keyDirectObject)?.stringValue, text.hasPrefix("parley://"), let exe = parley else { return }
        let task = Process()
        task.executableURL = URL(fileURLWithPath: exe)
        task.arguments = ["url", text]
        try? task.run()
    }

    // ───────────────────────── the bridge ─────────────────────────

    /// Run `parley` with `args` and return what it printed.
    func run(_ args: [String]) -> String? {
        guard let exe = parley else { return nil }
        let task = Process()
        let pipe = Pipe()
        task.executableURL = URL(fileURLWithPath: exe)
        task.arguments = args
        task.standardOutput = pipe
        task.standardError = FileHandle.nullDevice
        guard (try? task.run()) != nil else { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        task.waitUntilExit()
        return String(data: data, encoding: .utf8)
    }

    /// macOS asks once whether Parley may use the microphone; the standby starts after a yes.
    func askForMicrophoneThenStart() {
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized:
            start()
        case .notDetermined:
            AVCaptureDevice.requestAccess(for: .audio) { granted in
                DispatchQueue.main.async {
                    self.micDenied = !granted
                    if granted { self.start() }
                    self.refresh()
                }
            }
        default:
            micDenied = true
            refresh()
        }
    }

    func start() {
        guard child == nil, !stoppedByUser, !micDenied, let exe = parley else {
            if parley == nil { notWanted = true }
            return
        }
        notWanted = false
        let task = Process()
        task.executableURL = URL(fileURLWithPath: exe)
        task.arguments = ["standby", "always"]
        task.standardInput = FileHandle.nullDevice
        task.standardOutput = FileHandle.nullDevice
        task.standardError = FileHandle.nullDevice
        task.terminationHandler = { done in
            DispatchQueue.main.async { self.ended(done.terminationStatus) }
        }
        startedAt = Date()
        if (try? task.run()) != nil { child = task }
        refresh()
    }

    /// The standby ended: started again after a pause, unless it is not wanted or was stopped.
    /// One that found another standby listening is tried again the same way, and the menu
    /// says so. A `parley off` given during the pause holds: the standby ends at once (3).
    func ended(_ code: Int32) {
        child = nil
        let next = afterExit(code: code, stoppedByUser: stoppedByUser)
        if code == notWantedCode { notWanted = true }
        another = next == .retry
        if next != .stay && !notWanted {
            let wait = backoff.next(ranFor: Date().timeIntervalSince(startedAt))
            DispatchQueue.main.asyncAfter(deadline: .now() + wait) { self.start() }
        }
        refresh()
    }

    /// A start the user asked for: an earlier `parley off` (engine/src/standby.rs, OFF) goes.
    func clearOff() {
        if let dir = stateDir { try? FileManager.default.removeItem(atPath: "\(dir)/standby.off") }
    }

    func refresh() {
        guard let item else { return }
        let word = stateDir.flatMap { try? String(contentsOfFile: "\($0)/standby.state", encoding: .utf8) }
        let now = shown(word: word, running: child != nil, stoppedByUser: stoppedByUser, notWanted: notWanted, micDenied: micDenied, another: another)
        let atLogin = FileManager.default.fileExists(atPath: "\(home)/Library/LaunchAgents/dev.parley.bridge.plist")
        // Built again only when something changed: a menu that is open stays as it is.
        guard now != lastShown || atLogin != lastAtLogin else { return }
        (lastShown, lastAtLogin) = (now, atLogin)
        item.button?.image = NSImage(systemSymbolName: symbol(now), accessibilityDescription: "Parley: \(title(now))")
        item.button?.image?.isTemplate = true
        item.button?.toolTip = "Parley: \(title(now))"
        let menu = NSMenu()
        let status = NSMenuItem(title: title(now), action: nil, keyEquivalent: "")
        status.isEnabled = false
        menu.addItem(status)
        menu.addItem(.separator())
        if now == .micDenied {
            menu.addItem(NSMenuItem(title: "Open microphone settings", action: #selector(openPrivacy), keyEquivalent: ""))
        } else if listens(now) {
            menu.addItem(NSMenuItem(title: "Stop listening", action: #selector(stopListening), keyEquivalent: ""))
        } else {
            menu.addItem(NSMenuItem(title: "Start listening", action: #selector(startListening), keyEquivalent: ""))
        }
        let login = NSMenuItem(title: "Start at login", action: #selector(toggleLogin), keyEquivalent: "")
        login.state = atLogin ? .on : .off
        menu.addItem(login)
        menu.addItem(.separator())
        menu.addItem(NSMenuItem(title: "Quit", action: #selector(quit), keyEquivalent: ""))
        for entry in menu.items where entry.action != nil { entry.target = self }
        item.menu = menu
    }

    @objc func stopListening() {
        stoppedByUser = true
        child?.terminate()
        refresh()
    }

    @objc func startListening() {
        stoppedByUser = false
        notWanted = false
        another = false
        backoff = Backoff()
        clearOff()
        start()
    }

    /// `parley login on|off`, away from the main thread: `parley login off` stops this app
    /// through launchd, which needs the main thread free to end it. The menu is updated back
    /// on the main thread when it is done.
    @objc func toggleLogin(_ sender: NSMenuItem) {
        let args = ["login", sender.state == .on ? "off" : "on"]
        _ = parley // resolved here, not on the other thread
        DispatchQueue.global(qos: .userInitiated).async {
            _ = self.run(args)
            DispatchQueue.main.async { self.refresh() }
        }
    }

    @objc func openPrivacy() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone") {
            NSWorkspace.shared.open(url)
        }
    }

    /// Quit: the standby stops with the app, and launchd leaves both alone until the next login.
    @objc func quit() {
        stoppedByUser = true
        NSApp.terminate(nil)
    }
}

@main
enum App {
    static func main() {
        let app = NSApplication.shared
        let delegate = Delegate()
        app.delegate = delegate
        // For a link: never in front, so that a click leaves the keyboard with the terminal.
        // As the bridge: a menu bar item, still with no Dock icon.
        app.setActivationPolicy(delegate.bridge ? .accessory : .prohibited)
        app.run()
    }
}
