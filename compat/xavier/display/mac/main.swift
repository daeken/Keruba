// SPDX-License-Identifier: MIT
import AppKit

if CommandLine.arguments.dropFirst().elementsEqual(["--self-test"]) {
    do {
        try SelfTest.run()
        print("Passed Y4M framing, BT.709 rendering, keyboard, pointer, demo launch and relay lifecycle checks.")
    } catch {
        FileHandle.standardError.write(Data((error.localizedDescription + "\n").utf8))
        exit(1)
    }
} else {
    MainActor.assumeIsolated {
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        let delegate = DisplayApp()
        app.delegate = delegate
        withExtendedLifetime(delegate) { app.run() }
    }
}
