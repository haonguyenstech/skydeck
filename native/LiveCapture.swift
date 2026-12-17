import AppKit
import AVFoundation
import CoreImage
import Foundation
@preconcurrency import ScreenCaptureKit
import UniformTypeIdentifiers

// Event kinds: 10 geometry, 11 PCM, 12 JPEG, 13 media error.
final class ScreenFrames: NSObject, SCStreamOutput, SCStreamDelegate {
    private let context = CIContext()
    private let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)!
    let id: UInt64
    let callback: SkyCallback
    let displayFrame: CGRect
    let redactOwnWindows: Bool

    init(_ id: UInt64, _ callback: @escaping SkyCallback, _ displayFrame: CGRect, _ redactOwnWindows: Bool) {
        self.id = id
        self.callback = callback
        self.displayFrame = displayFrame
        self.redactOwnWindows = redactOwnWindows
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen, sample.isValid, let buffer = sample.imageBuffer else { return }
        var image = CIImage(cvPixelBuffer: buffer)
        if redactOwnWindows {
            let extent = image.extent
            let sx = extent.width / displayFrame.width
            let sy = extent.height / displayFrame.height
            let ownPID = ProcessInfo.processInfo.processIdentifier
            for window in visibleWindows() where window[kCGWindowOwnerPID as String] as? Int32 == ownPID && !isOverlayWindow(window) {
                guard let rect = bounds(of: window)?.intersection(displayFrame), !rect.isEmpty else { continue }
                let area = CGRect(x: extent.minX + (rect.minX - displayFrame.minX) * sx,
                                  y: extent.minY + (displayFrame.maxY - rect.maxY) * sy,
                                  width: rect.width * sx, height: rect.height * sy)
                image = CIImage(color: .black).cropped(to: area).composited(over: image)
            }
        }
        guard let jpg = context.jpegRepresentation(of: image, colorSpace: colorSpace,
              options: [CIImageRepresentationOption(rawValue: kCGImageDestinationLossyCompressionQuality as String): 0.66])
        else { return }
        emit(callback, id, 12, jpg.base64EncodedString())
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        emit(callback, id, 13, "Screen sharing stopped: \(error.localizedDescription)")
    }
}

final class PCMEncoder {
    let converter: AVAudioConverter
    let output: AVAudioFormat
    let rateRatio: Double
    var chunk = Data()

    init?(input: AVAudioFormat) {
        guard input.sampleRate > 0, input.channelCount > 0,
              let format = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16000, channels: 1, interleaved: true),
              let converter = AVAudioConverter(from: input, to: format) else { return nil }
        self.converter = converter
        self.output = format
        self.rateRatio = format.sampleRate / input.sampleRate
    }

    func consume(_ input: AVAudioPCMBuffer) -> String? {
        let capacity = AVAudioFrameCount(ceil(Double(input.frameLength) * rateRatio)) + 32
        guard let pcm = AVAudioPCMBuffer(pcmFormat: output, frameCapacity: capacity) else { return nil }
        var source: AVAudioPCMBuffer? = input
        let status = converter.convert(to: pcm, error: nil) { _, inputStatus in
            guard let buffer = source else {
                inputStatus.pointee = .noDataNow
                return nil
            }
            source = nil
            inputStatus.pointee = .haveData
            return buffer
        }
        guard status != .error, let samples = pcm.int16ChannelData?[0], pcm.frameLength > 0 else { return nil }
        chunk.append(Data(bytes: samples, count: Int(pcm.frameLength) * 2))
        guard chunk.count >= 1920 else { return nil } // about 60 ms per WebSocket message
        let packet = chunk.base64EncodedString()
        chunk.removeAll(keepingCapacity: true)
        return packet
    }
}

@MainActor
final class LiveCapture: NSObject {
    static var current: LiveCapture?
    let id: UInt64
    let callback: SkyCallback
    let engine = AVAudioEngine()
    var screen: ScreenFrames?
    var stream: SCStream?
    var waitingForPicker = false
    var tapped = false
    /// Display currently streamed. With a system grant the stream follows the display of
    /// the focused app, so apps on a secondary monitor stay visible to the model.
    var displayID: UInt32 = 0
    var follows = false
    var switching = false
    var focusTimer: Timer?

    init(id: UInt64, callback: @escaping SkyCallback) {
        self.id = id
        self.callback = callback
    }

    func start() async {
        if CGPreflightScreenCaptureAccess() {
            emit(callback, id, 14, "Opening the granted screen access…")
            if let content = try? await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true),
               let display = content.displays.first(where: { $0.displayID == LiveCapture.workingDisplay() })
                   ?? content.displays.first(where: { $0.displayID == CGMainDisplayID() }),
               LiveCapture.current === self {
                let filter = SCContentFilter(display: display, excludingApplications: content.applications.filter {
                    $0.processID == ProcessInfo.processInfo.processIdentifier
                }, exceptingWindows: [])
                await startCapture(filter, displayID: display.displayID, redactOwnWindows: false)
                return
            }
        }
        guard LiveCapture.current === self else { return }
        if #available(macOS 15.2, *) {
            presentPicker()
        } else {
            fail("Open System Settings → Screen & System Audio Recording and add the current Skydeck.app.")
        }
    }

    func presentPicker() {
        let picker = SCContentSharingPicker.shared
        var config = SCContentSharingPickerConfiguration()
        config.allowedPickerModes = [.singleDisplay]
        config.allowsChangingSelectedContent = false
        if let bundle = Bundle.main.bundleIdentifier {
            config.excludedBundleIDs = [bundle]
        }
        picker.maximumStreamCount = 1
        picker.configuration = config
        picker.add(self)
        waitingForPicker = true
        picker.isActive = true
        emit(callback, id, 14, "Choose a screen in the macOS sharing dialog.")
        picker.present(using: .display)
    }

    func startCapture(_ filter: SCContentFilter, displayID: UInt32, redactOwnWindows: Bool) async {
        emit(callback, id, 14, "Requesting microphone access and starting the screen stream…")
        let permitted = await AVCaptureDevice.requestAccess(for: .audio)
        guard LiveCapture.current === self else { return }
        guard permitted else {
            fail("Allow Skydeck to use the Microphone in System Settings.")
            return
        }
        let rect = CGDisplayBounds(displayID)
        guard !rect.isEmpty, CGDisplayIsActive(displayID) != 0 else {
            fail("The selected display is no longer connected.")
            return
        }
        do {
            let config = LiveCapture.configuration(for: rect)
            let geometry = try LiveCapture.geometry(displayID, rect)
            let screen = ScreenFrames(id, callback, rect, redactOwnWindows)
            self.screen = screen
            let stream = SCStream(filter: filter, configuration: config, delegate: screen)
            try stream.addStreamOutput(screen, type: .screen, sampleHandlerQueue: DispatchQueue(label: "skydeck.screen"))
            self.stream = stream
            try await stream.startCapture()
            guard LiveCapture.current === self else {
                try? await stream.stopCapture()
                return
            }
            let input = engine.inputNode
            let format = input.outputFormat(forBus: 0)
            guard let encoder = PCMEncoder(input: format) else {
                fail("Couldn't read the microphone format.")
                return
            }
            input.installTap(onBus: 0, bufferSize: 2048, format: format) { [id, callback] sample, _ in
                if let packet = encoder.consume(sample) { emit(callback, id, 11, packet) }
            }
            tapped = true
            engine.prepare()
            try engine.start()
            emit(callback, id, 10, String(decoding: geometry, as: UTF8.self))
            self.displayID = displayID
            follows = !redactOwnWindows
            if follows {
                focusTimer = Timer.scheduledTimer(withTimeInterval: 0.7, repeats: true) { _ in
                    MainActor.assumeIsolated { LiveCapture.current?.followFocus() }
                }
            }
        } catch {
            guard LiveCapture.current === self else { return }
            if !redactOwnWindows, #available(macOS 15.2, *), !CGPreflightScreenCaptureAccess() {
                stop()
                presentPicker()
            } else {
                fail("Couldn't start the screen or microphone stream: \(error.localizedDescription)")
            }
        }
    }

    static func configuration(for rect: CGRect) -> SCStreamConfiguration {
        let config = SCStreamConfiguration()
        let scale = min(1.0, 1280.0 / rect.width)
        config.width = max(2, Int(rect.width * scale))
        config.height = max(2, Int(rect.height * scale))
        // 2 fps cap; SCStream only delivers when the screen changes, so idle costs nothing.
        config.minimumFrameInterval = CMTime(value: 1, timescale: 2)
        config.queueDepth = 3
        config.showsCursor = true
        config.pixelFormat = kCVPixelFormatType_32BGRA
        return config
    }

    static func geometry(_ displayID: UInt32, _ rect: CGRect) throws -> Data {
        try JSONSerialization.data(withJSONObject: [
            "id": displayID, "x": rect.minX, "y": rect.minY,
            "width": rect.width, "height": rect.height
        ])
    }

    /// Display holding the focused app's main window, else the one under the pointer.
    static func workingDisplay() -> UInt32? {
        let own = ProcessInfo.processInfo.processIdentifier
        var point: CGPoint?
        if let app = NSWorkspace.shared.frontmostApplication, app.processIdentifier != own,
           let window = visibleWindows().first(where: { item in
               guard item[kCGWindowOwnerPID as String] as? Int32 == app.processIdentifier,
                     item[kCGWindowLayer as String] as? Int == 0,
                     let rect = bounds(of: item) else { return false }
               return rect.width >= 120 && rect.height >= 80
           }),
           let rect = bounds(of: window) {
            point = CGPoint(x: rect.midX, y: rect.midY)
        }
        let target = point ?? CGEvent(source: nil)?.location ?? .zero
        var ids = [CGDirectDisplayID](repeating: 0, count: 8)
        var count: UInt32 = 0
        guard CGGetDisplaysWithPoint(target, 8, &ids, &count) == .success, count > 0 else { return nil }
        return ids[0]
    }

    func followFocus() {
        guard follows, !switching, stream != nil,
              let next = LiveCapture.workingDisplay(), next != displayID else { return }
        switching = true
        Task { await switchDisplay(to: next) }
    }

    func switchDisplay(to next: UInt32) async {
        defer { switching = false }
        guard let content = try? await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true),
              let display = content.displays.first(where: { $0.displayID == next }),
              LiveCapture.current === self, stream != nil else { return }
        let rect = CGDisplayBounds(next)
        let filter = SCContentFilter(display: display, excludingApplications: content.applications.filter {
            $0.processID == ProcessInfo.processInfo.processIdentifier
        }, exceptingWindows: [])
        do {
            let screen = ScreenFrames(id, callback, rect, false)
            let fresh = SCStream(filter: filter, configuration: LiveCapture.configuration(for: rect), delegate: screen)
            try fresh.addStreamOutput(screen, type: .screen, sampleHandlerQueue: DispatchQueue(label: "skydeck.screen"))
            try await fresh.startCapture()
            guard LiveCapture.current === self else {
                try? await fresh.stopCapture()
                return
            }
            let old = stream
            stream = fresh
            self.screen = screen
            displayID = next
            emit(callback, id, 10, String(decoding: try LiveCapture.geometry(next, rect), as: UTF8.self))
            try? await old?.stopCapture()
        } catch {
            emit(callback, id, 14, "Couldn't switch to the active display: \(error.localizedDescription)")
        }
    }

    func stop() {
        focusTimer?.invalidate()
        focusTimer = nil
        follows = false
        let picker = SCContentSharingPicker.shared
        picker.remove(self)
        picker.isActive = false
        waitingForPicker = false
        if tapped {
            engine.inputNode.removeTap(onBus: 0)
            tapped = false
        }
        engine.stop()
        if let stream {
            self.stream = nil
            Task { try? await stream.stopCapture() }
        }
    }

    func fail(_ reason: String) {
        stop()
        LiveCapture.current = nil
        emit(callback, id, 13, reason)
    }
}

extension LiveCapture: SCContentSharingPickerObserver {
    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
        DispatchQueue.main.async { [weak self] in
            guard let self, LiveCapture.current === self, self.waitingForPicker else { return }
            self.fail("Screen sharing was canceled. Click Start Live to choose again.")
        }
    }

    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker,
                                         didUpdateWith filter: SCContentFilter, for stream: SCStream?) {
        DispatchQueue.main.async { [weak self] in
            guard let self, LiveCapture.current === self, self.waitingForPicker else { return }
            self.waitingForPicker = false
            guard #available(macOS 15.2, *), let display = filter.includedDisplays.first else {
                self.fail("Choose a screen so Skydeck can locate the cursor.")
                return
            }
            Task { await self.startCapture(filter, displayID: display.displayID, redactOwnWindows: true) }
        }
    }

    nonisolated func contentSharingPickerStartDidFailWithError(_ error: Error) {
        DispatchQueue.main.async { [weak self] in
            guard let self, LiveCapture.current === self, self.waitingForPicker else { return }
            self.fail("Couldn't open the sharing dialog: \(error.localizedDescription)")
        }
    }
}

@_cdecl("sky_live_start")
public func skyLiveStart(_ id: UInt64, _ callback: @escaping SkyCallback) {
    DispatchQueue.main.async {
        LiveCapture.current?.stop()
        let capture = LiveCapture(id: id, callback: callback)
        LiveCapture.current = capture
        Task { await capture.start() }
    }
}

@_cdecl("sky_live_stop")
public func skyLiveStop(_ id: UInt64) {
    DispatchQueue.main.async {
        guard let capture = LiveCapture.current, capture.id == id else { return }
        LiveCapture.current = nil
        capture.stop()
    }
}

@_cdecl("sky_live_point")
public func skyLivePoint(_ displayID: UInt32, _ x: Double, _ y: Double) -> Int32 {
    guard CGDisplayIsActive(displayID) != 0, CGDisplayBounds(displayID).contains(CGPoint(x: x, y: y)) else { return 0 }
    // The shared feed omits Skydeck. Never click through its own toolbar.
    let blocked = visibleWindows().contains { item in
        item[kCGWindowOwnerPID as String] as? Int32 == ProcessInfo.processInfo.processIdentifier
            && !isOverlayWindow(item)
            && bounds(of: item)?.contains(CGPoint(x: x, y: y)) == true
    }
    return blocked ? 0 : 1
}

@_cdecl("sky_teams_surface")
public func skyTeamsSurface(_ callback: @escaping SkyCallback) {
    let bundle = "com.microsoft.teams2"
    guard let app = NSRunningApplication.runningApplications(withBundleIdentifier: bundle).first else {
        emit(callback, 0, 15, "{}")
        return
    }
    let teamsWindow = visibleWindows().first { item in
        guard item[kCGWindowOwnerPID as String] as? Int32 == app.processIdentifier,
              item[kCGWindowLayer as String] as? Int == 0,
              let rect = bounds(of: item) else { return false }
        return rect.width >= 420 && rect.height >= 320
    }
    guard let teamsWindow, let frame = bounds(of: teamsWindow),
          let number = teamsWindow[kCGWindowNumber as String] as? UInt32 else {
        emit(callback, 0, 15, "{}")
        return
    }
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier == app.processIdentifier
    let data: [String: Any] = ["id": number, "x": frame.minX, "y": frame.minY,
                               "width": frame.width, "height": frame.height, "front": front]
    guard let json = try? JSONSerialization.data(withJSONObject: data) else { return }
    emit(callback, 0, 15, String(decoding: json, as: UTF8.self))
}

/// Click-through overlay windows (agent cursor, screen glow) are never shared and must
/// neither be redacted from frames nor block clicks.
func isOverlayWindow(_ item: [String: Any]) -> Bool {
    (item[kCGWindowSharingState as String] as? Int) == 0
        || (item[kCGWindowName as String] as? String) == "Skydeck Overlay"
}
