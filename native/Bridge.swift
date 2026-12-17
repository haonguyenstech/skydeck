import AppKit
import Carbon
import AVFoundation
import CoreGraphics
import Foundation
import ScreenCaptureKit
import Speech
import Vision

public typealias SkyCallback = @convention(c) (UInt64, Int32, UnsafePointer<CChar>?) -> Void

private let commandVocabulary = ["Microsoft Teams", "Teams", "Calendar", "Finder", "Calculator", "Lịch", "Mở Teams", "bấm Calendar"]

func emit(_ callback: SkyCallback, _ id: UInt64, _ kind: Int32, _ message: String) {
    message.withCString { callback(id, kind, $0) }
}

@MainActor
final class VoiceSession {
    static var active: VoiceSession?
    let id: UInt64
    let callback: SkyCallback
    let recognizer: SFSpeechRecognizer
    let engine = AVAudioEngine()
    let request = SFSpeechAudioBufferRecognitionRequest()
    var task: SFSpeechRecognitionTask?
    var timer: Timer?
    var tapping = false
    var finishing = false
    var latest = ""
    var started = Date()
    var lastChange = Date()

    init(id: UInt64, callback: @escaping SkyCallback, recognizer: SFSpeechRecognizer) {
        self.id = id
        self.callback = callback
        self.recognizer = recognizer
    }

    func start() {
        request.shouldReportPartialResults = true
        request.taskHint = .dictation
        request.contextualStrings = commandVocabulary
        request.requiresOnDeviceRecognition = recognizer.supportsOnDeviceRecognition
        let input = engine.inputNode
        let format = input.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else {
            complete(2, "No active microphone found.")
            return
        }
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { [request] buffer, _ in
            request.append(buffer)
        }
        tapping = true
        task = recognizer.recognitionTask(with: request) { [weak self] result, error in
            DispatchQueue.main.async {
                guard let self, VoiceSession.active === self else { return }
                if let result {
                    let spoken = result.bestTranscription.formattedString
                    if spoken != self.latest {
                        self.latest = spoken
                        self.lastChange = Date()
                        emit(self.callback, self.id, 0, spoken)
                    }
                    if result.isFinal {
                        self.complete(1, spoken)
                        return
                    }
                }
                if let error {
                    if self.finishing && !self.latest.isEmpty {
                        self.complete(1, self.latest)
                    } else {
                        self.complete(2, "Couldn't recognize speech: \(error.localizedDescription)")
                    }
                }
            }
        }
        do {
            engine.prepare()
            try engine.start()
        } catch {
            complete(2, "Couldn't open the microphone: \(error.localizedDescription)")
            return
        }
        started = Date()
        emit(callback, id, 3, request.requiresOnDeviceRecognition ? "Listening on this Mac" : "Listening via Apple Speech")
        timer = Timer.scheduledTimer(withTimeInterval: 0.2, repeats: true) { [weak self] _ in
            DispatchQueue.main.async {
                guard let self, VoiceSession.active === self, !self.finishing else { return }
                if Date().timeIntervalSince(self.started) > 15
                    || (!self.latest.isEmpty && Date().timeIntervalSince(self.lastChange) > 1.6) {
                    self.finish()
                }
            }
        }
    }

    func finish() {
        guard !finishing else { return }
        finishing = true
        stopAudio()
        request.endAudio()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.65) { [weak self] in
            guard let self, VoiceSession.active === self else { return }
            if self.latest.isEmpty {
                self.complete(2, "Couldn't hear a command. Click the mic and try again.")
            } else {
                self.complete(1, self.latest)
            }
        }
    }

    func stopAudio() {
        timer?.invalidate()
        timer = nil
        if tapping {
            engine.inputNode.removeTap(onBus: 0)
            tapping = false
        }
        engine.stop()
    }

    func complete(_ kind: Int32, _ text: String) {
        stopAudio()
        VoiceSession.active = nil
        task?.cancel()
        task = nil
        emit(callback, id, kind, text)
    }
}

@MainActor
var voiceGeneration: UInt64 = 0

@_cdecl("sky_voice_start")
public func skyVoiceStart(_ locale: UnsafePointer<CChar>, _ id: UInt64, _ callback: @escaping SkyCallback) {
    let language = String(cString: locale)
    DispatchQueue.main.async {
        voiceGeneration = id
        VoiceSession.active?.complete(2, "Stopped listening.")
        AVCaptureDevice.requestAccess(for: .audio) { allowed in
            DispatchQueue.main.async {
                guard voiceGeneration == id else { return }
                guard allowed else {
                    emit(callback, id, 2, "Grant Skydeck Microphone access in System Settings.")
                    return
                }
                SFSpeechRecognizer.requestAuthorization { status in
                    DispatchQueue.main.async {
                        guard voiceGeneration == id else { return }
                        guard status == .authorized else {
                            emit(callback, id, 2, "Grant Skydeck Speech Recognition access in System Settings.")
                            return
                        }
                        guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: language)),
                              recognizer.isAvailable else {
                            emit(callback, id, 2, "Apple Speech isn't ready for the selected language.")
                            return
                        }
                        let session = VoiceSession(id: id, callback: callback, recognizer: recognizer)
                        VoiceSession.active = session
                        session.start()
                    }
                }
            }
        }
    }
}

@_cdecl("sky_voice_stop")
public func skyVoiceStop(_ id: UInt64, _ cancel: Int32) {
    DispatchQueue.main.async {
        guard voiceGeneration == id else { return }
        if cancel != 0 {
            voiceGeneration = 0
            VoiceSession.active?.complete(2, "Stopped listening.")
        } else if let session = VoiceSession.active {
            session.finish()
        } else {
            voiceGeneration = 0
            // Rust only calls Finish once it has received the listening event.
        }
    }
}

@MainActor
var fileTask: SFSpeechRecognitionTask?

@_cdecl("sky_voice_file")
public func skyVoiceFile(_ path: UnsafePointer<CChar>, _ locale: UnsafePointer<CChar>,
                  _ id: UInt64, _ callback: @escaping SkyCallback) {
    let url = URL(fileURLWithPath: String(cString: path))
    let language = String(cString: locale)
    DispatchQueue.main.async {
        guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: language)),
              recognizer.supportsOnDeviceRecognition else {
            emit(callback, id, 2, "This Mac has no offline recognition for \(language).")
            return
        }
        let request = SFSpeechURLRecognitionRequest(url: url)
        request.requiresOnDeviceRecognition = true
        request.shouldReportPartialResults = false
        request.taskHint = .dictation
        request.contextualStrings = commandVocabulary
        fileTask = recognizer.recognitionTask(with: request) { result, error in
            if let result, result.isFinal {
                emit(callback, id, 1, result.bestTranscription.formattedString)
            } else if let error {
                emit(callback, id, 2, error.localizedDescription)
            }
        }
    }
}

struct Label: Codable {
    let text: String
    let x: Double
    let y: Double
    let width: Double
    let height: Double
}

struct ScreenReading: Codable {
    let window: UInt32
    let labels: [Label]
}

func visibleWindows() -> [[String: Any]] {
    CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
        as? [[String: Any]] ?? []
}

func bounds(of item: [String: Any]) -> CGRect? {
    guard let raw = item[kCGWindowBounds as String] as? [String: Any] else { return nil }
    return CGRect(dictionaryRepresentation: raw as CFDictionary)
}

func foregroundWindow() -> UInt32? {
    visibleWindows().first { item in
        guard item[kCGWindowOwnerPID as String] as? Int32 != ProcessInfo.processInfo.processIdentifier,
              item[kCGWindowLayer as String] as? Int == 0,
              let frame = bounds(of: item) else { return false }
        return frame.width > 160 && frame.height > 100
    }?[kCGWindowNumber as String] as? UInt32
}

@_cdecl("sky_front_window")
public func skyFrontWindow() -> UInt32 {
    foregroundWindow() ?? 0
}

/// Center of the visible part of the window to act on inside the display rect: the
/// frontmost app's window there, else the topmost ordinary window. 0 when none.
@_cdecl("sky_window_center")
public func skyWindowCenter(_ x: Double, _ y: Double, _ width: Double, _ height: Double,
                            _ out: UnsafeMutablePointer<Double>) -> Int32 {
    let display = CGRect(x: x, y: y, width: width, height: height)
    let own = ProcessInfo.processInfo.processIdentifier
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let windows = visibleWindows().filter { item in
        item[kCGWindowLayer as String] as? Int == 0 && !isOverlayWindow(item)
            && item[kCGWindowOwnerPID as String] as? Int32 != own
            && (bounds(of: item)?.intersection(display).width ?? 0) > 120
    }
    let pick = windows.first { $0[kCGWindowOwnerPID as String] as? Int32 == front } ?? windows.first
    guard let pick, let rect = bounds(of: pick)?.intersection(display), !rect.isNull else { return 0 }
    // Slightly below the middle: away from toolbars, inside the scrolling content.
    out[0] = rect.midX
    out[1] = rect.minY + rect.height * 0.58
    return 1
}

@_cdecl("sky_front_matches")
public func skyFrontMatches(_ rawBundle: UnsafePointer<CChar>) -> Int32 {
    let bundle = String(cString: rawBundle)
    guard let window = foregroundWindow(),
          let item = visibleWindows().first(where: { $0[kCGWindowNumber as String] as? UInt32 == window }),
          let pid = item[kCGWindowOwnerPID as String] as? Int32 else { return 0 }
    return NSRunningApplication(processIdentifier: pid)?.bundleIdentifier == bundle ? 1 : 0
}

@_cdecl("sky_verify_point")
public func skyVerifyPoint(_ window: UInt32, _ x: Double, _ y: Double) -> Int32 {
    guard foregroundWindow() == window else { return 0 }
    let point = CGPoint(x: x, y: y)
    let hit = visibleWindows().first { item in
        let alpha = item[kCGWindowAlpha as String] as? Double ?? 1
        let layer = item[kCGWindowLayer as String] as? Int ?? 0
        return alpha > 0.1 && layer >= 0 && !isOverlayWindow(item) && bounds(of: item)?.contains(point) == true
    }
    return hit?[kCGWindowNumber as String] as? UInt32 == window ? 1 : 0
}

@_cdecl("sky_scan")
public func skyScan(_ window: UInt32, _ id: UInt64, _ callback: @escaping SkyCallback) {
    Task.detached {
        guard CGPreflightScreenCaptureAccess() else {
            emit(callback, id, 2, "Grant Skydeck Screen & System Audio Recording, then reopen the app.")
            return
        }
        do {
            let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
            guard foregroundWindow() == window,
                  let target = content.windows.first(where: { $0.windowID == window }) else {
                emit(callback, id, 2, "The window is changing. Open the app you want to control and try again.")
                return
            }
            let filter = SCContentFilter(desktopIndependentWindow: target)
            let config = SCStreamConfiguration()
            config.ignoreShadowsSingleWindow = true
            let scale = min(2.0, 2300.0 / max(target.frame.width, target.frame.height))
            config.width = max(1, Int(target.frame.width * scale))
            config.height = max(1, Int(target.frame.height * scale))
            let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
            let reading = try scan(image, window: window, frame: target.frame)
            emit(callback, id, 1, reading)
        } catch {
            emit(callback, id, 2, "Couldn't read the screen: \(error.localizedDescription)")
        }
    }
}

@_cdecl("sky_scan_file")
public func skyScanFile(_ rawPath: UnsafePointer<CChar>, _ id: UInt64, _ callback: @escaping SkyCallback) {
    let path = String(cString: rawPath)
    do {
        guard let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: path) as CFURL, nil),
              let image = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
            emit(callback, id, 2, "Couldn't open the test image.")
            return
        }
        let frame = CGRect(x: 0, y: 0, width: image.width, height: image.height)
        emit(callback, id, 1, try scan(image, window: 0, frame: frame))
    } catch {
        emit(callback, id, 2, error.localizedDescription)
    }
}

func scan(_ image: CGImage, window: UInt32, frame: CGRect) throws -> String {
    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .fast
    request.usesLanguageCorrection = false
    request.recognitionLanguages = try request.supportedRecognitionLanguages().filter { ["en-US", "vi-VN"].contains($0) }
    try VNImageRequestHandler(cgImage: image).perform([request])
    let labels = (request.results ?? []).compactMap { item -> Label? in
        guard let text = item.topCandidates(1).first?.string, !text.isEmpty else { return nil }
        let rect = item.boundingBox
        return Label(text: text, x: frame.minX + rect.minX * frame.width,
                     y: frame.minY + (1 - rect.maxY) * frame.height,
                     width: rect.width * frame.width, height: rect.height * frame.height)
    }
    let data = try JSONEncoder().encode(ScreenReading(window: window, labels: labels))
    return String(decoding: data, as: UTF8.self)
}

@_cdecl("sky_request_screen")
public func skyRequestScreen() {
    DispatchQueue.main.async { _ = CGRequestScreenCaptureAccess() }
}

@_cdecl("sky_request_control")
public func skyRequestControl() {
    DispatchQueue.main.async {
        let prompt = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
        _ = AXIsProcessTrustedWithOptions([prompt: true] as CFDictionary)
    }
}

// MARK: - Accessibility lookup

private func axString(_ element: AXUIElement, _ attribute: String) -> String? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, attribute as CFString, &value) == .success else { return nil }
    return value as? String
}

private func axFrame(_ element: AXUIElement) -> CGRect? {
    var position: CFTypeRef?
    var size: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, kAXPositionAttribute as CFString, &position) == .success,
          AXUIElementCopyAttributeValue(element, kAXSizeAttribute as CFString, &size) == .success,
          let position, let size else { return nil }
    var point = CGPoint.zero
    var extent = CGSize.zero
    guard AXValueGetValue(position as! AXValue, .cgPoint, &point),
          AXValueGetValue(size as! AXValue, .cgSize, &extent) else { return nil }
    return CGRect(origin: point, size: extent)
}

func foldForMatch(_ text: String) -> String {
    text.folding(options: [.caseInsensitive, .diacriticInsensitive], locale: nil)
        .replacingOccurrences(of: "đ", with: "d")
        .trimmingCharacters(in: .whitespacesAndNewlines.union(.punctuationCharacters))
}

/// Finds the element of the frontmost app whose title/description matches `label`,
/// nearest to (x, y). Writes "x,y" (global points) or nothing.
/// Names that symbols and short labels usually carry in the accessibility tree.
private func axTargets(_ label: String) -> [String] {
    let raw = label.trimmingCharacters(in: .whitespacesAndNewlines)
    let folded = foldForMatch(raw)
    let synonyms: [String: [String]] = [
        "×": ["multiply", "times"], "x": ["multiply"], "*": ["multiply"],
        "÷": ["divide"], "/": ["divide"], "+": ["add", "plus"],
        "-": ["subtract", "minus"], "−": ["subtract", "minus"], "=": ["equals", "equal"],
        ".": ["point", "decimal"], ",": ["point", "decimal"], "%": ["percent"],
        "ac": ["all clear", "clear"], "c": ["clear"], "+/-": ["change sign", "negate"],
        "⌫": ["delete", "backspace"],
    ]
    var targets = [folded.isEmpty ? raw.lowercased() : folded]
    targets += synonyms[raw.lowercased()] ?? synonyms[folded] ?? []
    return targets.filter { !$0.isEmpty }
}

/// Apps worth searching: the one whose window is under the point, then the frontmost
/// one, then others with large windows on screen.
private func axCandidatePIDs(near: CGPoint) -> [pid_t] {
    let own = ProcessInfo.processInfo.processIdentifier
    var pids: [pid_t] = []
    func add(_ pid: pid_t?) {
        if let pid, pid != own, !pids.contains(pid) { pids.append(pid) }
    }
    let windows = visibleWindows().filter { item in
        item[kCGWindowLayer as String] as? Int == 0 && !isOverlayWindow(item)
    }
    add(windows.first(where: { bounds(of: $0)?.contains(near) == true })?[kCGWindowOwnerPID as String] as? Int32)
    add(NSWorkspace.shared.frontmostApplication?.processIdentifier)
    for item in windows {
        guard let rect = bounds(of: item), rect.width >= 120, rect.height >= 80 else { continue }
        add(item[kCGWindowOwnerPID as String] as? Int32)
        if pids.count >= 5 { break }
    }
    return pids
}

@_cdecl("sky_ax_locate")
public func skyAXLocate(_ rawLabel: UnsafePointer<CChar>, _ x: Double, _ y: Double,
                        _ out: UnsafeMutablePointer<Double>) -> Int32 {
    let targets = axTargets(String(cString: rawLabel))
    guard let first = targets.first, first.count <= 60, AXIsProcessTrusted() else { return 0 }
    let near = CGPoint(x: x, y: y)
    let deadline = Date().addingTimeInterval(1.2)
    var partial: (CGPoint, Int)?
    for pid in axCandidatePIDs(near: near) where Date() < deadline {
        guard let (point, rank) = axSearch(pid: pid, targets: targets, near: near, deadline: deadline) else { continue }
        if rank == 0 {
            out[0] = point.x
            out[1] = point.y
            out[2] = 0
            return 1
        }
        if partial == nil { partial = (point, rank) }
    }
    guard let (point, rank) = partial else { return 0 }
    out[0] = point.x
    out[1] = point.y
    out[2] = Double(rank)
    return 1
}

/// Words the model adds to describe a target that its accessible name will not contain.
private let genericWords: Set<String> = [
    "the", "a", "an", "button", "icon", "tab", "link", "item", "event", "entry", "field", "box",
    "menu", "option", "area", "panel", "card", "tile", "row", "cell", "label", "text", "in", "on",
    "of", "nut", "bieu", "tuong", "o", "the", "su", "kien", "muc",
]

func tokensMatch(_ label: String, in name: String) -> Bool {
    let split: (String) -> [String] = { text in
        text.components(separatedBy: CharacterSet.alphanumerics.inverted).filter { !$0.isEmpty }
    }
    let wanted = split(label).filter { !genericWords.contains($0) }
    guard !wanted.isEmpty, wanted.joined().count >= 4 else { return false }
    let words = Set(split(name))
    return wanted.allSatisfy { words.contains($0) }
}

private func axSearch(pid: pid_t, targets: [String], near: CGPoint, deadline: Date) -> (CGPoint, Int)? {
    let root = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(root, 0.25)
    // Chromium/WebView apps (Teams, Slack, VS Code) build their tree only on request.
    _ = AXUIElementSetAttributeValue(root, "AXManualAccessibility" as CFString, kCFBooleanTrue)
    var best: (rank: Int, distance: CGFloat, point: CGPoint)?
    var queue: [(AXUIElement, Int)] = [(root, 0)]
    var visited = 0
    while !queue.isEmpty, visited < 6000, Date() < deadline {
        let (element, depth) = queue.removeFirst()
        visited += 1
        let names = [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute, kAXHelpAttribute,
                     "AXIdentifier"].compactMap { axString(element, $0 as String) }
        var rank: Int?
        let role = axString(element, kAXRoleAttribute as String) ?? ""
        let menuBar = role == "AXMenuBarItem" || role == "AXMenuBar"
        for name in names.map(foldForMatch) where !name.isEmpty {
            if targets.contains(name) { rank = 0; break }
            guard !menuBar, name.count <= 600 else { continue }
            // Partial: the element's name contains the label ("Save" in "Save As…"), or
            // web apps' long accessible names such as a calendar event
            // "[Auto Agent] - Weekly Meeting, Microsoft Teams Meeting, 3:00 PM…".
            // Never the reverse, or a descriptive label like "TextEdit document area"
            // would match the TextEdit menu-bar item.
            for target in targets where target.count >= 3 {
                if name.contains(target) {
                    rank = min(rank ?? 1, 1)
                } else if tokensMatch(target, in: name) {
                    // Every meaningful word of the label appears in the name, so
                    // "Weekly Meeting event" still finds the Weekly Meeting entry.
                    rank = min(rank ?? 2, 2)
                }
            }
        }
        if let rank, let frame = axFrame(element), frame.width >= 4, frame.height >= 4, frame.width < 2000,
           // A partial match on a whole pane (its name lists every event) is not a target.
           rank == 0 || frame.width * frame.height < 400_000 {
            let center = CGPoint(x: frame.midX, y: frame.midY)
            let distance = hypot(center.x - near.x, center.y - near.y)
            if best == nil || (rank, distance) < (best!.rank, best!.distance) {
                best = (rank, distance, center)
            }
        }
        guard depth < 30 else { continue }
        var children: CFTypeRef?
        if AXUIElementCopyAttributeValue(element, kAXChildrenAttribute as CFString, &children) == .success,
           let list = children as? [AXUIElement] {
            queue.append(contentsOf: list.prefix(400).map { ($0, depth + 1) })
        }
    }
    // Prefer exact matches; a partial match only counts if nothing exact exists.
    return best.map { ($0.point, $0.rank) }
}

// MARK: - Text entry through the pasteboard

/// Third-party Vietnamese input methods (XKey, EVKey, OpenKey…) rewrite synthetic key
/// events through a global event tap ("đã" → "à"). Pasting bypasses them.
@_cdecl("sky_text_needs_paste")
public func skyTextNeedsPaste() -> Int32 {
    let markers = ["xkey", "evkey", "openkey", "unikey", "gotiengviet", "laban", "vietkey"]
    let running = NSWorkspace.shared.runningApplications.contains { app in
        let id = (app.bundleIdentifier ?? "").lowercased()
        let name = (app.localizedName ?? "").lowercased()
        return markers.contains { id.contains($0) || name.contains($0) }
    }
    if running { return 1 }
    let source = TISCopyCurrentKeyboardInputSource().takeRetainedValue()
    if let raw = TISGetInputSourceProperty(source, kTISPropertyInputSourceType) {
        let type = Unmanaged<CFString>.fromOpaque(raw).takeUnretainedValue() as String
        if type == (kTISTypeKeyboardInputMode as String) || type == (kTISTypeKeyboardInputMethodWithoutModes as String) {
            return 1
        }
    }
    return 0
}

/// Pastes `text` into the focused field with ⌘V and restores the previous pasteboard.
@_cdecl("sky_paste_text")
public func skyPasteText(_ raw: UnsafePointer<CChar>) -> Int32 {
    let text = String(cString: raw)
    var saved: [[NSPasteboard.PasteboardType: Data]] = []
    DispatchQueue.main.sync {
        let board = NSPasteboard.general
        saved = (board.pasteboardItems ?? []).map { item in
            var copy: [NSPasteboard.PasteboardType: Data] = [:]
            for type in item.types { if let data = item.data(forType: type) { copy[type] = data } }
            return copy
        }
        board.clearContents()
        board.setString(text, forType: .string)
    }
    let source = CGEventSource(stateID: .combinedSessionState)
    guard let down = CGEvent(keyboardEventSource: source, virtualKey: 0x09, keyDown: true),
          let up = CGEvent(keyboardEventSource: source, virtualKey: 0x09, keyDown: false) else { return 0 }
    down.flags = .maskCommand
    up.flags = .maskCommand
    down.post(tap: .cghidEventTap)
    up.post(tap: .cghidEventTap)
    // Give the target app time to read the pasteboard before restoring it.
    Thread.sleep(forTimeInterval: 0.35)
    DispatchQueue.main.sync {
        let board = NSPasteboard.general
        board.clearContents()
        let items = saved.map { copy -> NSPasteboardItem in
            let item = NSPasteboardItem()
            for (type, data) in copy { item.setData(data, forType: type) }
            return item
        }
        if !items.isEmpty { board.writeObjects(items) }
    }
    return 1
}

/// Presses the control named `label` in the app with `bundle` through Accessibility
/// (AXPress), so it works on any display and without moving the pointer. Web-based
/// apps (Teams) only expose their tree after AXManualAccessibility is set.
/// Returns 0 not found, 1 pressed, 2 pressed and the control reports it is selected.
/// out[0], out[1] receive the control's center in global points.
@_cdecl("sky_ax_press")
public func skyAXPress(_ rawBundle: UnsafePointer<CChar>, _ rawLabel: UnsafePointer<CChar>,
                       _ out: UnsafeMutablePointer<Double>) -> Int32 {
    let bundle = String(cString: rawBundle)
    let targets = Set(axTargetsPublic(String(cString: rawLabel)))
    guard AXIsProcessTrusted(), !targets.isEmpty,
          let app = NSRunningApplication.runningApplications(withBundleIdentifier: bundle).first else { return 0 }
    let root = AXUIElementCreateApplication(app.processIdentifier)
    AXUIElementSetMessagingTimeout(root, 0.5)
    _ = AXUIElementSetAttributeValue(root, "AXManualAccessibility" as CFString, kCFBooleanTrue)
    let preferred = ["AXCheckBox": 0, "AXRadioButton": 0, "AXTab": 0, "AXButton": 1, "AXLink": 2, "AXMenuItem": 3]
    var best: (rank: Int, element: AXUIElement)?
    var queue: [(AXUIElement, Int)] = [(root, 0)]
    var visited = 0
    let deadline = Date().addingTimeInterval(1.5)
    while !queue.isEmpty, visited < 8000, Date() < deadline {
        let (element, depth) = queue.removeFirst()
        visited += 1
        if let role = axStringPublic(element, kAXRoleAttribute as String), let rank = preferred[role] {
            let names = [kAXTitleAttribute, kAXDescriptionAttribute].compactMap { axStringPublic(element, $0 as String) }
            if names.map(foldForMatch).contains(where: { targets.contains($0) }), best == nil || rank < best!.rank {
                best = (rank, element)
                if rank == 0 { break }
            }
        }
        guard depth < 40 else { continue }
        var children: CFTypeRef?
        if AXUIElementCopyAttributeValue(element, kAXChildrenAttribute as CFString, &children) == .success,
           let list = children as? [AXUIElement] {
            queue.append(contentsOf: list.prefix(500).map { ($0, depth + 1) })
        }
    }
    guard let element = best?.element else { return 0 }
    if let frame = axFramePublic(element) {
        out[0] = frame.midX
        out[1] = frame.midY
    }
    guard AXUIElementPerformAction(element, kAXPressAction as CFString) == .success else { return 0 }
    for _ in 0..<8 {
        Thread.sleep(forTimeInterval: 0.15)
        var value: CFTypeRef?
        if AXUIElementCopyAttributeValue(element, kAXValueAttribute as CFString, &value) == .success,
           (value as? NSNumber)?.intValue == 1 {
            return 2
        }
    }
    return 1
}

func axTargetsPublic(_ label: String) -> [String] { axTargets(label) }
func axStringPublic(_ element: AXUIElement, _ attribute: String) -> String? { axString(element, attribute) }
func axFramePublic(_ element: AXUIElement) -> CGRect? { axFrame(element) }
