// The bridge's decisions, apart from AppKit so that they can be checked without a screen
// (BridgeCheck.swift, run by scripts/check.sh): what the menu bar says, how long to wait
// before the standby is started again, and where the parley binary is.

import Foundation

/// What the menu bar item shows.
enum Shown: Equatable {
    /// Listening for the name, on this computer only.
    case resting
    /// The name was heard: one request is being taken.
    case full
    /// A session's listener has the microphone.
    case parked
    /// No whisper-cli and model: the microphone stays closed.
    case needsLocal
    /// The microphone could not be opened.
    case noMicrophone
    /// macOS has not allowed Parley the microphone.
    case micDenied
    /// Another standby at login listens already (a second app, or one started by hand): this
    /// one tries again later.
    case another
    /// The standby is starting, or is about to be started again.
    case starting
    /// Stopped from the menu.
    case stopped
    /// Not wanted: `parley off`, `parley login off`, `at_login` or `standby` off, or no parley.
    case off
}

/// What to show, from what the standby wrote in `standby.state` and what the app knows.
func shown(word: String?, running: Bool, stoppedByUser: Bool, notWanted: Bool, micDenied: Bool, another: Bool = false) -> Shown {
    if micDenied { return .micDenied }
    if stoppedByUser { return .stopped }
    if notWanted { return .off }
    if !running { return another ? .another : .starting }
    switch word?.trimmingCharacters(in: .whitespacesAndNewlines) {
    case "listening": return .resting
    case "full": return .full
    case "parked": return .parked
    case "needs-local": return .needsLocal
    case "no-microphone": return .noMicrophone
    default: return .starting
    }
}

/// The first line of the menu.
func title(_ s: Shown) -> String {
    switch s {
    case .resting: return "Listening for \"Claude\" on this Mac"
    case .full: return "Taking your request"
    case .parked: return "A session has the microphone"
    case .needsLocal: return "Not listening: needs whisper-cli and its model"
    case .noMicrophone: return "Not listening: the microphone could not be opened"
    case .micDenied: return "Not listening: microphone access is off for Parley"
    case .another: return "Another Parley is listening"
    case .starting: return "Starting"
    case .stopped: return "Stopped"
    case .off: return "Off"
    }
}

/// The SF Symbol in the menu bar: a filled microphone while it takes a request, an open one
/// while it listens for the name, a struck one when it does not listen.
func symbol(_ s: Shown) -> String {
    switch s {
    case .full: return "mic.fill"
    case .resting, .parked, .starting, .another: return "mic"
    default: return "mic.slash"
    }
}

/// Does the standby hold the microphone open in this state? Then the menu offers to stop it.
func listens(_ s: Shown) -> Bool {
    [.resting, .full, .parked, .starting, .needsLocal, .noMicrophone, .another].contains(s)
}

/// The pause before the standby is started again: 2 s, doubling to 5 minutes, and back to
/// 2 s after a run of two minutes or more. A standby that keeps failing never hammers the Mac.
struct Backoff {
    private(set) var failures = 0

    mutating func next(ranFor: TimeInterval) -> TimeInterval {
        if ranFor >= 120 { failures = 0 }
        failures += 1
        return min(2 * pow(2, Double(min(failures - 1, 10))), 300)
    }
}

/// The standby's exit code when it is not wanted (engine/src/standby.rs, NOT_WANTED): it is
/// not started again.
let notWantedCode: Int32 = 3
/// The standby's exit code when another one at login listens already (engine/src/standby.rs,
/// ANOTHER): started again after the usual pause, and the menu says why.
let anotherCode: Int32 = 4

/// What the bridge does when the standby ended with `code`.
enum AfterExit: Equatable {
    /// Started again after a pause.
    case restart
    /// Started again after a pause; another standby listens meanwhile.
    case retry
    /// Not started again until the menu or the next login says so.
    case stay
}

func afterExit(code: Int32, stoppedByUser: Bool) -> AfterExit {
    if stoppedByUser || code == notWantedCode { return .stay }
    return code == anotherCode ? .retry : .restart
}

/// Where the parley binary may be, as install.sh puts it.
func parleyPath(home: String, executable: (String) -> Bool) -> String? {
    let places = ["\(home)/.local/share/parley/plugin/bin/parley", "\(home)/.local/bin/parley", "/usr/local/bin/parley", "/opt/homebrew/bin/parley"]
    return places.first(where: executable)
}
