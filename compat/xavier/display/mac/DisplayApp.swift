// SPDX-License-Identifier: MIT
import AppKit
import ImageIO
import UniformTypeIdentifiers

@MainActor
final class DisplayApp: NSObject, NSApplicationDelegate, NSWindowDelegate, NSMenuItemValidation {
    private var window: NSWindow!
    private let preview = Preview()
    private let status = NSTextField(labelWithString: "Offline")
    private let statistics = NSTextField(labelWithString: "")
    private let bootButton = NSButton(), stopButton = NSButton(), demoButton = NSButton()
    private let resolution = NSSegmentedControl(labels: ["540p", "1080p"], trackingMode: .selectOne,
                                                target: nil, action: nil)
    private let tideButton = NSButton(), tideItem = NSMenuItem()
    private let tideTip = "Left-drag to rotate, scroll vertically to zoom. Space pauses or resumes, R or right-click resets, and Escape exits."
    private let terminalButton = NSButton(), fullscreenButton = NSButton(), helpButton = NSButton()
    private let accent = NSColor(srgbRed: 0.36, green: 0.79, blue: 0.73, alpha: 1)
    private let help = NSPopover()
    private var timer: Timer?
    private var capture: CGImage?
    private var relay: Relay?
    private var stopping = false
    private var closeAfterStop = false
    private var quitAfterStop = false
    private var lastCount = 0
    private var sampleStart: TimeInterval = 0
    private var fps: Double?
    private var dimensions = ""

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.appearance = NSAppearance(named: .darkAqua)
        installMenu()
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1056, height: 736),
                          styleMask: [.titled, .closable, .miniaturizable, .resizable],
                          backing: .buffered, defer: false)
        window.title = "Keruba Display"
        window.contentMinSize = NSSize(width: 746, height: 460)
        window.isReleasedWhenClosed = false
        window.delegate = self
        window.acceptsMouseMovedEvents = true
        window.backgroundColor = NSColor(srgbRed: 0.115, green: 0.127, blue: 0.133, alpha: 1)
        buildContent()
        if let url = Bundle.main.url(forResource: "last-session", withExtension: "png"),
           let source = CGImageSourceCreateWithURL(url as CFURL, nil) {
            capture = CGImageSourceCreateImageAtIndex(source, 0, nil)
        }
        showIdle()
        window.center()
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(preview)
        NSApp.activate(ignoringOtherApps: true)
    }

    private func button(_ button: NSButton, _ title: String, _ symbol: String, _ selector: Selector, _ tip: String) {
        button.title = title
        button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        button.imagePosition = title.isEmpty ? .imageOnly : .imageLeading
        button.imageScaling = .scaleProportionallyDown
        button.bezelStyle = .rounded
        button.target = self
        button.action = selector
        button.toolTip = tip
        button.setAccessibilityLabel(title.isEmpty ? tip : title)
        button.setContentHuggingPriority(.required, for: .horizontal)
    }

    private func buildContent() {
        let root = window.contentView!
        let title = NSTextField(labelWithString: "Keruba / Xavier")
        title.font = .systemFont(ofSize: 21, weight: .semibold)
        let description = NSTextField(labelWithString: "Boot restarts this Jetson into Wayland. Stop returns it to Ubuntu.")
        description.font = .systemFont(ofSize: 12)
        description.textColor = .secondaryLabelColor
        description.lineBreakMode = .byWordWrapping
        description.maximumNumberOfLines = 2
        let labels = NSStackView(views: [title, description])
        labels.orientation = .vertical
        labels.alignment = .leading
        labels.spacing = 3
        button(bootButton, "Boot Xavier", "power", #selector(boot), "Reboot the Jetson into Keruba")
        bootButton.bezelColor = accent
        bootButton.refusesFirstResponder = true
        button(stopButton, "Stop", "stop.fill", #selector(stop), "Stop the live session and wait for relay cleanup")
        resolution.selectedSegment = 0
        resolution.toolTip = "540p for motion, 1080p for text. HDMI stays at 1080p."
        resolution.setAccessibilityLabel("Video resolution")
        resolution.setContentHuggingPriority(.required, for: .horizontal)
        let top = NSStackView(views: [labels, NSView(), resolution, bootButton, stopButton])
        top.spacing = 12

        status.font = .systemFont(ofSize: 12, weight: .medium)
        status.lineBreakMode = .byTruncatingTail
        status.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        statistics.font = .monospacedDigitSystemFont(ofSize: 11, weight: .regular)
        statistics.textColor = .secondaryLabelColor
        statistics.setContentHuggingPriority(.required, for: .horizontal)
        let stateRow = NSStackView(views: [status, NSView(), statistics])
        stateRow.spacing = 8

        button(terminalButton, "New terminal", "terminal", #selector(newTerminal), "New terminal  ⌘↩")
        button(fullscreenButton, "Fullscreen", "arrow.up.left.and.arrow.down.right", #selector(fullscreen),
               "Toggle the focused Wayland window’s fullscreen mode  ⌘F")
        button(helpButton, "Shortcuts", "keyboard", #selector(showHelp), "Keyboard shortcuts")
        button(demoButton, "GPU demo", "play", #selector(demo),
               "Run CUDA, Vulkan and OpenGL ES in a fresh session before typing anything")
        button(tideButton, "Explore Tide", "water.waves", #selector(exploreTide), "Explore fullscreen CUDA Tide. " + tideTip)
        tideButton.setAccessibilityHelp(tideButton.toolTip)
        let controls = NSStackView(views: [terminalButton, fullscreenButton, demoButton, tideButton, NSView(), helpButton])
        controls.spacing = 8
        for view in [top, preview, stateRow, controls] {
            view.translatesAutoresizingMaskIntoConstraints = false
            root.addSubview(view)
        }
        NSLayoutConstraint.activate([
            top.topAnchor.constraint(equalTo: root.topAnchor, constant: 14),
            top.leadingAnchor.constraint(equalTo: root.leadingAnchor, constant: 18),
            top.trailingAnchor.constraint(equalTo: root.trailingAnchor, constant: -18),
            preview.topAnchor.constraint(equalTo: top.bottomAnchor, constant: 14),
            preview.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            preview.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            stateRow.topAnchor.constraint(equalTo: preview.bottomAnchor, constant: 10),
            stateRow.leadingAnchor.constraint(equalTo: top.leadingAnchor),
            stateRow.trailingAnchor.constraint(equalTo: top.trailingAnchor),
            controls.topAnchor.constraint(equalTo: stateRow.bottomAnchor, constant: 7),
            controls.leadingAnchor.constraint(equalTo: top.leadingAnchor),
            controls.trailingAnchor.constraint(equalTo: top.trailingAnchor),
            controls.bottomAnchor.constraint(equalTo: root.bottomAnchor, constant: -10)
        ])
        preview.setAccessibilityElement(true)
        preview.setAccessibilityRole(.image)
        preview.setAccessibilityLabel("Xavier display")
        preview.performPointer = { [weak self] event in
            guard let self, self.relay?.sendPointer(event) == true else { return }
            if case .down = event { self.disableLaunchers() }
        }
        preview.releaseButtons = { [weak self] in self?.relay?.releasePointer() }
        preview.perform = { [weak self] action in
            switch action {
            case .bytes(let bytes): self?.shortcut(bytes)
            case .stop: self?.stop()
            default: break
            }
        }
    }

    private func installMenu() {
        let bar = NSMenu()
        let appItem = NSMenuItem()
        bar.addItem(appItem)
        let menu = NSMenu()
        menu.addItem(withTitle: "Quit Keruba Display", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        appItem.submenu = menu
        let sessionItem = NSMenuItem()
        bar.addItem(sessionItem)
        let session = NSMenu(title: "Session")
        func item(_ title: String, _ action: Selector, _ key: String) {
            session.addItem(withTitle: title, action: action, keyEquivalent: key).target = self
        }
        item("New Terminal", #selector(newTerminal), "\r")
        item("Toggle Wayland Fullscreen", #selector(fullscreen), "f")
        session.addItem(.separator())
        item("Run GPU Demo", #selector(demo), "")
        tideItem.title = "Explore Tide"
        tideItem.target = self
        tideItem.action = #selector(exploreTide)
        tideItem.toolTip = tideTip
        tideItem.isHidden = true
        session.addItem(tideItem)
        item("Save Frame…", #selector(saveFrame), "s")
        item("Keyboard Shortcuts", #selector(showHelp), "")
        item("Stop Session", #selector(stop), "")
        sessionItem.submenu = session
        NSApp.mainMenu = bar
    }

    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        switch menuItem.action {
        case #selector(newTerminal), #selector(fullscreen): return preview.keyboardEnabled
        case #selector(stop): return relay != nil && !stopping
        case #selector(demo): return demoButton.isEnabled
        case #selector(exploreTide): return tideButton.isEnabled && !tideItem.isHidden
        case #selector(saveFrame): return preview.keyboardEnabled && preview.frameImage != nil
        default: return true
        }
    }

    @objc private func showHelp() {
        if help.isShown { help.performClose(nil); return }
        var pairs = [
            ["⌘ Return", "Open a terminal"],
            ["⌘ ←  ↑  →  ↓", "Focus a window"],
            ["⌘ F", "Toggle Wayland fullscreen"],
            ["⌘ S", "Save the current video frame on this Mac"],
            ["⌃ ]  then  Q", "Close the focused Wayland window"],
            ["⌃ ]  then  H / V", "Split horizontally / vertically"],
            ["⌃ ]  then  I  J  K  L", "Move pointer up, left, down, right"],
            ["⌃ ]  then  Space / R", "Click left / right"],
            ["⌃ ]  then  P", "Capture 1080p to RAM on the Xavier"],
            ["⌃ ]  then  X", "Stop session"]
        ]
        if preview.pointerEnabled {
            pairs.insert(["Mouse / trackpad", "Point, click, drag or scroll inside the video"], at: 0)
        }
        if !tideButton.isHidden {
            pairs.append(contentsOf: [
                ["Tide · Left drag", "Rotate the view"],
                ["Tide · Scroll ↑ ↓", "Zoom in or out"],
                ["Tide · Space", "Pause or resume"],
                ["Tide · R / Right click", "Reset the view"],
                ["Tide · Escape", "Exit to the session"]
            ])
        }
        let rows: [[NSView]] = pairs.map { pair in
            let key = NSTextField(labelWithString: pair[0]), detail = NSTextField(labelWithString: pair[1])
            key.font = .monospacedSystemFont(ofSize: 11.5, weight: .medium)
            key.textColor = accent
            detail.font = .systemFont(ofSize: 12)
            return [key, detail]
        }
        let heading = NSTextField(labelWithString: "Keyboard shortcuts")
        heading.font = .systemFont(ofSize: 15, weight: .semibold)
        let grid = NSGridView(views: rows)
        grid.columnSpacing = 16
        grid.rowSpacing = 9
        let stack = NSStackView(views: [heading, grid])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 13
        stack.edgeInsets = NSEdgeInsets(top: 16, left: 18, bottom: 16, right: 18)
        let controller = NSViewController()
        controller.view = stack
        help.contentViewController = controller
        help.contentSize = stack.fittingSize
        help.behavior = .transient
        help.show(relativeTo: helpButton.bounds, of: helpButton, preferredEdge: .maxY)
    }

    @objc private func boot() {
        guard relay == nil else { return }
        guard let executable = Bundle.main.url(forResource: "relay", withExtension: nil) else {
            setStatus("The app bundle is missing its relay.", error: true)
            return
        }
        do { relay = try Relay(executable: executable, half: resolution.selectedSegment == 0) }
        catch { setStatus("Could not start relay. " + error.localizedDescription, error: true); return }
        stopping = false
        lastCount = 0
        fps = nil
        dimensions = ""
        sampleStart = ProcessInfo.processInfo.systemUptime
        resolution.isEnabled = false
        bootButton.isHidden = true
        stopButton.isHidden = false
        stopButton.isEnabled = true
        preview.emptyText = "Waiting for video"
        window.makeFirstResponder(preview)
        let pulse = Timer(timeInterval: 1 / 24, target: self, selector: #selector(refresh), userInfo: nil, repeats: true)
        RunLoop.main.add(pulse, forMode: .common)
        timer = pulse
        refresh()
    }

    @objc private func newTerminal() { shortcut(Keyboard.terminal) }
    @objc private func fullscreen() { shortcut(Keyboard.fullscreen) }

    private func shortcut(_ bytes: [UInt8]) {
        if preview.keyboardEnabled && relay?.send(bytes) == true {
            disableLaunchers()
            if bytes == [27] { preview.toolTip = nil }
        }
        window.makeFirstResponder(preview)
    }

    private func disableLaunchers() {
        demoButton.isEnabled = false
        tideButton.isEnabled = false
    }

    @objc private func demo() { launch(.showcase) }
    @objc private func exploreTide() { launch(.tide) }

    private func launch(_ demo: StationDemo) {
        guard relay?.launch(demo) == true else { return }
        disableLaunchers()
        if demo == .tide { preview.toolTip = tideTip }
        window.makeFirstResponder(preview)
    }

    @objc private func saveFrame() {
        guard preview.keyboardEnabled, let frame = preview.frameImage else { return }
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.png]
        panel.nameFieldStringValue = "Keruba on Xavier.png"
        panel.beginSheetModal(for: window) { [weak self] result in
            guard result == .OK, let url = panel.url else { return }
            do {
                guard let data = NSBitmapImageRep(cgImage: frame).representation(using: .png, properties: [:])
                else { throw DisplayError("Could not create a PNG.") }
                try data.write(to: url, options: .atomic)
            } catch {
                self?.window.presentError(error)
            }
        }
    }

    @objc private func stop() {
        guard let relay, !stopping else { return }
        stopping = true
        stopButton.isEnabled = false
        setKeyboard(false)
        relay.stop()
        statistics.stringValue = dimensions
        preview.caption = dimensions.isEmpty ? preview.caption : "Last frame"
        setStatus("Stopping · Waiting for relay cleanup")
    }

    private func setKeyboard(_ enabled: Bool) {
        preview.keyboardEnabled = enabled
        if !enabled { preview.pointerEnabled = false }
        terminalButton.isEnabled = enabled
        fullscreenButton.isEnabled = enabled
        if !enabled { disableLaunchers() }
    }

    private func setStatus(_ text: String, error: Bool = false, live: Bool = false) {
        if text != status.stringValue {
            status.stringValue = text
            status.toolTip = text
        }
        status.textColor = error ? .systemOrange : (live ? accent : .secondaryLabelColor)
    }

    @objc private func refresh() {
        guard let relay else { return }
        let state = relay.takeState()
        if let code = state.exited {
            let requestedStop = stopping
            self.relay = nil
            timer?.invalidate()
            timer = nil
            showIdle()
            if let error = state.error {
                let exitDetail = state.signalled ? " · Signal \(code)" : (code == 0 ? "" : " · Exit \(code)")
                setStatus(error + exitDetail, error: true)
            }
            else if state.signalled { setStatus("Relay ended by signal \(code).", error: true) }
            else if code != 0 { setStatus("Relay exited with status \(code).", error: true) }
            else if !requestedStop && state.frameCount == 0 { setStatus("Relay exited before video arrived.", error: true) }
            else { setStatus(requestedStop ? "Stopped" : "Session ended") }
            if quitAfterStop { NSApp.reply(toApplicationShouldTerminate: true) }
            else if closeAfterStop { window.close() }
            return
        }
        if let error = state.error {
            stop()
            setStatus(error + " · Waiting for cleanup", error: true)
            return
        }
        if stopping {
            if state.status.hasPrefix("Closing ") || state.status.hasPrefix("Returning ") ||
                state.status.hasPrefix("Ubuntu ") { setStatus(state.status) }
            return
        }
        let now = ProcessInfo.processInfo.systemUptime
        if let image = state.latestFrame {
            preview.frameImage = image
            dimensions = "\(image.width) × \(image.height)"
        }
        let elapsed = now - sampleStart
        if elapsed >= 1 {
            fps = Double(state.frameCount - lastCount) / elapsed
            lastCount = state.frameCount
            sampleStart = now
        }
        let hasFrames = state.frameCount > 0
        let fresh = state.hasFreshVideo(at: now)
        setKeyboard(fresh && state.ready)
        tideButton.isHidden = !state.offersTide
        tideItem.isHidden = !state.offersTide
        demoButton.isEnabled = state.canLaunch(.showcase, at: now)
        tideButton.isEnabled = state.canLaunch(.tide, at: now)
        preview.pointerEnabled = preview.keyboardEnabled && state.pointerSupported
        if preview.pointerEnabled { preview.flushPointerMotion() }
        if hasFrames {
            preview.caption = fresh ? nil : "Last frame"
            let rate = fps.map { String(format: "%.1f fps", $0) } ?? "Measuring fps"
            statistics.stringValue = "\(dimensions)   ·   \(rate)"
        }
        if state.videoEnded { setStatus("Video ended · Waiting for relay") }
        else if hasFrames && !fresh { setStatus("Waiting for the next frame") }
        else if fresh { setStatus(state.ready ? "Live" : "Receiving video · Waiting for keyboard", live: state.ready) }
        else { setStatus(state.status) }
    }

    private func showIdle() {
        tideButton.isHidden = true
        tideItem.isHidden = true
        preview.toolTip = nil
        preview.frameImage = capture
        preview.caption = capture == nil ? nil : "Previous capture"
        preview.emptyText = "Display offline"
        statistics.stringValue = ""
        stopButton.isHidden = true
        resolution.isEnabled = true
        bootButton.isHidden = false
        setKeyboard(false)
    }

    func windowDidResignKey(_ notification: Notification) { preview.cancelPointer() }
    func windowWillBeginSheet(_ notification: Notification) { preview.cancelPointer() }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        if relay == nil { return true }
        closeAfterStop = true
        stop()
        return false
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard relay != nil else { return .terminateNow }
        quitAfterStop = true
        stop()
        return .terminateLater
    }
}
