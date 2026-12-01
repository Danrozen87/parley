// What a click on the control strip reaches.
//
// A terminal passes a mouse click on to Claude Code only in its fullscreen layout. But any
// terminal opens a link, and the strip's labels are links: `parley://switch/<session>/<what>`
// (command-click in iTerm2). macOS hands such a link to this app, which has no window, no
// Dock icon and no menu, and never takes the keyboard from the terminal.
//
// It holds no state and checks nothing itself: it hands the link to `parley url`, which
// accepts only `parley://switch/<session>/<what>` and then does exactly what a spoken
// "Claude, mute" does (the same command is the link handler on Linux). It leaves again
// when nobody has clicked for ten minutes.

import AppKit

final class Delegate: NSObject, NSApplicationDelegate {
    var last = Date()

    func applicationWillFinishLaunching(_ note: Notification) {
        NSAppleEventManager.shared().setEventHandler(self, andSelector: #selector(open(_:reply:)), forEventClass: AEEventClass(kInternetEventClass), andEventID: AEEventID(kAEGetURL))
        Timer.scheduledTimer(withTimeInterval: 30, repeats: true) { _ in
            if Date().timeIntervalSince(self.last) > 600 { NSApp.terminate(nil) }
        }
    }

    /// A `parley://` link, handed as it is to `parley url` (engine/src/doctor.rs, `link`).
    @objc func open(_ event: NSAppleEventDescriptor, reply: NSAppleEventDescriptor) {
        last = Date()
        if NSApp.isActive { NSApp.hide(nil) } // should macOS have brought it forward all the same, hand the focus back
        guard let text = event.paramDescriptor(forKeyword: keyDirectObject)?.stringValue, text.hasPrefix("parley://") else { return }
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        let places = ["\(home)/.local/share/parley/plugin/bin/parley", "\(home)/.local/bin/parley", "/usr/local/bin/parley", "/opt/homebrew/bin/parley"]
        guard let exe = places.first(where: { FileManager.default.isExecutableFile(atPath: $0) }) else { return }
        let task = Process()
        task.executableURL = URL(fileURLWithPath: exe)
        task.arguments = ["url", text]
        try? task.run()
    }
}

let app = NSApplication.shared
let delegate = Delegate()
app.delegate = delegate
app.setActivationPolicy(.prohibited) // never in front: a click on a link must leave the keyboard with the terminal
app.run()
