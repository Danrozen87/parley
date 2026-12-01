// Checks of Bridge.swift, with no screen and no microphone:
//   swiftc -o /tmp/bridge-check clicks/Bridge.swift clicks/BridgeCheck.swift && /tmp/bridge-check
// scripts/check.sh runs it where swiftc is installed.

import Foundation

@main
enum BridgeCheck {
    static var failed = 0

    static func expect(_ ok: Bool, _ what: String) {
        if !ok {
            failed += 1
            print("FAIL: \(what)")
        }
    }

    static func main() {
        // What the menu bar shows, in order of what wins.
        expect(shown(word: "listening", running: true, stoppedByUser: false, notWanted: false, micDenied: false) == .resting, "resting")
        expect(shown(word: "full\n", running: true, stoppedByUser: false, notWanted: false, micDenied: false) == .full, "full")
        expect(shown(word: "parked", running: true, stoppedByUser: false, notWanted: false, micDenied: false) == .parked, "parked")
        expect(shown(word: "needs-local", running: true, stoppedByUser: false, notWanted: false, micDenied: false) == .needsLocal, "needs the local recogniser")
        expect(shown(word: "listening", running: false, stoppedByUser: false, notWanted: false, micDenied: false) == .starting, "a stale word while nothing runs")
        expect(shown(word: "listening", running: false, stoppedByUser: true, notWanted: false, micDenied: false) == .stopped, "stopped from the menu")
        expect(shown(word: nil, running: false, stoppedByUser: false, notWanted: true, micDenied: false) == .off, "not wanted")
        expect(shown(word: "listening", running: true, stoppedByUser: false, notWanted: false, micDenied: true) == .micDenied, "no microphone access wins")
        expect(symbol(.full) == "mic.fill" && symbol(.resting) == "mic" && symbol(.off) == "mic.slash", "symbols")
        expect(listens(.resting) && !listens(.stopped) && !listens(.off), "what can be stopped")
        expect(title(.needsLocal).contains("whisper-cli"), "the title says what is missing")

        // Another standby at login listens already (exit 4): not "Off", and tried again.
        expect(afterExit(code: anotherCode, stoppedByUser: false) == .retry, "another one listening: tried again")
        expect(shown(word: nil, running: false, stoppedByUser: false, notWanted: false, micDenied: false, another: true) == .another, "another one listening")
        expect(title(.another) == "Another Parley is listening" && listens(.another), "the menu says so and offers to stop")
        expect(afterExit(code: notWantedCode, stoppedByUser: false) == .stay, "not wanted: not started again")
        expect(afterExit(code: 1, stoppedByUser: false) == .restart && afterExit(code: 0, stoppedByUser: true) == .stay, "a crash restarts, a stop does not")

        // Restarts: 2, 4, 8 ... up to 300 s; a long run starts over.
        var b = Backoff()
        let waits = (0..<12).map { _ in b.next(ranFor: 1) }
        expect(waits[0] == 2 && waits[1] == 4 && waits[2] == 8, "doubling: \(waits)")
        expect(waits.last == 300 && waits.allSatisfy { $0 <= 300 }, "capped at five minutes: \(waits)")
        expect(b.next(ranFor: 600) == 2, "a run of ten minutes starts over")

        // The binary, as install.sh puts it.
        let home = "/Users/x"
        expect(parleyPath(home: home, executable: { $0 == "/Users/x/.local/bin/parley" }) == "/Users/x/.local/bin/parley", "found")
        expect(parleyPath(home: home, executable: { _ in false }) == nil, "not found")

        if failed > 0 {
            print("\(failed) check(s) failed")
            exit(1)
        }
        print("bridge checks passed")
    }
}
