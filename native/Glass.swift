import AppKit
import AVFoundation
import Carbon.HIToolbox
import QuartzCore
import SwiftUI

// Native "glass" shell for Skydeck: a floating composer, an orb that reacts to the
// microphone, an agent cursor that flies to every click and a glowing screen rim
// while the agent works. Rust owns all logic; this file only renders state and
// reports user intents back as JSON.

public typealias SkyIntentCallback = @convention(c) (UnsafePointer<CChar>) -> Void

final class GlassRuntime: @unchecked Sendable {
    static let shared = GlassRuntime()
    private let lock = NSLock()
    private var _callback: SkyIntentCallback?
    private var _running = false

    var running: Bool { lock.withLock { _running } }
    var callback: SkyIntentCallback? { lock.withLock { _callback } }

    func start(_ callback: @escaping SkyIntentCallback) {
        lock.withLock {
            _callback = callback
            _running = true
        }
    }
}

// MARK: - Typography

/// Google Sans Flex, the family the AI Form Filler UI uses. Bundled in
/// Contents/Resources/Fonts and registered for this process; falls back to SF Rounded.
enum SkyType {
    static let family = "Google Sans Flex"
    nonisolated(unsafe) static var available = false

    static func register() {
        if NSFont(name: "GoogleSansFlex-Regular", size: 12) != nil || NSFontManager.shared.availableMembers(ofFontFamily: family) != nil {
            available = true
            return
        }
        guard let url = Bundle.main.resourceURL?.appendingPathComponent("Fonts/GoogleSansFlex.ttf"),
              FileManager.default.fileExists(atPath: url.path) else { return }
        available = CTFontManagerRegisterFontsForURL(url as CFURL, .process, nil)
            || NSFontManager.shared.availableMembers(ofFontFamily: family) != nil
    }
}

extension Font {
    static func sky(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
        SkyType.available ? .custom(SkyType.family, size: size).weight(weight)
            : .system(size: size, weight: weight, design: .rounded)
    }
}

func sendIntent(_ payload: [String: Any]) {
    guard let callback = GlassRuntime.shared.callback,
          let data = try? JSONSerialization.data(withJSONObject: payload) else { return }
    String(decoding: data, as: UTF8.self).withCString { callback($0) }
}

@_cdecl("sky_ui_run")
public func skyUIRun(_ callback: @escaping SkyIntentCallback) {
    GlassRuntime.shared.start(callback)
    SkyType.register()
    MainActor.assumeIsolated {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let delegate = GlassAppDelegate()
        GlassAppDelegate.shared = delegate
        app.delegate = delegate
        app.run()
    }
}

@_cdecl("sky_ui_state")
public func skyUIState(_ json: UnsafePointer<CChar>) {
    let data = Data(String(cString: json).utf8)
    DispatchQueue.main.async {
        MainActor.assumeIsolated { DeckModel.shared.apply(data) }
    }
}

/// kind: 0 fly to point, 1 click, 2 scroll up, 3 scroll down, 4 press and hold a mouse
/// button, 5 release it, 6 fly while dragging (slower, steady). Returns how long the
/// caller should wait for the flight to land (0 when no UI is running).
@_cdecl("sky_ui_pointer")
public func skyUIPointer(_ x: Double, _ y: Double, _ kind: Int32, _ label: UnsafePointer<CChar>?) -> Int32 {
    guard GlassRuntime.shared.running else { return 0 }
    let text = label.map { String(cString: $0) } ?? ""
    let target = CGPoint(x: x, y: y)
    var duration = 0.0
    if kind == 0 || kind == 6 {
        let current = CGEvent(source: nil)?.location ?? target
        let distance = hypot(target.x - current.x, target.y - current.y)
        duration = kind == 6 ? min(1.1, 0.35 + Double(distance) / 1400) : min(0.62, 0.3 + Double(distance) / 3000)
    }
    DispatchQueue.main.async {
        MainActor.assumeIsolated {
            AgentCursor.shared.handle(cgPoint: target, kind: kind, label: text, duration: duration)
        }
    }
    return Int32(duration * 1000)
}

// MARK: - App

@MainActor
final class GlassAppDelegate: NSObject, NSApplicationDelegate {
    static var shared: GlassAppDelegate?
    var composer: ComposerController?
    var overlay: OverlayController?
    var keyMonitor: Any?

    func applicationDidFinishLaunching(_ notification: Notification) {
        overlay = OverlayController()
        OverlayController.shared = overlay
        composer = ComposerController()
        ComposerController.shared = composer
        composer?.show(focus: false)
        HotKeys.install()
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            if event.modifierFlags.contains(.command), event.charactersIgnoringModifiers == "," {
                MainActor.assumeIsolated { SettingsWindow.show() }
                return nil
            }
            // Keys typed in the settings window belong to it.
            if MainActor.assumeIsolated({ event.window === SettingsWindow.shared?.window }) { return event }
            guard event.keyCode == UInt16(kVK_Escape) else { return event }
            MainActor.assumeIsolated {
                let model = DeckModel.shared
                if model.showMenu {
                    withAnimation(.spring(response: 0.35, dampingFraction: 0.86)) { model.showMenu = false }
                } else if model.active {
                    sendIntent(["type": "stop"])
                } else {
                    ComposerController.shared?.toggle()
                }
            }
            return nil
        }
        sendIntent(["type": "ready"])
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        sendIntent(["type": "quit"])
        return .terminateCancel
    }
}

enum HotKeys {
    static var refs: [EventHotKeyRef?] = []

    @MainActor
    static func install() {
        var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(GetApplicationEventTarget(), { _, event, _ in
            var id = EventHotKeyID()
            GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
                              nil, MemoryLayout<EventHotKeyID>.size, nil, &id)
            let which = id.id
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    switch which {
                    case 1: ComposerController.shared?.toggle()
                    case 3: Review.finish(1)
                    case 4: Review.finish(0)
                    default: sendIntent(["type": "stop"])
                    }
                }
            }
            return noErr
        }, 1, &spec, nil, nil)
        let signature = OSType(0x534B_4443) // SKDC
        for (id, key, modifiers) in [(UInt32(1), kVK_Space, optionKey), (UInt32(2), kVK_ANSI_Period, cmdKey | shiftKey)] {
            var ref: EventHotKeyRef?
            RegisterEventHotKey(UInt32(key), UInt32(modifiers), EventHotKeyID(signature: signature, id: id),
                                GetApplicationEventTarget(), 0, &ref)
            refs.append(ref)
        }
    }

    /// Tab and Esc are claimed globally only while a review is on screen.
    static var reviewRefs: [EventHotKeyRef?] = []

    @MainActor
    static func claimReviewKeys(_ claim: Bool) {
        reviewRefs.forEach { if let ref = $0 { UnregisterEventHotKey(ref) } }
        reviewRefs.removeAll()
        guard claim else { return }
        let signature = OSType(0x534B_4443)
        for (id, key) in [(UInt32(3), kVK_Tab), (UInt32(4), kVK_Escape)] {
            var ref: EventHotKeyRef?
            RegisterEventHotKey(UInt32(key), 0, EventHotKeyID(signature: signature, id: id),
                                GetApplicationEventTarget(), 0, &ref)
            reviewRefs.append(ref)
        }
    }
}

// MARK: - Review (confirm before a consequential action)

/// Blocks the calling (non-main) thread while a countdown asks the user to wait, act now
/// (Tab) or cancel (Esc). Returns 1 acted now, 2 countdown expired, 0 cancelled,
/// -1 without the glass UI.
enum Review {
    private static let lock = NSLock()
    nonisolated(unsafe) private static var semaphore: DispatchSemaphore?
    nonisolated(unsafe) private static var result: Int32 = 2

    static func run(label: String, milliseconds: Int, point: CGPoint?) -> Int32 {
        guard GlassRuntime.shared.running, !Thread.isMainThread else { return -1 }
        let wait = DispatchSemaphore(value: 0)
        lock.withLock { semaphore = wait; result = 2 }
        let seconds = Double(min(max(milliseconds, 1500), 15000)) / 1000
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                if let point { AgentCursor.shared.handle(cgPoint: point, kind: 0, label: "About to \(label)", duration: 0.45) }
                withAnimation(.spring(response: 0.45, dampingFraction: 0.8)) {
                    DeckModel.shared.review = DeckModel.ReviewState(label: label, start: Date(), seconds: seconds)
                }
                ComposerController.shared?.show(focus: false)
                HotKeys.claimReviewKeys(true)
            }
        }
        _ = wait.wait(timeout: .now() + seconds)
        let outcome = lock.withLock { () -> Int32 in semaphore = nil; return result }
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                HotKeys.claimReviewKeys(false)
                withAnimation(.spring(response: 0.4, dampingFraction: 0.85)) { DeckModel.shared.review = nil }
            }
        }
        return outcome
    }

    static func finish(_ value: Int32) {
        lock.withLock {
            guard let semaphore else { return }
            result = value
            semaphore.signal()
            self.semaphore = nil
        }
    }
}

@_cdecl("sky_ui_review")
public func skyUIReview(_ label: UnsafePointer<CChar>, _ milliseconds: Int32, _ x: Double, _ y: Double) -> Int32 {
    let point = x.isFinite && y.isFinite && x >= 0 ? CGPoint(x: x, y: y) : nil
    return Review.run(label: String(cString: label), milliseconds: Int(milliseconds), point: point)
}

// MARK: - Model

@MainActor
final class DeckModel: ObservableObject {
    static let shared = DeckModel()

    @Published var mode = "live"
    @Published var phase = "idle"
    @Published var status = ""
    @Published var you = ""
    @Published var reply = ""
    @Published var action = ""
    @Published var actionState = ""
    @Published var error = ""
    @Published var metrics = ""
    @Published var active = false
    @Published var english = false
    @Published var provider = "openai"
    @Published var draft = ""
    @Published var showMenu = false
    @Published var focusToken = 0
    @Published var review: ReviewState?
    @Published var keys: [String: KeyInfo?] = [:]
    @Published var keyTests: [String: String] = [:]
    var level = 0.0

    struct KeyInfo: Equatable {
        var source: String
        var hint: String
        var own: Bool
        var value: String
    }

    struct ReviewState: Equatable {
        var label: String
        var start: Date
        var seconds: Double
    }

    var hasActivity: Bool { !you.isEmpty || !reply.isEmpty || !action.isEmpty || !error.isEmpty }

    func apply(_ data: Data) {
        guard let json = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else { return }
        func text(_ key: String) -> String { json[key] as? String ?? "" }
        level = json["level"] as? Double ?? 0
        let newPhase = text("phase")
        let changed = newPhase != phase
        withAnimation(.spring(response: 0.5, dampingFraction: 0.84)) {
            assign(\.mode, text("mode"))
            assign(\.phase, newPhase)
            assign(\.status, text("status"))
            assign(\.you, text("you"))
            assign(\.action, text("action"))
            assign(\.actionState, text("action_state"))
            assign(\.error, text("error"))
            assign(\.metrics, text("metrics"))
            assign(\.active, json["active"] as? Bool ?? false)
            assign(\.english, json["english"] as? Bool ?? false)
            assign(\.provider, json["provider"] as? String ?? "openai")
            if let keys = json["keys"] as? [String: Any] {
                var parsed: [String: KeyInfo?] = [:]
                for (id, value) in keys {
                    if let entry = value as? [String: Any] {
                        parsed[id] = KeyInfo(source: entry["source"] as? String ?? "",
                                             hint: entry["hint"] as? String ?? "", own: entry["own"] as? Bool ?? false,
                                             value: entry["value"] as? String ?? "")
                    }
                }
                assign(\.keys, parsed)
            }
            assign(\.keyTests, json["key_tests"] as? [String: String] ?? [:])
        }
        withAnimation(.easeOut(duration: 0.18)) { assign(\.reply, text("reply")) }
        if changed { OverlayController.shared?.apply(phase: newPhase) }
    }

    private func assign<T: Equatable>(_ path: ReferenceWritableKeyPath<DeckModel, T>, _ value: T) {
        if self[keyPath: path] != value { self[keyPath: path] = value }
    }

    func submit() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        sendIntent(["type": "submit", "text": text])
        withAnimation(.spring(response: 0.4, dampingFraction: 0.8)) { draft = "" }
    }
}

final class LevelMeter {
    static let shared = LevelMeter()
    var value = 0.0
    private var last = Date()

    func step(target: Double, now: Date) -> Double {
        let dt = min(0.1, max(0, now.timeIntervalSince(last)))
        last = now
        let rate = target > value ? 22.0 : 5.0
        value += (target - value) * min(1, rate * dt)
        return value
    }
}

@MainActor
func phaseEnergy(_ phase: String, level: Double, time: Double) -> Double {
    switch phase {
    case "hearing", "listening": return level
    case "thinking": return 0.22 + 0.12 * sin(time * 4)
    case "acting": return 0.45 + 0.15 * sin(time * 7)
    case "speaking": return 0.3 + 0.2 * abs(sin(time * 5.3))
    case "connecting", "stopping": return 0.12 + 0.08 * sin(time * 3)
    default: return 0
    }
}

func rgb(_ r: Double, _ g: Double, _ b: Double) -> Color { Color(red: r, green: g, blue: b) }

func palette(_ phase: String) -> [Color] {
    switch phase {
    case "listening": return [rgb(0.35, 0.78, 1), rgb(0.42, 0.5, 1), rgb(0.62, 0.42, 1)]
    case "hearing": return [rgb(0.3, 0.86, 1), rgb(0.6, 0.4, 1), rgb(1, 0.42, 0.7)]
    case "thinking": return [rgb(0.62, 0.4, 1), rgb(1, 0.45, 0.72), rgb(1, 0.72, 0.3)]
    case "acting": return [rgb(1, 0.68, 0.22), rgb(1, 0.4, 0.6), rgb(0.35, 0.8, 1)]
    case "speaking": return [rgb(0.28, 0.9, 0.75), rgb(0.35, 0.7, 1), rgb(0.55, 0.5, 1)]
    case "error": return [rgb(1, 0.33, 0.3), rgb(1, 0.58, 0.3), rgb(0.92, 0.3, 0.5)]
    case "connecting", "stopping": return [rgb(0.58, 0.7, 0.88), rgb(0.5, 0.6, 0.95), rgb(0.7, 0.62, 0.95)]
    default: return [rgb(0.45, 0.75, 1), rgb(0.6, 0.55, 1), rgb(0.86, 0.6, 1)]
    }
}

func spin(_ phase: String) -> Double {
    switch phase {
    case "listening": return 0.5
    case "hearing": return 0.95
    case "thinking": return 1.7
    case "acting": return 2.5
    case "speaking": return 1.1
    case "connecting", "stopping": return 1.3
    case "error": return 0.1
    default: return 0.22
    }
}

// MARK: - Glass helpers

struct GlassSurface<S: Shape>: ViewModifier {
    var shape: S
    var tint: Color?
    var interactive = false

    func body(content: Content) -> some View {
        if #available(macOS 26.0, *) {
            content.glassEffect(glass, in: shape)
        } else {
            content
                .background(.regularMaterial, in: shape)
                .overlay(shape.stroke(Color.white.opacity(0.24), lineWidth: 0.6))
                .background(shape.fill(tint ?? .clear).opacity(0.35))
                .shadow(color: .black.opacity(0.2), radius: 16, y: 7)
        }
    }

    @available(macOS 26.0, *)
    var glass: Glass {
        var glass = Glass.regular
        if let tint { glass = glass.tint(tint) }
        if interactive { glass = glass.interactive() }
        return glass
    }
}

extension View {
    func glass<S: Shape>(_ shape: S, tint: Color? = nil, interactive: Bool = false) -> some View {
        modifier(GlassSurface(shape: shape, tint: tint, interactive: interactive))
    }
}

struct GlassGroup<Content: View>: View {
    var spacing: CGFloat
    @ViewBuilder var content: Content

    var body: some View {
        if #available(macOS 26.0, *) {
            GlassEffectContainer(spacing: spacing) { content }
        } else {
            content
        }
    }
}

struct PressableStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.88 : 1)
            .animation(.spring(response: 0.22, dampingFraction: 0.6), value: configuration.isPressed)
    }
}

struct RoundIcon: View {
    var symbol: String
    var tint: Color?
    var foreground: Color = .primary
    var size: CGFloat = 32
    var help: String
    var action: () -> Void
    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: size * 0.42, weight: .semibold))
                .foregroundStyle(foreground)
                .contentTransition(.symbolEffect(.replace))
                .frame(width: size, height: size)
                .contentShape(Circle())
                .background(Circle().fill(Color.white.opacity(hovering ? 0.1 : 0)))
                .glass(Circle(), tint: tint, interactive: true)
                .symbolEffect(.bounce, value: hovering)
        }
        .buttonStyle(PressableStyle())
        .help(help)
        .onHover { inside in withAnimation(.spring(response: 0.3, dampingFraction: 0.7)) { hovering = inside } }
    }
}

struct Shimmer: ViewModifier {
    var active: Bool

    func body(content: Content) -> some View {
        if active {
            TimelineView(.animation(minimumInterval: 1 / 40)) { timeline in
                let t = timeline.date.timeIntervalSinceReferenceDate
                let x = CGFloat((t * 0.75).truncatingRemainder(dividingBy: 1)) * 2.4 - 0.7
                content.overlay(
                    LinearGradient(colors: [.clear, .white.opacity(0.75), .clear],
                                   startPoint: UnitPoint(x: x - 0.25, y: 0.5),
                                   endPoint: UnitPoint(x: x + 0.25, y: 0.5))
                        .blendMode(.plusLighter)
                        .mask(content)
                )
            }
        } else {
            content
        }
    }
}

// MARK: - Orb & waveform

struct OrbView: View {
    var phase: String
    @ObservedObject private var model = DeckModel.shared

    var body: some View {
        let calm = phase == "idle" || phase == "error"
        // Idle: one static frame (no timer). Active: 30 fps is plenty for a 34 pt orb.
        TimelineView(.animation(minimumInterval: 1 / 30, paused: calm)) { timeline in
            Canvas { context, size in
                let now = timeline.date
                let t = now.timeIntervalSinceReferenceDate
                let energy = LevelMeter.shared.step(target: phaseEnergy(phase, level: model.level, time: t), now: now)
                let colors = palette(phase)
                let center = CGPoint(x: size.width / 2, y: size.height / 2)
                let radius = min(size.width, size.height) / 2
                let petals = 5
                let rotation = t * spin(phase)

                func drawPetals(_ ctx: inout GraphicsContext, opacity: Double, scale: Double) {
                    for index in 0..<petals {
                        let i = Double(index)
                        let angle = rotation + i * 2 * .pi / Double(petals) + 0.25 * sin(t * 0.9 + i)
                        let length = radius * scale * (0.58 + 0.14 * sin(t * 2.1 + i * 1.7) + 0.42 * energy)
                        let width = radius * scale * (0.46 + 0.1 * cos(t * 1.6 + i))
                        var petal = ctx
                        petal.translateBy(x: center.x, y: center.y)
                        petal.rotate(by: .radians(angle))
                        let rect = CGRect(x: -radius * 0.08, y: -width / 2, width: length, height: width)
                        petal.fill(Path(ellipseIn: rect), with: .color(colors[index % colors.count].opacity(opacity)))
                    }
                }

                context.drawLayer { glow in
                    glow.addFilter(.blur(radius: radius * 0.32))
                    drawPetals(&glow, opacity: 0.9, scale: 1.08)
                }
                context.drawLayer { crisp in
                    crisp.blendMode = .plusLighter
                    drawPetals(&crisp, opacity: 0.55, scale: 0.92)
                }
                let core = radius * (0.24 + 0.1 * energy)
                context.fill(Path(ellipseIn: CGRect(x: center.x - core, y: center.y - core, width: core * 2, height: core * 2)),
                             with: .radialGradient(Gradient(colors: [.white, .white.opacity(0.0)]),
                                                   center: center, startRadius: 0, endRadius: core * 1.4))
            }
            .drawingGroup() // Blur filters run on the GPU instead of CoreGraphics.
        }
        .scaleEffect(phase == "error" ? 0.92 : 1)
        .modifier(Shake(amount: phase == "error" ? 1 : 0))
        .animation(.spring(response: 0.35, dampingFraction: 0.3), value: phase == "error")
    }
}

struct Shake: GeometryEffect {
    var amount: CGFloat
    var animatableData: CGFloat {
        get { amount }
        set { amount = newValue }
    }

    func effectValue(size: CGSize) -> ProjectionTransform {
        ProjectionTransform(CGAffineTransform(translationX: 4 * sin(amount * .pi * 6), y: 0))
    }
}

struct Waveform: View {
    var phase: String
    @ObservedObject private var model = DeckModel.shared

    var body: some View {
        TimelineView(.animation(minimumInterval: 1 / 30)) { timeline in
            Canvas { context, size in
                let t = timeline.date.timeIntervalSinceReferenceDate
                let energy = LevelMeter.shared.step(target: phaseEnergy(phase, level: model.level, time: t), now: timeline.date)
                let bars = 18
                let gap: CGFloat = 2.4
                let width = (size.width - gap * CGFloat(bars - 1)) / CGFloat(bars)
                let colors = palette(phase)
                for index in 0..<bars {
                    let i = Double(index)
                    let envelope = pow(sin(.pi * (i + 0.5) / Double(bars)), 0.8)
                    let wobble = 0.55 + 0.45 * sin(t * 9 + i * 1.3)
                    let height = max(3, (size.height - 2) * CGFloat(min(1, 0.08 + energy * envelope * wobble * 1.3)))
                    let rect = CGRect(x: CGFloat(index) * (width + gap), y: (size.height - height) / 2, width: width, height: height)
                    let color = colors[index * colors.count / bars]
                    context.fill(Path(roundedRect: rect, cornerRadius: width / 2), with: .color(color.opacity(0.9)))
                }
            }
            .drawingGroup()
        }
    }
}

// MARK: - Composer

struct ComposerRoot: View {
    @State private var appeared = false

    var body: some View {
        ZStack(alignment: .top) {
            ComposerContent()
                .fixedSize()
                .onGeometryChange(for: CGSize.self) { proxy in proxy.size } action: { size in
                    ComposerController.shared?.fit(size)
                }
                .scaleEffect(appeared ? 1 : 0.86, anchor: .top)
                .opacity(appeared ? 1 : 0)
                .offset(y: appeared ? 0 : -18)
                .blur(radius: appeared ? 0 : 8)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .onAppear {
            withAnimation(.spring(response: 0.7, dampingFraction: 0.78).delay(0.05)) { appeared = true }
        }
    }
}

struct ComposerContent: View {
    @ObservedObject private var model = DeckModel.shared
    @FocusState private var focused: Bool
    @State private var hoverBar = false

    private let width: CGFloat = 540
    private var live: Bool { model.mode == "live" }
    private var listening: Bool { ["listening", "hearing"].contains(model.phase) }

    var body: some View {
        GlassGroup(spacing: 12) {
            VStack(spacing: 10) {
                bar
                if let review = model.review {
                    ReviewChip(review: review)
                        .transition(.asymmetric(insertion: .scale(scale: 0.9, anchor: .top).combined(with: .opacity).combined(with: .offset(y: -8)),
                                                removal: .scale(scale: 0.95, anchor: .top).combined(with: .opacity)))
                }
                if model.hasActivity {
                    activity
                        .transition(.asymmetric(insertion: .scale(scale: 0.9, anchor: .top).combined(with: .opacity).combined(with: .offset(y: -10)),
                                                removal: .scale(scale: 0.94, anchor: .top).combined(with: .opacity)))
                }
            }
            .padding(22)
        }
        .onChange(of: model.focusToken) { _, _ in focused = true }
    }

    private var placeholder: String {
        switch model.phase {
        case "connecting": return model.status.isEmpty ? "Connecting…" : model.status
        case "listening": return "Listening — speak or type"
        case "hearing": return "Listening to you…"
        case "thinking": return "Thinking…"
        case "acting": return model.action.isEmpty ? "Working…" : model.action
        case "speaking": return "Skydeck is responding…"
        case "stopping": return "Stopping…"
        default: return live ? "Control your Mac…" : "Type a local command…"
        }
    }

    private var bar: some View {
        HStack(spacing: 10) {
            OrbView(phase: model.phase)
                .frame(width: 34, height: 34)
                .padding(.leading, 2)
                .onTapGesture { sendIntent(["type": "mic"]) }
                .help(live ? "Start / stop Live" : "Speak a command")

            ZStack(alignment: .leading) {
                TextField("", text: $model.draft,
                          prompt: Text(placeholder).foregroundStyle(.secondary))
                    .textFieldStyle(.plain)
                    .font(.sky(15.5, .medium))
                    .focused($focused)
                    .onSubmit { model.submit() }
                    .contentTransition(.opacity)
                    .animation(.easeOut(duration: 0.25), value: placeholder)
            }
            .frame(maxWidth: .infinity)

            if model.active && model.draft.isEmpty && (listening || model.phase == "speaking" || model.phase == "thinking") {
                Waveform(phase: model.phase)
                    .frame(width: 64, height: 22)
                    .transition(.scale(scale: 0.4).combined(with: .opacity))
            }

            HStack(spacing: 7) {
                if !model.draft.isEmpty {
                    RoundIcon(symbol: "arrow.up", tint: .accentColor, foreground: .white, help: "Send (Return)") {
                        model.submit()
                    }
                    .transition(.scale(scale: 0.3).combined(with: .opacity))
                } else if !model.active {
                    RoundIcon(symbol: live ? "waveform" : "mic.fill", tint: nil,
                              help: live ? "Start Live (listen + watch the screen)" : "Speak a command") {
                        sendIntent(["type": "mic"])
                    }
                    .transition(.scale(scale: 0.3).combined(with: .opacity))
                }
                if model.active {
                    RoundIcon(symbol: "stop.fill", tint: rgb(1, 0.3, 0.28).opacity(0.85), foreground: .white,
                              help: "Stop (⌘⇧. or Esc)") {
                        sendIntent(["type": "stop"])
                    }
                    .transition(.scale(scale: 0.3).combined(with: .opacity))
                }
                RoundIcon(symbol: "gearshape", tint: nil, help: "Settings (⌘,)") {
                    SettingsWindow.show()
                }
            }
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 8)
        .frame(width: width)
        .glass(Capsule(), tint: model.active ? palette(model.phase)[0].opacity(0.12) : nil)
        .overlay {
            // Only build the rim when it shows: a hidden (opacity 0) blurred conic stroke
            // was still re-rasterised on the CPU every frame.
            let rim = model.active ? 0.75 : (focused ? 0.35 : (hoverBar ? 0.18 : 0))
            if rim > 0 {
                Capsule()
                    .strokeBorder(AngularGradient(colors: palette(model.phase) + [palette(model.phase)[0]], center: .center),
                                  lineWidth: 1.2)
                    .opacity(rim)
                    .transition(.opacity)
            }
        }
        .shadow(color: palette(model.phase)[1].opacity(model.active ? 0.35 : 0), radius: 18, y: 4)
        // Hover lights the rim instead of scaling: a scaled 540 pt bar shifts its content
        // sideways and breaks alignment with the cards below it.
        .onHover { inside in withAnimation(.easeOut(duration: 0.2)) { hoverBar = inside } }
        .onTapGesture { focused = true }
    }

    private var activity: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !model.you.isEmpty {
                HStack(alignment: .top, spacing: 8) {
                    Image(systemName: "person.wave.2.fill")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .frame(width: 16)
                        .padding(.top, 2)
                    Text(model.you)
                        .font(.sky(13, .regular))
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                        .truncationMode(.head)
                        .contentTransition(.interpolate)
                }
                .transition(.move(edge: .top).combined(with: .opacity))
            }
            if !model.action.isEmpty {
                ActionChip(text: model.action, state: model.actionState, phase: model.phase)
                    .transition(.scale(scale: 0.9, anchor: .leading).combined(with: .opacity))
            }
            if !model.reply.isEmpty {
                Text(model.reply)
                    .font(.sky(14.5, .medium))
                    .lineSpacing(2)
                    .lineLimit(6)
                    .truncationMode(.head)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .transition(.opacity)
            }
            if !model.error.isEmpty {
                SwiftUI.Label(model.error, systemImage: "exclamationmark.triangle.fill")
                    .font(.sky(13, .medium))
                    .foregroundStyle(rgb(1, 0.42, 0.36))
                    .fixedSize(horizontal: false, vertical: true)
                    .transition(.move(edge: .leading).combined(with: .opacity))
            }
            if !model.active {
                HStack {
                    Spacer()
                    Button {
                        sendIntent(["type": "clear"])
                    } label: {
                        SwiftUI.Label("Clear", systemImage: "xmark.circle.fill")
                            .labelStyle(.iconOnly)
                            .foregroundStyle(.tertiary)
                    }
                    .buttonStyle(PressableStyle())
                    .help("Clear activity")
                }
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 13)
        .frame(width: width - 16, alignment: .leading)
        .glass(RoundedRectangle(cornerRadius: 22, style: .continuous))
    }
}

// MARK: - Review chip

struct ReviewChip: View {
    let review: DeckModel.ReviewState

    var body: some View {
        let amber = rgb(1, 0.72, 0.3)
        TimelineView(.animation(minimumInterval: 1 / 20)) { timeline in
            let elapsed = timeline.date.timeIntervalSince(review.start)
            let left = max(0, review.seconds - elapsed)
            HStack(spacing: 12) {
                ZStack {
                    Circle().stroke(Color.white.opacity(0.12), lineWidth: 3)
                    Circle()
                        .trim(from: 0, to: left / review.seconds)
                        .stroke(amber, style: StrokeStyle(lineWidth: 3, lineCap: .round))
                        .rotationEffect(.degrees(-90))
                    Text("\(Int(ceil(left)))")
                        .font(.sky(11, .bold))
                        .monospacedDigit()
                        .contentTransition(.numericText(countsDown: true))
                }
                .frame(width: 28, height: 28)
                VStack(alignment: .leading, spacing: 1) {
                    Text("About to \(review.label)")
                        .font(.sky(13, .semibold))
                        .lineLimit(1)
                    HStack(spacing: 4) {
                        Shortcut(keys: ["Tab"], title: "act now")
                        Shortcut(keys: ["Esc"], title: "cancel")
                    }
                }
                Spacer(minLength: 8)
                Button { Review.finish(0) } label: {
                    Text("Cancel").font(.sky(12, .semibold))
                        .padding(.horizontal, 12).frame(height: 28)
                        .background(Capsule().fill(Color.white.opacity(0.08)))
                }
                .buttonStyle(PressableStyle())
                Button { Review.finish(1) } label: {
                    Text("Act now").font(.sky(12, .semibold))
                        .foregroundStyle(.black)
                        .padding(.horizontal, 12).frame(height: 28)
                        .background(Capsule().fill(amber))
                }
                .buttonStyle(PressableStyle())
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(width: 524)
        .glass(RoundedRectangle(cornerRadius: 20, style: .continuous), tint: amber.opacity(0.1))
        .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).strokeBorder(amber.opacity(0.4), lineWidth: 1))
    }
}

// MARK: - Settings window

struct EngineSwitch: View {
    @ObservedObject var model: DeckModel
    @Namespace private var engineSpace

    var body: some View {
        let items = [("openai", "OpenAI Realtime", "sparkle"), ("gemini", "Gemini Live", "diamond")]
        HStack(spacing: 0) {
            ForEach(items, id: \.0) { item in
                let selected = model.provider == item.0
                Button {
                    guard !selected else { return }
                    withAnimation(.spring(response: 0.38, dampingFraction: 0.8)) { model.provider = item.0 }
                    sendIntent(["type": "provider", "value": item.0])
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: item.2).font(.system(size: 10.5, weight: .bold))
                        Text(item.1).font(.sky(12, .semibold))
                    }
                    .foregroundStyle(selected ? Color.primary : Color.secondary)
                    .frame(maxWidth: .infinity)
                    .frame(height: 30)
                    .background {
                        if selected {
                            Capsule()
                                .fill(Color.white.opacity(0.14))
                                .overlay(Capsule().strokeBorder(Color.white.opacity(0.12), lineWidth: 0.5))
                                .shadow(color: .black.opacity(0.25), radius: 4, y: 1)
                                .matchedGeometryEffect(id: "engine", in: engineSpace)
                        }
                    }
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(3)
        .background(Capsule().fill(Color.black.opacity(0.22)))
        .disabled(model.active)
        .opacity(model.active ? 0.5 : 1)
    }
}

/// API keys Skydeck saves itself, in the login Keychain (service `skydeck-<engine>`).
enum KeyStore {
    private static func base(_ service: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: service,
         kSecAttrAccount as String: "skydeck"]
    }

    static func read(_ service: String) -> String? {
        var query = base(service)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        // Never show a Keychain prompt (e.g. from an unsigned CLI build): just miss.
        query[kSecUseAuthenticationUI as String] = kSecUseAuthenticationUISkip
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    @discardableResult
    static func save(_ service: String, _ value: String, label: String) -> Bool {
        delete(service)
        var item = base(service)
        item[kSecValueData as String] = Data(value.utf8)
        item[kSecAttrLabel as String] = label
        return SecItemAdd(item as CFDictionary, nil) == errSecSuccess
    }

    static func delete(_ service: String) {
        SecItemDelete(base(service) as CFDictionary)
    }
}

@_cdecl("sky_key_get")
public func skyKeyGet(_ service: UnsafePointer<CChar>, _ buffer: UnsafeMutablePointer<UInt8>, _ capacity: Int32) -> Int32 {
    guard let key = KeyStore.read(String(cString: service)) else { return -1 }
    let bytes = Array(key.utf8)
    guard bytes.count <= Int(capacity) else { return -1 }
    bytes.withUnsafeBufferPointer { buffer.update(from: $0.baseAddress!, count: bytes.count) }
    return Int32(bytes.count)
}

enum SettingsTab: String, CaseIterable, Identifiable {
    case general, keys, permissions, shortcuts, logs
    var id: String { rawValue }
    var title: String {
        switch self {
        case .general: return "General"
        case .keys: return "API Keys"
        case .permissions: return "Permissions"
        case .shortcuts: return "Shortcuts"
        case .logs: return "Logs"
        }
    }
    var subtitle: String {
        switch self {
        case .general: return "Work mode, Live engine and readiness."
        case .keys: return "Keys for OpenAI, Gemini and DeepSeek. Stored in the macOS Keychain."
        case .permissions: return "macOS permissions Skydeck needs to see, hear and control your Mac."
        case .shortcuts: return "Shortcuts that work everywhere and in the command bar."
        case .logs: return "Live session logs to review when an action goes wrong."
        }
    }
    var symbol: String {
        switch self {
        case .general: return "slider.horizontal.3"
        case .keys: return "key.horizontal.fill"
        case .permissions: return "lock.shield.fill"
        case .shortcuts: return "command"
        case .logs: return "text.page.badge.magnifyingglass"
        }
    }
}

@MainActor
final class SettingsState: ObservableObject {
    static let shared = SettingsState()
    @Published var tab: SettingsTab = .general
}

@MainActor
final class SettingsWindow: NSObject, NSWindowDelegate {
    static var shared: SettingsWindow?
    let window: NSWindow

    override init() {
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 820, height: 600),
                          styleMask: [.titled, .closable, .miniaturizable, .fullSizeContentView],
                          backing: .buffered, defer: false)
        super.init()
        window.title = "Skydeck Settings"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isMovableByWindowBackground = true
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = .clear
        window.delegate = self
        window.contentView = NSHostingView(rootView: SettingsView())
        window.center()
    }

    static func show(_ tab: SettingsTab? = nil) {
        let controller = shared ?? SettingsWindow()
        shared = controller
        if let tab { SettingsState.shared.tab = tab }
        sendIntent(["type": "settings_opened"])
        NSApp.activate(ignoringOtherApps: true)
        controller.window.makeKeyAndOrderFront(nil)
    }
}

/// Shared look for settings surfaces.
enum Tone {
    static let card = Color.white.opacity(0.045)
    static let line = Color.white.opacity(0.08)
    static let accent = rgb(0.36, 0.58, 1)
    static let good = rgb(0.32, 0.84, 0.56)
    static let warn = rgb(1, 0.72, 0.3)
    static let bad = rgb(1, 0.45, 0.4)
}

struct Card<Content: View>: View {
    var padding: CGFloat = 14
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0) { content }
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(Tone.card))
            .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(Tone.line))
    }
}

struct Pill: View {
    var text: String
    var tint: Color
    var symbol: String? = nil

    var body: some View {
        HStack(spacing: 5) {
            if let symbol {
                Image(systemName: symbol).font(.system(size: 9.5, weight: .bold))
            } else {
                Circle().frame(width: 6, height: 6)
            }
            Text(text).font(.sky(11, .semibold)).lineLimit(1)
        }
        .foregroundStyle(tint)
        .padding(.horizontal, 9).frame(height: 22)
        .background(Capsule().fill(tint.opacity(0.13)))
    }
}

struct SettingsView: View {
    @ObservedObject private var model = DeckModel.shared
    @ObservedObject private var state = SettingsState.shared
    @Namespace private var sidebarSpace

    var body: some View {
        HStack(spacing: 0) {
            sidebar
            Rectangle().fill(Tone.line).frame(width: 1)
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(state.tab.title).font(.sky(24, .bold))
                        Text(state.tab.subtitle).font(.sky(13)).foregroundStyle(.secondary)
                    }
                    .padding(.top, 38)
                    pane
                }
                .padding(.horizontal, 30)
                .padding(.bottom, 30)
                .frame(maxWidth: .infinity, alignment: .leading)
                .id(state.tab)
                .transition(.opacity.combined(with: .offset(y: 8)))
            }
            .scrollIndicators(.never)
        }
        .frame(width: 820, height: 600)
        .background(VisualEffect().ignoresSafeArea())
        .animation(.spring(response: 0.36, dampingFraction: 0.86), value: state.tab)
        .tint(Tone.accent)
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 10) {
                OrbView(phase: model.phase).frame(width: 30, height: 30)
                VStack(alignment: .leading, spacing: 1) {
                    Text("Skydeck").font(.sky(15.5, .bold))
                    Text("Version \(Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "dev")")
                        .font(.sky(11)).foregroundStyle(.secondary)
                }
            }
            .padding(.top, 44)
            .padding(.bottom, 18)
            .padding(.leading, 8)
            ForEach(SettingsTab.allCases) { tab in
                sidebarItem(tab)
            }
            Spacer()
            statusFooter
            Button { sendIntent(["type": "quit"]) } label: {
                HStack(spacing: 8) {
                    Image(systemName: "power").font(.system(size: 11, weight: .bold))
                    Text("Quit Skydeck").font(.sky(12.5, .medium))
                }
                .foregroundStyle(Tone.bad)
                .padding(.horizontal, 10).frame(height: 30)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .padding(.bottom, 14)
        }
        .padding(.horizontal, 12)
        .frame(width: 216)
        .background(Color.black.opacity(0.2))
    }

    private func sidebarItem(_ tab: SettingsTab) -> some View {
        let selected = state.tab == tab
        return Button { state.tab = tab } label: {
            HStack(spacing: 10) {
                Image(systemName: tab.symbol)
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(selected ? Tone.accent : Color.secondary)
                    .frame(width: 20)
                Text(tab.title).font(.sky(13.5, selected ? .semibold : .medium))
                Spacer()
                if attention(tab) { Circle().fill(Tone.warn).frame(width: 7, height: 7) }
            }
            .foregroundStyle(selected ? Color.primary : Color.secondary)
            .padding(.horizontal, 10)
            .frame(height: 34)
            .background {
                if selected {
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(Color.white.opacity(0.09))
                        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(Color.white.opacity(0.06)))
                        .matchedGeometryEffect(id: "tab", in: sidebarSpace)
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private var statusFooter: some View {
        let live = model.active
        return HStack(spacing: 8) {
            Circle().fill(live ? Tone.good : Color.secondary.opacity(0.6)).frame(width: 7, height: 7)
            Text(live ? "Running · \(model.mode == "live" ? "Live" : "Local")" : "Idle")
                .font(.sky(11.5, .medium)).foregroundStyle(.secondary)
        }
        .padding(.horizontal, 10).padding(.bottom, 6)
    }

    private func attention(_ tab: SettingsTab) -> Bool {
        switch tab {
        case .keys:
            let needed = model.mode == "local" ? "deepseek" : model.provider
            return model.keys[needed] == nil
        case .permissions:
            return !CGPreflightScreenCaptureAccess() || !AXIsProcessTrusted()
        default:
            return false
        }
    }

    @ViewBuilder private var pane: some View {
        switch state.tab {
        case .general: GeneralPane(model: model)
        case .keys: KeysPane(model: model)
        case .permissions: PermissionsPane()
        case .shortcuts: ShortcutsPane()
        case .logs: LogsPane()
        }
    }
}

struct VisualEffect: NSViewRepresentable {
    func makeNSView(context: Context) -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.material = .underWindowBackground
        view.blendingMode = .behindWindow
        view.state = .active
        return view
    }
    func updateNSView(_ view: NSVisualEffectView, context: Context) {}
}

struct PaneSection<Content: View>: View {
    var title: String
    var footer: String? = nil
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            Text(title.uppercased())
                .font(.sky(10.5, .bold))
                .tracking(0.9)
                .foregroundStyle(.tertiary)
            content
            if let footer {
                Text(footer).font(.sky(11.5)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// Live permission snapshot, refreshed once a second while a settings pane shows it.
@MainActor
final class PermissionWatch: ObservableObject {
    @Published var screen = CGPreflightScreenCaptureAccess()
    @Published var control = AXIsProcessTrusted()
    @Published var mic = AVCaptureDevice.authorizationStatus(for: .audio) == .authorized
    private var timer: Timer?

    func start() {
        timer?.invalidate()
        timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.refresh() }
        }
    }

    func stop() { timer?.invalidate(); timer = nil }

    func refresh() {
        let screen = CGPreflightScreenCaptureAccess(), control = AXIsProcessTrusted()
        let mic = AVCaptureDevice.authorizationStatus(for: .audio) == .authorized
        if (screen, control, mic) != (self.screen, self.control, self.mic) {
            withAnimation(.spring(response: 0.4, dampingFraction: 0.75)) {
                self.screen = screen; self.control = control; self.mic = mic
            }
        }
    }
}

struct GeneralPane: View {
    @ObservedObject var model: DeckModel
    @StateObject private var permissions = PermissionWatch()

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            PaneSection(title: "Readiness") { readiness }
            PaneSection(title: "Mode", footer: model.active ? "Stop the current session to change mode." : nil) {
                HStack(spacing: 10) {
                    ModeCard(symbol: "waveform", title: "Live", detail: "Speak + watch screen",
                             selected: model.mode == "live", disabled: model.active) {
                        sendIntent(["type": "mode", "value": "live"])
                    }
                    ModeCard(symbol: "keyboard", title: "Local", detail: "Type · DeepSeek",
                             selected: model.mode == "local", disabled: model.active) {
                        sendIntent(["type": "mode", "value": "local"])
                    }
                }
            }
            if model.mode == "live" {
                PaneSection(title: "Live engine", footer: model.provider == "openai"
                            ? "OpenAI Realtime (gpt-realtime): stable, good tool calling, billed per token."
                            : "Gemini Live: cheaper, but the free tier often hits its quota.") {
                    EngineSwitch(model: model)
                }
                .transition(.opacity.combined(with: .move(edge: .top)))
            } else {
                PaneSection(title: "Local") {
                    SettingRow(symbol: "globe", title: "English speech", detail: "Recognize spoken commands in English") {
                        Toggle("", isOn: Binding(get: { model.english }, set: { value in
                            sendIntent(["type": "english", "value": value])
                        }))
                        .toggleStyle(.switch).controlSize(.small).labelsHidden()
                    }
                }
                .transition(.opacity.combined(with: .move(edge: .top)))
            }
        }
        .animation(.spring(response: 0.4, dampingFraction: 0.85), value: model.mode)
        .onAppear { permissions.start() }
        .onDisappear { permissions.stop() }
    }

    private var readiness: some View {
        let engine = model.mode == "local" ? "deepseek" : model.provider
        let names = ["openai": "OpenAI", "gemini": "Gemini", "deepseek": "DeepSeek"]
        let live = model.mode == "live"
        return Card(padding: 4) {
            check("key.horizontal.fill", "\(names[engine] ?? engine) API key", model.keys[engine] != nil, .keys)
            Divider().opacity(0.4).padding(.leading, 44)
            check("rectangle.dashed.badge.record", "Screen Recording", permissions.screen || !live, .permissions,
                  note: live ? nil : "not needed in Local")
            Divider().opacity(0.4).padding(.leading, 44)
            check("cursorarrow.click.2", "Accessibility (control)", permissions.control, .permissions)
            Divider().opacity(0.4).padding(.leading, 44)
            check("mic.fill", "Microphone", permissions.mic, .permissions)
        }
    }

    private func check(_ symbol: String, _ title: String, _ ok: Bool, _ tab: SettingsTab, note: String? = nil) -> some View {
        Button { if !ok { SettingsState.shared.tab = tab } } label: {
            HStack(spacing: 12) {
                Image(systemName: symbol).font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(.secondary).frame(width: 28)
                Text(title).font(.sky(13, .medium))
                if let note { Text(note).font(.sky(11.5)).foregroundStyle(.tertiary) }
                Spacer()
                if ok {
                    Pill(text: "Ready", tint: Tone.good, symbol: "checkmark")
                } else {
                    Pill(text: "Set up", tint: Tone.warn, symbol: "arrow.right")
                }
            }
            .padding(.horizontal, 10).frame(height: 40)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

struct KeysPane: View {
    @ObservedObject var model: DeckModel

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            KeyCard(model: model, id: "openai", title: "OpenAI", symbol: "sparkle",
                    colors: [rgb(0.16, 0.17, 0.2), rgb(0.33, 0.36, 0.42)],
                    purpose: "Live · OpenAI Realtime", placeholder: "sk-proj-…",
                    link: "https://platform.openai.com/api-keys")
            KeyCard(model: model, id: "gemini", title: "Gemini", symbol: "diamond.fill",
                    colors: [rgb(0.26, 0.47, 1), rgb(0.62, 0.42, 1)],
                    purpose: "Live · Gemini Live", placeholder: "AIza…",
                    link: "https://aistudio.google.com/apikey")
            KeyCard(model: model, id: "deepseek", title: "DeepSeek", symbol: "cpu",
                    colors: [rgb(0.18, 0.36, 0.95), rgb(0.3, 0.6, 1)],
                    purpose: "Local · typed commands", placeholder: "sk-…",
                    link: "https://platform.deepseek.com/api_keys")
            HStack(alignment: .top, spacing: 8) {
                Image(systemName: "lock.fill").font(.system(size: 10.5, weight: .bold)).foregroundStyle(.tertiary)
                Text("Keys you save here live in the Keychain (items skydeck-openai, skydeck-gemini, skydeck-deepseek) and are used first. If none is saved, Skydeck falls back to environment variables or existing Keychain items on this Mac, and never overwrites them.")
                    .font(.sky(11.5)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(.top, 2)
        }
    }
}

struct KeyCard: View {
    @ObservedObject var model: DeckModel
    var id: String
    var title: String
    var symbol: String
    var colors: [Color]
    var purpose: String
    var placeholder: String
    var link: String
    @State private var draft = ""
    @State private var reveal = false
    @State private var copied = false
    @FocusState private var editing: Bool

    private var info: DeckModel.KeyInfo? { model.keys[id] ?? nil }
    private var current: String { info?.value ?? "" }
    private var trimmed: String { draft.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var dirty: Bool { trimmed != current }

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 12) {
                header
                entry
                footer
            }
        }
        .onAppear { draft = current }
        .onChange(of: current) { _, value in if !editing { draft = value } }
        .animation(.spring(response: 0.32, dampingFraction: 0.85), value: dirty)
    }

    private var header: some View {
        HStack(spacing: 12) {
            Image(systemName: symbol)
                .font(.system(size: 14, weight: .bold))
                .foregroundStyle(.white)
                .frame(width: 34, height: 34)
                .background(RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(LinearGradient(colors: colors, startPoint: .topLeading, endPoint: .bottomTrailing)))
                .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(Color.white.opacity(0.12)))
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.sky(15, .semibold))
                Text(purpose).font(.sky(11.5)).foregroundStyle(.secondary)
            }
            Spacer()
            testPill
            if info == nil {
                Pill(text: "No key", tint: Tone.warn)
            } else {
                Pill(text: "In use", tint: Tone.good)
            }
        }
    }

    @ViewBuilder private var field: some View {
        if reveal {
            TextField(placeholder, text: $draft)
        } else {
            SecureField(placeholder, text: $draft)
        }
    }

    private var entry: some View {
        HStack(spacing: 8) {
            HStack(spacing: 6) {
                field
                    .textFieldStyle(.plain)
                    .font(.system(size: 12.5, design: .monospaced))
                    .focused($editing)
                    .onSubmit(save)
                Button { reveal.toggle() } label: {
                    Image(systemName: reveal ? "eye.slash.fill" : "eye.fill").frame(width: 22, height: 22)
                }
                .buttonStyle(.borderless).foregroundStyle(.secondary).help(reveal ? "Hide key" : "Show key")
                Button(action: copy) {
                    Image(systemName: copied ? "checkmark" : "doc.on.doc").frame(width: 22, height: 22)
                        .contentTransition(.symbolEffect(.replace))
                }
                .buttonStyle(.borderless).foregroundStyle(copied ? Tone.good : .secondary)
                .disabled(current.isEmpty).help("Copy the key in use")
            }
            .padding(.leading, 11).padding(.trailing, 6).frame(height: 34)
            .background(RoundedRectangle(cornerRadius: 9, style: .continuous).fill(Color.black.opacity(0.28)))
            .overlay(RoundedRectangle(cornerRadius: 9, style: .continuous)
                .strokeBorder(editing ? Tone.accent.opacity(0.7) : Tone.line, lineWidth: editing ? 1.5 : 1))
            if dirty {
                if !current.isEmpty {
                    Button("Cancel") { draft = current; editing = false }
                        .buttonStyle(.bordered).controlSize(.large)
                        .transition(.scale(scale: 0.8).combined(with: .opacity))
                }
                Button(info?.own == true || !current.isEmpty ? "Save new key" : "Save", action: save)
                    .buttonStyle(.borderedProminent).controlSize(.large)
                    .disabled(trimmed.count < 8)
                    .transition(.scale(scale: 0.8).combined(with: .opacity))
            }
        }
    }

    private var footer: some View {
        HStack(spacing: 14) {
            if let info {
                HStack(spacing: 5) {
                    Image(systemName: info.own ? "lock.fill" : "tray.full.fill").font(.system(size: 9.5, weight: .bold))
                    Text(info.hint).font(.system(size: 11, weight: .medium, design: .monospaced))
                    Text("· \(info.source)").font(.sky(11.5))
                }
                .foregroundStyle(.secondary)
            } else {
                Text("Paste a key, then click Save.").font(.sky(11.5)).foregroundStyle(.secondary)
            }
            Spacer()
            Button { sendIntent(["type": "test_key", "provider": id]) } label: {
                SwiftUI.Label("Test", systemImage: "checkmark.shield")
            }
            .disabled(info == nil)
            if info?.own == true {
                Button(role: .destructive) {
                    KeyStore.delete("skydeck-\(id)")
                    sendIntent(["type": "keys_changed"])
                } label: { SwiftUI.Label("Delete", systemImage: "trash") }
            }
            Link(destination: URL(string: link)!) { SwiftUI.Label("Get key", systemImage: "arrow.up.right") }
        }
        .buttonStyle(.borderless)
        .font(.sky(12, .medium))
    }

    @ViewBuilder private var testPill: some View {
        if let result = model.keyTests[id] {
            if result == "checking" {
                HStack(spacing: 6) { ProgressView().controlSize(.mini); Text("Testing").font(.sky(11, .medium)) }
                    .foregroundStyle(.secondary)
            } else if result.hasPrefix("ok:") {
                Pill(text: String(result.dropFirst(3)), tint: Tone.good, symbol: "checkmark.seal.fill")
            } else {
                Pill(text: String(result.dropFirst(6)), tint: Tone.bad, symbol: "xmark.octagon.fill")
                    .help(String(result.dropFirst(6)))
            }
        }
    }

    private func copy() {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(current, forType: .string)
        copied = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.4) { copied = false }
    }

    private func save() {
        let key = trimmed
        guard key.count >= 8, key != current else { return }
        if KeyStore.save("skydeck-\(id)", key, label: "Skydeck \(title) API key") {
            editing = false
            reveal = false
            sendIntent(["type": "keys_changed", "test": id])
        }
    }
}

struct PermissionsPane: View {
    @StateObject private var watch = PermissionWatch()

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Card(padding: 4) {
                row("rectangle.dashed.badge.record", "Screen Recording", "Lets Live see the screen.", watch.screen,
                    pane: "Privacy_ScreenCapture") { skyRequestScreen() }
                Divider().opacity(0.4).padding(.leading, 56)
                row("cursorarrow.click.2", "Accessibility", "Lets Skydeck click, type, drag and read button names.", watch.control,
                    pane: "Privacy_Accessibility") { skyRequestControl() }
                Divider().opacity(0.4).padding(.leading, 56)
                row("mic.fill", "Microphone", "Lets you speak commands.", watch.mic, pane: "Privacy_Microphone") {
                    AVCaptureDevice.requestAccess(for: .audio) { _ in }
                }
            }
            Text("Once enabled in System Settings, the status here updates automatically.")
                .font(.sky(11.5)).foregroundStyle(.secondary)
        }
        .onAppear { watch.start() }
        .onDisappear { watch.stop() }
    }

    private func row(_ symbol: String, _ title: String, _ detail: String, _ granted: Bool,
                     pane: String, request: @escaping () -> Void) -> some View {
        HStack(spacing: 12) {
            Image(systemName: symbol).font(.system(size: 13, weight: .semibold))
                .frame(width: 34, height: 34)
                .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(Color.white.opacity(0.07)))
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.sky(13.5, .semibold))
                Text(detail).font(.sky(11.5)).foregroundStyle(.secondary)
            }
            Spacer()
            if granted {
                Pill(text: "Granted", tint: Tone.good, symbol: "checkmark")
            } else {
                Button("Grant", action: request).buttonStyle(.borderedProminent).tint(Tone.warn)
            }
            Button {
                NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)")!)
            } label: { Image(systemName: "arrow.up.forward.app").frame(width: 24, height: 24) }
                .buttonStyle(.borderless).foregroundStyle(.secondary).help("Open System Settings")
        }
        .padding(.horizontal, 10).padding(.vertical, 10)
    }
}

struct ShortcutsPane: View {
    private let rows: [([String], String)] = [
        (["⌥", "Space"], "Show / hide the command bar (anywhere)"),
        (["⌘", "⇧", "."], "Stop Live or the running action (anywhere)"),
        (["Esc"], "Stop the action / hide the command bar"),
        (["Return"], "Send the typed command"),
        (["⌘", ","], "Open Settings (when the command bar is focused)"),
        (["Tab"], "Act now while the confirmation card is showing"),
        (["Esc"], "Cancel while the confirmation card is showing"),
    ]

    var body: some View {
        Card(padding: 4) {
            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                if index > 0 { Divider().opacity(0.4).padding(.horizontal, 10) }
                HStack {
                    Text(row.1).font(.sky(13))
                    Spacer()
                    Shortcut(keys: row.0, title: "")
                }
                .padding(.horizontal, 12).frame(height: 40)
            }
        }
    }
}

struct LogsPane: View {
    private let folder = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/Skydeck")

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Card {
                VStack(alignment: .leading, spacing: 12) {
                    Text("Each Live session records what you said, the replies, actions with coordinates, results and token counts. Screenshots the model acted on are saved with a red ✚ at the point it targeted (the latest 40 are kept). Keys are never written to the log.")
                        .font(.sky(12.5)).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                    Text(folder.path).font(.system(size: 11.5, design: .monospaced)).textSelection(.enabled)
                        .padding(10).frame(maxWidth: .infinity, alignment: .leading)
                        .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Color.black.opacity(0.28)))
                    HStack(spacing: 10) {
                        Button { NSWorkspace.shared.open(folder.appendingPathComponent("live.log")) } label: {
                            SwiftUI.Label("Open live.log", systemImage: "doc.text")
                        }
                        .buttonStyle(.borderedProminent)
                        Button { NSWorkspace.shared.open(folder.appendingPathComponent("frames")) } label: {
                            SwiftUI.Label("Action screenshots", systemImage: "photo.on.rectangle")
                        }
                        Button { NSWorkspace.shared.open(folder) } label: {
                            SwiftUI.Label("Folder", systemImage: "folder")
                        }
                    }
                    .buttonStyle(.bordered)
                    .font(.sky(12.5, .medium))
                }
            }
        }
    }
}

/// The settings panel grows out of the ⋯ button: scaled from the top-trailing corner,
/// blurred and lifted while small, settling sharp.
struct PopFromCorner: ViewModifier {
    var progress: Double

    func body(content: Content) -> some View {
        content
            .scaleEffect(0.82 + 0.18 * progress, anchor: .topTrailing)
            .blur(radius: 14 * (1 - progress))
            .opacity(progress)
            .offset(x: 6 * (1 - progress), y: -14 * (1 - progress))
    }
}

/// Rows of the panel arrive one after another once it opens.
struct Stagger: ViewModifier {
    var index: Int
    var shown: Bool
    @State private var visible = false

    func body(content: Content) -> some View {
        content
            .opacity(visible ? 1 : 0)
            .offset(y: visible ? 0 : 10)
            .blur(radius: visible ? 0 : 4)
            .onAppear { reveal() }
            .onChange(of: shown) { _, _ in reveal() }
    }

    private func reveal() {
        guard shown, !visible else { return }
        withAnimation(.spring(response: 0.46, dampingFraction: 0.8).delay(0.06 + Double(index) * 0.05)) { visible = true }
    }
}

extension View {
    func stagger(_ index: Int, shown: Bool) -> some View { modifier(Stagger(index: index, shown: shown)) }
}

struct ModeCard: View {
    var symbol: String
    var title: String
    var detail: String
    var selected: Bool
    var disabled: Bool
    var action: () -> Void
    @State private var hovering = false

    var body: some View {
        let accent = rgb(0.35, 0.6, 1)
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: symbol)
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(selected ? Color.white : Color.secondary)
                    .frame(width: 30, height: 30)
                    .background(Circle().fill(selected ? accent : Color.white.opacity(0.08)))
                VStack(alignment: .leading, spacing: 1) {
                    Text(title).font(.sky(13, .semibold))
                    Text(detail).font(.sky(10.5)).foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 0)
            }
            .padding(9)
            .frame(maxWidth: .infinity)
            .background(
                RoundedRectangle(cornerRadius: 13, style: .continuous)
                    .fill(selected ? accent.opacity(0.16) : Color.white.opacity(hovering ? 0.07 : 0.04))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 13, style: .continuous)
                    .strokeBorder(selected ? accent.opacity(0.7) : Color.white.opacity(0.06), lineWidth: 1)
            )
            .contentShape(RoundedRectangle(cornerRadius: 13, style: .continuous))
        }
        .buttonStyle(PressableStyle())
        .disabled(disabled && !selected)
        .opacity(disabled && !selected ? 0.45 : 1)
        .onHover { inside in withAnimation(.easeOut(duration: 0.15)) { hovering = inside } }
        .animation(.spring(response: 0.35, dampingFraction: 0.8), value: selected)
    }
}

struct SettingRow<Trailing: View>: View {
    var symbol: String
    var title: String
    var detail: String
    @ViewBuilder var trailing: Trailing

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: symbol)
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(.secondary)
                .frame(width: 28, height: 28)
                .background(Circle().fill(Color.white.opacity(0.08)))
            VStack(alignment: .leading, spacing: 1) {
                Text(title).font(.sky(12.5, .semibold))
                Text(detail).font(.sky(10.5)).foregroundStyle(.secondary)
            }
            Spacer()
            trailing
        }
        .padding(9)
        .background(RoundedRectangle(cornerRadius: 13, style: .continuous).fill(Color.white.opacity(0.04)))
    }
}

struct PermissionCard: View {
    var symbol: String
    var title: String
    var granted: Bool
    var action: () -> Void
    @State private var hovering = false

    var body: some View {
        let green = rgb(0.3, 0.85, 0.55), amber = rgb(1, 0.72, 0.3)
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: symbol)
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 1) {
                    Text(title).font(.sky(12, .semibold))
                    Text(granted ? "Granted" : "Click to grant")
                        .font(.sky(10, .medium))
                        .foregroundStyle(granted ? green : amber)
                        .contentTransition(.opacity)
                }
                Spacer(minLength: 0)
                Image(systemName: granted ? "checkmark.circle.fill" : "exclamationmark.circle.fill")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(granted ? green : amber)
                    .contentTransition(.symbolEffect(.replace))
            }
            .padding(.horizontal, 10)
            .frame(maxWidth: .infinity)
            .frame(height: 44)
            .background(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .fill(Color.white.opacity(hovering && !granted ? 0.08 : 0.04))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder((granted ? green : amber).opacity(granted ? 0.12 : 0.35), lineWidth: 1)
            )
            .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        }
        .buttonStyle(PressableStyle())
        .disabled(granted)
        .help(granted ? "\(title): permission granted" : "Open the permission prompt for \(title)")
        .onHover { inside in withAnimation(.easeOut(duration: 0.15)) { hovering = inside } }
    }
}

struct Shortcut: View {
    var keys: [String]
    var title: String

    var body: some View {
        HStack(spacing: 4) {
            HStack(spacing: 2) {
                ForEach(keys, id: \.self) { key in
                    Text(key)
                        .font(.sky(9.5, .semibold))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 4)
                        .frame(minWidth: 16, minHeight: 16)
                        .background(RoundedRectangle(cornerRadius: 4, style: .continuous).fill(Color.white.opacity(0.08)))
                        .overlay(RoundedRectangle(cornerRadius: 4, style: .continuous)
                            .strokeBorder(Color.white.opacity(0.08), lineWidth: 0.5))
                }
            }
            Text(title).font(.sky(10, .medium)).foregroundStyle(.tertiary)
        }
    }
}

struct QuitButton: View {
    var action: () -> Void
    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            Image(systemName: "power")
                .font(.system(size: 11, weight: .bold))
                .foregroundStyle(hovering ? Color.white : rgb(1, 0.45, 0.4))
                .frame(width: 26, height: 26)
                .background(Circle().fill(rgb(1, 0.35, 0.3).opacity(hovering ? 0.85 : 0.14)))
                .contentShape(Circle())
        }
        .buttonStyle(PressableStyle())
        .help("Quit Skydeck")
        .onHover { inside in withAnimation(.easeOut(duration: 0.15)) { hovering = inside } }
    }
}

struct ActionChip: View {
    var text: String
    var state: String
    var phase: String

    var body: some View {
        let progress = state == "progress"
        let color: Color = state == "ok" ? rgb(0.3, 0.85, 0.55) : state == "fail" ? rgb(1, 0.45, 0.35) : palette(phase)[0]
        let symbol = state == "ok" ? "checkmark.circle.fill" : state == "fail" ? "exclamationmark.circle.fill" : "cursorarrow.click.2"
        HStack(spacing: 7) {
            Image(systemName: symbol)
                .font(.system(size: 12, weight: .bold))
                .foregroundStyle(color)
                .contentTransition(.symbolEffect(.replace))
                .symbolEffect(.pulse, isActive: progress)
            Text(text)
                .font(.sky(12.5, .semibold))
                .lineLimit(2)
                .contentTransition(.interpolate)
                .modifier(Shimmer(active: progress))
        }
        .padding(.horizontal, 11)
        .padding(.vertical, 6)
        .background(Capsule().fill(color.opacity(0.14)))
        .overlay(Capsule().strokeBorder(color.opacity(0.35), lineWidth: 0.8))
        .animation(.spring(response: 0.4, dampingFraction: 0.75), value: state)
    }
}

final class ComposerPanel: NSPanel {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
}

@MainActor
final class ComposerController {
    static var shared: ComposerController?
    let panel: ComposerPanel
    private var shrink: DispatchWorkItem?
    private var placed = false

    init() {
        panel = ComposerPanel(contentRect: NSRect(x: 0, y: 0, width: 600, height: 110),
                              styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.title = "Skydeck"
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.level = .floating
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.isMovableByWindowBackground = true
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        let host = NSHostingView(rootView: ComposerRoot())
        host.sizingOptions = []
        panel.contentView = host
    }

    func show(focus: Bool) {
        if !placed { place(size: panel.frame.size) }
        panel.alphaValue = 0
        panel.orderFrontRegardless()
        if focus { panel.makeKey() }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.22
            panel.animator().alphaValue = 1
        }
        if focus { DeckModel.shared.focusToken += 1 }
    }

    func toggle() {
        if panel.isVisible && panel.isKeyWindow {
            NSAnimationContext.runAnimationGroup({ context in
                context.duration = 0.16
                panel.animator().alphaValue = 0
            }, completionHandler: {
                MainActor.assumeIsolated { self.panel.orderOut(nil) }
            })
        } else {
            show(focus: true)
        }
    }

    private func place(size: CGSize) {
        let screen = NSScreen.main ?? NSScreen.screens.first
        guard let visible = screen?.visibleFrame else { return }
        panel.setFrame(NSRect(x: visible.midX - size.width / 2, y: visible.maxY - size.height + 10,
                              width: size.width, height: size.height), display: true)
        placed = true
    }

    func fit(_ content: CGSize) {
        guard content.width > 10, content.height > 10 else { return }
        // Quantize so sub-point layout jitter (text transitions) never resizes the window.
        let size = CGSize(width: ceil(content.width / 8) * 8, height: ceil(content.height / 8) * 8)
        let frame = panel.frame
        guard !placed || size != frame.size else { return }
        let target = NSRect(x: frame.midX - size.width / 2, y: frame.maxY - size.height,
                            width: size.width, height: size.height)
        shrink?.cancel()
        if !placed {
            place(size: size)
        } else if size.height >= frame.height || size.width >= frame.width {
            // Grow first so the spring animates inside the window.
            panel.setFrame(target, display: true)
        } else {
            let work = DispatchWorkItem { [weak self] in
                MainActor.assumeIsolated {
                    guard let self else { return }
                    let current = self.panel.frame
                    self.panel.setFrame(NSRect(x: current.midX - size.width / 2, y: current.maxY - size.height,
                                               width: size.width, height: size.height), display: true)
                }
            }
            shrink = work
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.55, execute: work)
        }
    }
}

// MARK: - Screen overlay (glow rim + agent cursor)

@MainActor
final class OverlayController {
    static var shared: OverlayController?
    private var windows: [NSWindow] = []
    private var glows: [GlowView] = []
    private var phase = "idle"

    init() {
        rebuild()
        NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification,
                                               object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { OverlayController.shared?.rebuild() }
        }
    }

    func rebuild() {
        windows.forEach { $0.orderOut(nil) }
        windows.removeAll()
        glows.removeAll()
        for screen in NSScreen.screens {
            let window = NSWindow(contentRect: screen.frame, styleMask: .borderless, backing: .buffered, defer: false)
            window.setFrame(screen.frame, display: false)
            window.title = "Skydeck Overlay"
            window.isOpaque = false
            window.backgroundColor = .clear
            window.hasShadow = false
            window.ignoresMouseEvents = true
            window.sharingType = .none
            window.isReleasedWhenClosed = false
            window.level = NSWindow.Level(rawValue: NSWindow.Level.screenSaver.rawValue - 1)
            window.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
            let root = NSView(frame: NSRect(origin: .zero, size: screen.frame.size))
            root.wantsLayer = true
            let glow = GlowView(frame: root.bounds, scale: screen.backingScaleFactor)
            glow.autoresizingMask = [.width, .height]
            root.addSubview(glow)
            let ink = NSHostingView(rootView: InkLayer(screenFrame: screen.frame))
            ink.frame = root.bounds
            ink.autoresizingMask = [.width, .height]
            root.addSubview(ink)
            let cursor = NSHostingView(rootView: CursorLayer(screenFrame: screen.frame))
            cursor.frame = root.bounds
            cursor.autoresizingMask = [.width, .height]
            root.addSubview(cursor)
            window.contentView = root
            window.orderFrontRegardless()
            windows.append(window)
            glows.append(glow)
            glow.apply(phase: phase)
        }
    }

    func apply(phase: String) {
        self.phase = phase
        glows.forEach { $0.apply(phase: phase) }
    }
}

final class GlowView: NSView {
    private let container = CALayer()
    private let conic = CAGradientLayer()
    private let mask = CAShapeLayer()
    private var current = ""
    private var spinning = false

    init(frame: NSRect, scale: CGFloat) {
        super.init(frame: frame)
        wantsLayer = true
        layer = CALayer()
        container.opacity = 0
        container.mask = mask
        container.addSublayer(conic)
        layer?.addSublayer(container)
        conic.type = .conic
        conic.startPoint = CGPoint(x: 0.5, y: 0.5)
        conic.endPoint = CGPoint(x: 0.5, y: 0)
        mask.fillColor = nil
        mask.strokeColor = NSColor.white.cgColor
        mask.lineWidth = 4
        mask.shadowColor = NSColor.white.cgColor
        mask.shadowOpacity = 1
        mask.shadowRadius = 18
        mask.shadowOffset = .zero
        [container, conic, mask].forEach { $0.contentsScale = scale }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override func layout() {
        super.layout()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        container.frame = bounds
        mask.frame = bounds
        mask.path = CGPath(roundedRect: bounds.insetBy(dx: 2, dy: 2), cornerWidth: 11, cornerHeight: 11, transform: nil)
        let side = hypot(bounds.width, bounds.height)
        conic.frame = CGRect(x: bounds.midX - side / 2, y: bounds.midY - side / 2, width: side, height: side)
        CATransaction.commit()
    }

    func apply(phase: String) {
        guard phase != current else { return }
        current = phase
        let visible: [String: (Float, Float)] = [
            "connecting": (0.35, 0.7), "listening": (0.42, 0.45), "hearing": (0.7, 0.9),
            "thinking": (0.8, 1.4), "acting": (1, 2.4), "speaking": (0.65, 1), "error": (0.9, 0.3),
        ]
        let colors: [NSColor]
        if phase == "error" {
            colors = [.systemRed, .systemOrange, .systemPink, .systemRed]
        } else if phase == "acting" {
            colors = [.systemOrange, .systemPink, .systemPurple, .systemTeal, .systemOrange]
        } else {
            colors = [.systemTeal, .systemBlue, .systemPurple, .systemPink, .systemTeal]
        }
        CATransaction.begin()
        CATransaction.setAnimationDuration(0.7)
        conic.colors = colors.map { $0.cgColor }
        if let (opacity, speed) = visible[phase] {
            startSpin()
            setSpeed(speed)
            container.opacity = opacity
            mask.lineWidth = phase == "acting" ? 6 : 4
        } else {
            container.opacity = 0
        }
        CATransaction.commit()

        mask.removeAnimation(forKey: "breathe")
        if phase == "listening" || phase == "hearing" {
            let breathe = CABasicAnimation(keyPath: "shadowRadius")
            breathe.fromValue = 12
            breathe.toValue = phase == "hearing" ? 30 : 22
            breathe.duration = phase == "hearing" ? 0.7 : 1.8
            breathe.autoreverses = true
            breathe.repeatCount = .infinity
            breathe.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
            mask.add(breathe, forKey: "breathe")
        }
        if visible[phase] == nil || phase == "error" {
            let stopAfter = phase == "error" ? 1.4 : 0.8
            DispatchQueue.main.asyncAfter(deadline: .now() + stopAfter) { [weak self] in
                guard let self, self.current == phase else { return }
                if phase == "error" {
                    CATransaction.begin()
                    CATransaction.setAnimationDuration(0.6)
                    self.container.opacity = 0
                    CATransaction.commit()
                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.7) { [weak self] in
                        if self?.current == phase { self?.stopSpin() }
                    }
                } else {
                    self.stopSpin()
                }
            }
        }
    }

    private func startSpin() {
        guard !spinning else { return }
        spinning = true
        let rotation = CABasicAnimation(keyPath: "transform.rotation.z")
        rotation.fromValue = 0
        rotation.toValue = -2 * Double.pi
        rotation.duration = 7
        rotation.repeatCount = .infinity
        conic.add(rotation, forKey: "spin")
    }

    private func stopSpin() {
        spinning = false
        conic.removeAnimation(forKey: "spin")
    }

    private func setSpeed(_ speed: Float) {
        let now = CACurrentMediaTime()
        let local = conic.convertTime(now, from: nil)
        conic.timeOffset = local
        conic.beginTime = now
        conic.speed = speed
    }
}

@MainActor
final class AgentCursor: ObservableObject {
    static let shared = AgentCursor()
    @Published var awake = false

    struct Ripple {
        var point: CGPoint
        var time: Date
        var kind: Int32
    }

    private(set) var from = CGPoint.zero
    private(set) var to = CGPoint.zero
    private(set) var start = Date.distantPast
    private(set) var duration = 0.4
    private(set) var bend: CGFloat = 0
    private(set) var ripples: [Ripple] = []
    private(set) var label = ""
    private(set) var labelTime = Date.distantPast
    private(set) var lastEvent = Date.distantPast
    private(set) var appeared = Date.distantPast
    /// A mouse button is held (drag, resize, selection). Drawn as a grip + tether.
    private(set) var pressed = false
    private(set) var pressPoint = CGPoint.zero
    private(set) var pressTime = Date.distantPast
    private(set) var dragging = false
    private var visible = false
    private var sleeper: DispatchWorkItem?

    static func cocoa(_ cg: CGPoint) -> CGPoint {
        let height = NSScreen.screens.first?.frame.maxY ?? 0
        return CGPoint(x: cg.x, y: height - cg.y)
    }

    func handle(cgPoint: CGPoint, kind: Int32, label text: String, duration flight: Double) {
        let now = Date()
        let target = Self.cocoa(cgPoint)
        if kind == 4 {
            pressed = true
            pressPoint = target
            pressTime = now
        } else if kind == 5 {
            pressed = false
        }
        if kind == 0 || kind == 6 {
            dragging = kind == 6
            from = visible ? position(at: now).point : NSEvent.mouseLocation
            if !visible { appeared = now }
            to = target
            start = now
            duration = max(0.2, flight)
            let distance = hypot(to.x - from.x, to.y - from.y)
            // Drags travel straight like a hand pulling a handle; free flights arc.
            bend = kind == 6 ? 0 : (Bool.random() ? 1 : -1) * min(distance * 0.16, 80)
            if !text.isEmpty {
                label = text
                labelTime = now
            }
        } else {
            if !visible {
                from = target
                to = target
                start = now.addingTimeInterval(-1)
                appeared = now
            }
            ripples.append(Ripple(point: target, time: now, kind: kind))
            ripples.removeAll { now.timeIntervalSince($0.time) > 1 }
            if !text.isEmpty {
                label = text
                labelTime = now
            }
        }
        visible = true
        lastEvent = now
        if !awake { awake = true }
        sleeper?.cancel()
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.pressed, Date().timeIntervalSince(self.lastEvent) >= 3.1 else { return }
                self.visible = false
                self.awake = false
            }
        }
        sleeper = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 3.2, execute: work)
    }

    struct Pose {
        var point: CGPoint
        var progress: Double
        var tilt: Double
        var alpha: Double
    }

    func position(at time: Date) -> Pose {
        let raw = duration > 0 ? time.timeIntervalSince(start) / duration : 1
        let t = min(max(raw, 0), 1)
        let c1 = 1.25, c3 = c1 + 1
        // Drags ease in and out without overshoot: overshooting would misplace the drop.
        let eased = dragging ? t * t * (3 - 2 * t) : (t >= 1 ? 1 : 1 + c3 * pow(t - 1, 3) + c1 * pow(t - 1, 2))
        let mid = CGPoint(x: (from.x + to.x) / 2, y: (from.y + to.y) / 2)
        let dx = to.x - from.x, dy = to.y - from.y
        let length = max(1, hypot(dx, dy))
        let control = CGPoint(x: mid.x - dy / length * bend, y: mid.y + dx / length * bend)
        let u = CGFloat(eased)
        let point = CGPoint(
            x: (1 - u) * (1 - u) * from.x + 2 * (1 - u) * u * control.x + u * u * to.x,
            y: (1 - u) * (1 - u) * from.y + 2 * (1 - u) * u * control.y + u * u * to.y)
        let velocity = t < 1 ? Double(dx / length) * sin(.pi * t) : 0
        let idle = time.timeIntervalSince(lastEvent)
        let fadeIn = min(1, time.timeIntervalSince(appeared) / 0.18)
        let fadeOut = pressed || idle < 2.4 ? 1 : max(0, 1 - (idle - 2.4) / 0.6)
        return Pose(point: point, progress: t, tilt: -0.28 * velocity, alpha: visible ? fadeIn * fadeOut : 0)
    }

    static let arrow: Path = {
        var path = Path()
        path.move(to: .zero)
        path.addLine(to: CGPoint(x: 6.5, y: 21))
        path.addLine(to: CGPoint(x: 10, y: 13.2))
        path.addLine(to: CGPoint(x: 18.5, y: 11.5))
        path.closeSubpath()
        return path
    }()
}

struct CursorLayer: View {
    let screenFrame: CGRect
    @ObservedObject private var cursor = AgentCursor.shared
    @ObservedObject private var model = DeckModel.shared

    private func local(_ point: CGPoint) -> CGPoint {
        CGPoint(x: point.x - screenFrame.minX, y: screenFrame.maxY - point.y)
    }

    var body: some View {
        TimelineView(.animation(minimumInterval: 1 / 60, paused: !cursor.awake)) { timeline in
            let now = timeline.date
            let pose = cursor.position(at: now)
            let here = local(pose.point)
            let onScreen = screenFrame.insetBy(dx: -40, dy: -40).contains(pose.point)
            let colors = palette(model.phase == "idle" ? "acting" : model.phase)
            ZStack(alignment: .topLeading) {
                Canvas { context, _ in
                    guard pose.alpha > 0 else { return }
                    // Comet trail sampled from the analytic flight path.
                    if pose.progress < 1 {
                        for step in stride(from: 12, through: 1, by: -1) {
                            let sample = cursor.position(at: now.addingTimeInterval(-Double(step) * 0.016))
                            let p = local(sample.point)
                            let fade = (1 - Double(step) / 13) * pose.alpha * (1 - pose.progress * 0.6)
                            let r = 7 * (1 - CGFloat(step) / 15)
                            context.fill(Path(ellipseIn: CGRect(x: p.x - r, y: p.y - r, width: r * 2, height: r * 2)),
                                         with: .color(colors[step % colors.count].opacity(0.5 * fade)))
                        }
                    }
                    for ripple in cursor.ripples {
                        let age = now.timeIntervalSince(ripple.time)
                        guard age < 0.9 else { continue }
                        let p = local(ripple.point)
                        for ring in 0..<2 {
                            let a = age - Double(ring) * 0.12
                            guard a > 0, a < 0.7 else { continue }
                            let k = a / 0.7
                            let radius = 6 + 34 * CGFloat(1 - pow(1 - k, 3))
                            let rect = CGRect(x: p.x - radius, y: p.y - radius, width: radius * 2, height: radius * 2)
                            context.stroke(Path(ellipseIn: rect), with: .color(colors[ring].opacity((1 - k) * 0.9)),
                                           lineWidth: 2.4 * (1 - k) + 0.6)
                        }
                        if age < 0.25 {
                            let r = 9 * (1 - age / 0.25)
                            context.fill(Path(ellipseIn: CGRect(x: p.x - r, y: p.y - r, width: r * 2, height: r * 2)),
                                         with: .color(.white.opacity(0.85 * (1 - age / 0.25))))
                        }
                        if ripple.kind == 2 || ripple.kind == 3 {
                            let k = min(1, age / 0.6)
                            let up: CGFloat = ripple.kind == 2 ? 1 : -1
                            for i in 0..<3 {
                                var chevron = Path()
                                let y = p.y - up * (14 + CGFloat(i) * 7 + CGFloat(k) * 12)
                                chevron.move(to: CGPoint(x: p.x - 6, y: y + 4 * up))
                                chevron.addLine(to: CGPoint(x: p.x, y: y))
                                chevron.addLine(to: CGPoint(x: p.x + 6, y: y + 4 * up))
                                context.stroke(chevron, with: .color(.white.opacity((1 - k) * 0.8)), lineWidth: 2)
                            }
                        }
                    }
                    if cursor.pressed {
                        // Tether from where the button went down to the pointer, plus a grip.
                        let anchor = local(cursor.pressPoint)
                        var tether = Path()
                        tether.move(to: anchor)
                        tether.addLine(to: here)
                        let phase = CGFloat(now.timeIntervalSinceReferenceDate * 40).truncatingRemainder(dividingBy: 14)
                        context.stroke(tether, with: .color(colors[0].opacity(0.75 * pose.alpha)),
                                       style: StrokeStyle(lineWidth: 2, lineCap: .round, dash: [6, 8], dashPhase: -phase))
                        context.fill(Path(ellipseIn: CGRect(x: anchor.x - 4, y: anchor.y - 4, width: 8, height: 8)),
                                     with: .color(colors[1].opacity(0.8 * pose.alpha)))
                        let held = min(1, now.timeIntervalSince(cursor.pressTime) / 0.2)
                        let r = 11 + 2 * sin(now.timeIntervalSinceReferenceDate * 6)
                        context.stroke(Path(ellipseIn: CGRect(x: here.x - r, y: here.y - r, width: r * 2, height: r * 2)),
                                       with: .color(.white.opacity(0.85 * held * pose.alpha)), lineWidth: 2)
                        context.fill(Path(ellipseIn: CGRect(x: here.x - r, y: here.y - r, width: r * 2, height: r * 2)),
                                     with: .color(colors[0].opacity(0.22 * held * pose.alpha)))
                    }
                    let lastClick = cursor.ripples.last.map { now.timeIntervalSince($0.time) } ?? 9
                    let squish = cursor.pressed ? 0.86 : (lastClick < 0.18 ? 0.84 + 0.16 * (lastClick / 0.18) : 1)
                    var arrow = context
                    arrow.opacity = pose.alpha
                    arrow.translateBy(x: here.x, y: here.y)
                    arrow.rotate(by: .radians(pose.tilt))
                    arrow.scaleBy(x: 1.3 * squish, y: 1.3 * squish)
                    arrow.addFilter(.shadow(color: .black.opacity(0.35), radius: 5, x: 0, y: 2.5))
                    arrow.fill(AgentCursor.arrow, with: .linearGradient(Gradient(colors: [colors[0], colors[1], colors[2]]),
                                                                         startPoint: .zero, endPoint: CGPoint(x: 18, y: 21)))
                    arrow.stroke(AgentCursor.arrow, with: .color(.white),
                                 style: StrokeStyle(lineWidth: 1.6, lineCap: .round, lineJoin: .round))
                }
                // Full-screen canvas: composite on the GPU, not a CPU bitmap per frame.
                .drawingGroup()
                let labelAge = now.timeIntervalSince(cursor.labelTime)
                if onScreen && !cursor.label.isEmpty && labelAge < 2.2 && pose.alpha > 0 {
                    let alpha = min(1, labelAge / 0.18) * (labelAge > 1.8 ? max(0, (2.2 - labelAge) / 0.4) : 1) * pose.alpha
                    Text(cursor.label)
                        .font(.sky(12, .semibold))
                        .lineLimit(1)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .glass(Capsule(), tint: colors[0].opacity(0.25))
                        .fixedSize()
                        .scaleEffect(0.85 + 0.15 * min(1, labelAge / 0.25), anchor: .topLeading)
                        .opacity(alpha)
                        .offset(x: here.x + 24, y: here.y + 22)
                }
            }
        }
        .allowsHitTesting(false)
    }
}


// MARK: - Ink (on-screen notes and pen strokes)

@_cdecl("sky_ui_ink")
public func skyUIInk(_ json: UnsafePointer<CChar>) {
    let data = Data(String(cString: json).utf8)
    DispatchQueue.main.async {
        MainActor.assumeIsolated { InkModel.shared.apply(data) }
    }
}

func inkColor(_ name: String?) -> Color {
    switch (name ?? "").lowercased() {
    case "red": return rgb(1, 0.3, 0.3)
    case "orange": return rgb(1, 0.6, 0.2)
    case "yellow": return rgb(1, 0.85, 0.2)
    case "green": return rgb(0.3, 0.85, 0.45)
    case "cyan": return rgb(0.3, 0.85, 0.95)
    case "blue": return rgb(0.3, 0.55, 1)
    case "purple": return rgb(0.7, 0.45, 1)
    case "pink": return rgb(1, 0.45, 0.75)
    case "white": return .white
    case "black": return .black
    case "gray", "grey": return .gray
    case let hex where hex.hasPrefix("#") && (hex.count == 7 || hex.count == 9):
        let value = UInt64(hex.dropFirst(), radix: 16) ?? 0
        let alpha = hex.count == 9 ? Double(value & 0xff) / 255 : 1
        let rgbValue = hex.count == 9 ? value >> 8 : value
        return Color(red: Double((rgbValue >> 16) & 0xff) / 255, green: Double((rgbValue >> 8) & 0xff) / 255,
                     blue: Double(rgbValue & 0xff) / 255).opacity(alpha)
    default: return .accentColor
    }
}

@MainActor
final class InkModel: ObservableObject {
    static let shared = InkModel()

    struct Note: Identifiable {
        let id = UUID()
        var point: CGPoint // Cocoa global
        var text: String
        var color: Color
        var size: CGFloat
        var born: Date
    }

    struct Stroke: Identifiable {
        let id = UUID()
        var points: [CGPoint] // Cocoa global
        var color: Color
        var width: CGFloat
        var born: Date
        var duration: Double
    }

    @Published var notes: [Note] = []
    @Published var strokes: [Stroke] = []
    @Published var clearing: Date?
    private(set) var busyUntil = Date.distantPast

    func apply(_ data: Data) {
        guard let json = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let op = json["op"] as? String else { return }
        let now = Date()
        switch op {
        case "clear":
            guard !notes.isEmpty || !strokes.isEmpty else { return }
            clearing = now
            busyUntil = now.addingTimeInterval(0.4)
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) {
                MainActor.assumeIsolated {
                    self.notes.removeAll()
                    self.strokes.removeAll()
                    self.clearing = nil
                }
            }
        case "text":
            guard let x = json["x"] as? Double, let y = json["y"] as? Double,
                  let text = json["text"] as? String, !text.isEmpty else { return }
            let point = AgentCursor.cocoa(CGPoint(x: x, y: y))
            // A note at the same anchor replaces the previous one (Skydive's follow-up rule).
            notes.removeAll { hypot($0.point.x - point.x, $0.point.y - point.y) < 4 }
            let size = CGFloat(min(max(json["size"] as? Double ?? 16, 10), 64))
            withAnimation(.spring(response: 0.5, dampingFraction: 0.78)) {
                notes.append(Note(point: point, text: text, color: inkColor(json["color"] as? String), size: size, born: now))
            }
            busyUntil = max(busyUntil, now.addingTimeInterval(0.6 + Double(text.count) * 0.018))
        case "pen":
            guard let raw = json["points"] as? [[Double]], raw.count >= 2 else { return }
            let points = raw.compactMap { $0.count == 2 ? AgentCursor.cocoa(CGPoint(x: $0[0], y: $0[1])) : nil }
            var length: CGFloat = 0
            for i in 1..<points.count { length += hypot(points[i].x - points[i - 1].x, points[i].y - points[i - 1].y) }
            let duration = min(2.5, max(0.25, Double(length) / 900))
            let width = CGFloat(min(max(json["width"] as? Double ?? 5, 2), 40))
            strokes.append(Stroke(points: points, color: inkColor(json["color"] as? String), width: width,
                                  born: now, duration: duration))
            busyUntil = max(busyUntil, now.addingTimeInterval(duration + 0.1))
        default:
            break
        }
        // Wake the layer once more after the animation so its timeline pauses again.
        let wake = max(0, busyUntil.timeIntervalSinceNow) + 0.05
        DispatchQueue.main.asyncAfter(deadline: .now() + wake) {
            MainActor.assumeIsolated { self.objectWillChange.send() }
        }
    }
}

struct InkLayer: View {
    let screenFrame: CGRect
    @ObservedObject private var ink = InkModel.shared

    var body: some View {
        TimelineView(.animation(minimumInterval: 1 / 60, paused: Date() > ink.busyUntil)) { timeline in
            let now = timeline.date
            let fade = ink.clearing.map { max(0, 1 - now.timeIntervalSince($0) / 0.3) } ?? 1
            ZStack(alignment: .topLeading) {
                InkStrokes(strokes: ink.strokes, screenFrame: screenFrame, now: now, fade: fade)
                ForEach(ink.notes) { note in
                    if screenFrame.insetBy(dx: -2, dy: -2).contains(note.point) {
                        InkNote(note: note, screenFrame: screenFrame, now: now, fade: fade)
                    }
                }
            }
        }
        .environment(\.colorScheme, .dark)
        .allowsHitTesting(false)
    }
}

struct InkStrokes: View {
    let strokes: [InkModel.Stroke]
    let screenFrame: CGRect
    let now: Date
    let fade: Double

    var body: some View {
        Canvas { context, _ in
            for stroke in strokes {
                let progress = min(1, max(0, now.timeIntervalSince(stroke.born) / stroke.duration))
                let eased = 1 - pow(1 - progress, 2)
                let points: [CGPoint] = stroke.points.map { CGPoint(x: $0.x - screenFrame.minX, y: screenFrame.maxY - $0.y) }
                guard let first = points.first else { continue }
                var path = Path()
                path.move(to: first)
                // Smooth through midpoints so a few points read as a hand stroke.
                for i in 1..<points.count {
                    let mid = CGPoint(x: (points[i - 1].x + points[i].x) / 2, y: (points[i - 1].y + points[i].y) / 2)
                    path.addQuadCurve(to: mid, control: points[i - 1])
                }
                path.addLine(to: points[points.count - 1])
                let drawn = path.trimmedPath(from: 0, to: eased)
                let halo = StrokeStyle(lineWidth: stroke.width + 6, lineCap: .round, lineJoin: .round)
                let core = StrokeStyle(lineWidth: stroke.width, lineCap: .round, lineJoin: .round)
                context.stroke(drawn, with: .color(stroke.color.opacity(0.35 * fade)), style: halo)
                context.stroke(drawn, with: .color(stroke.color.opacity(fade)), style: core)
            }
        }
        .drawingGroup()
    }
}

struct InkNote: View {
    let note: InkModel.Note
    let screenFrame: CGRect
    let now: Date
    let fade: Double

    var body: some View {
        let age = now.timeIntervalSince(note.born)
        let count = Double(note.text.count)
        let shown = Int(count * min(1, age / max(0.2, count * 0.018)))
        let x = note.point.x - screenFrame.minX
        let y = screenFrame.maxY - note.point.y
        let tint: Color = note.color == .accentColor ? .primary : note.color
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        return Text(String(note.text.prefix(max(1, shown))))
            .font(.sky(note.size, .semibold))
            .foregroundStyle(tint)
            .frame(maxWidth: min(520, screenFrame.maxX - note.point.x - 24), alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .glass(shape)
            .overlay(shape.strokeBorder(note.color.opacity(0.35), lineWidth: 1))
            .scaleEffect(0.9 + 0.1 * min(1, age / 0.25), anchor: .topLeading)
            .opacity(min(1, age / 0.2) * fade)
            .offset(x: x, y: y)
    }
}
