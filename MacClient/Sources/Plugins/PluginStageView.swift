import SwiftUI
import AppKit

// MARK: - Docked stage

/// Stage windows (`"presentation": "stage"`) docked in a server window, above
/// the chat: a slim header per window (title, Picture in Picture, Pop Out,
/// Close) and a drag handle that resizes the docked height.
struct PluginStageDock: View {
    let windows: [PluginWindowID]
    /// Height of the server window's chat column, for the default and maximum height.
    let columnHeight: CGFloat

    static let minHeight: CGFloat = 160
    /// Room always left for the chat below the dock: its header, at least a
    /// few messages and the composer.
    private static let chatReserve: CGFloat = 280

    /// The user's docked height (0 = default, 45% of the column).
    @AppStorage("Swimble_PluginStageDockHeight") private var storedHeight: Double = 0
    @State private var dragStartHeight: CGFloat?
    /// Empty space the docked video players report above and below their picture.
    @State private var letterbox = StageLetterbox()
    /// Height the panels are laid out at (what the letterbox was measured at).
    @State private var renderedHeight: CGFloat = 0

    private var maxHeight: CGFloat {
        var limit = columnHeight - Self.chatReserve
        // No taller than needed for the video to fill the full width: beyond
        // that the extra height would only add empty bars above and below.
        if let excess = letterbox.excess, renderedHeight > 0 {
            limit = min(limit, (renderedHeight - excess).rounded())
        }
        return max(Self.minHeight, limit)
    }

    private var height: CGFloat {
        let preferred = storedHeight > 0 ? CGFloat(storedHeight) : columnHeight * 0.45
        return clamp(preferred)
    }

    private func clamp(_ value: CGFloat) -> CGFloat {
        min(max(value, Self.minHeight), maxHeight)
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                ForEach(windows, id: \.self) { id in
                    if id != windows.first { Divider() }
                    PluginDockedStagePanel(windowID: id)
                        .environment(\.stageLetterbox, StageLetterboxContext(reporter: letterbox, panel: id))
                }
            }
            .frame(height: height)
            .onGeometryChange(for: CGFloat.self) { proxy in
                proxy.size.height
            } action: { newHeight in
                renderedHeight = newHeight
            }
            .onChange(of: windows) { letterbox.keep(panels: Set(windows)) }
            resizeHandle
        }
        .transition(.move(edge: .top).combined(with: .opacity))
    }

    private var resizeHandle: some View {
        ZStack {
            Divider()
            Capsule()
                .fill(.secondary.opacity(dragStartHeight == nil ? 0.35 : 0.6))
                .frame(width: 36, height: 4)
        }
        .frame(maxWidth: .infinity)
        .frame(height: 9)
        .contentShape(.rect)
        .pointerStyle(.rowResize)
        .gesture(
            DragGesture(minimumDistance: 1, coordinateSpace: .global)
                .onChanged { value in
                    let start = dragStartHeight ?? height
                    if dragStartHeight == nil { dragStartHeight = start }
                    storedHeight = Double(clamp(start + value.translation.height))
                }
                .onEnded { _ in dragStartHeight = nil }
        )
        .onTapGesture(count: 2) {
            // Double-click restores the default height.
            storedHeight = 0
        }
        .help("Drag to resize")
        .accessibilityLabel("Resize stage")
    }
}

// MARK: - Video letterbox (dock height limit)

/// Per docked panel, the empty height each of its video players has above and
/// below its picture (negative: bars at the sides, the picture could grow).
@MainActor
@Observable
final class StageLetterbox {
    private var byPanel: [PluginWindowID: [UInt64: CGFloat]] = [:]

    func report(_ value: CGFloat, surface: UInt64, panel: PluginWindowID) {
        let rounded = value.rounded()
        if byPanel[panel]?[surface] != rounded { byPanel[panel, default: [:]][surface] = rounded }
    }

    func remove(surface: UInt64, panel: PluginWindowID) {
        if byPanel[panel]?[surface] != nil { byPanel[panel]?[surface] = nil }
    }

    func keep(panels: Set<PluginWindowID>) {
        for panel in byPanel.keys where !panels.contains(panel) { byPanel[panel] = nil }
    }

    /// How much shorter the dock could be with every panel's videos still
    /// filling their width: per panel the bars of its (stacked) players add
    /// up; across side-by-side panels the one needing the most height wins.
    /// `nil` without any docked video player.
    var excess: CGFloat? {
        byPanel.values.filter { !$0.isEmpty }.map { $0.values.reduce(0, +) }.min()
    }
}

struct StageLetterboxContext {
    let reporter: StageLetterbox
    let panel: PluginWindowID
}

extension EnvironmentValues {
    /// Set by the docked stage on each panel: video players report their
    /// letterbox so the resize handle stops where the video fills the width.
    @Entry var stageLetterbox: StageLetterboxContext? = nil
}

/// Reports a docked video player's letterbox to the dock (see `StageLetterbox`).
struct StageLetterboxReporting: ViewModifier {
    let surface: UInt64?
    let aspect: Double
    @Environment(\.stageLetterbox) private var context

    func body(content: Content) -> some View {
        if let context, let surface {
            content
                .onGeometryChange(for: CGFloat.self) { proxy in
                    proxy.size.height - proxy.size.width / CGFloat(aspect)
                } action: { excess in
                    context.reporter.report(excess, surface: surface, panel: context.panel)
                }
                .onDisappear { context.reporter.remove(surface: surface, panel: context.panel) }
        } else {
            content
        }
    }
}

/// One docked stage window: header plus the plugin's `window:<id>` tree.
private struct PluginDockedStagePanel: View {
    let windowID: PluginWindowID
    @Namespace private var glassNamespace

    private var title: String {
        PluginCenter.shared.windows[windowID]?.title ?? PluginCenter.shared.displayName(for: windowID.pluginKey)
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Text(title)
                    .font(.headline)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 8)
                GlassEffectContainer(spacing: 8) {
                    HStack(spacing: 6) {
                        PluginStageGlassButton(title: "Picture in Picture", systemImage: "pip.enter") {
                            // System PiP for the stage's video; the in-app
                            // PiP panel when there is none or it fails.
                            PluginStagePictureInPicture.enter(windowID)
                        }
                        .glassEffectID("pip", in: glassNamespace)
                        PluginStageGlassButton(title: String(localized: "Pop Out"), systemImage: "macwindow") {
                            PluginCenter.shared.setStageMode(windowID, .window)
                        }
                        .glassEffectID("popout", in: glassNamespace)
                        PluginStageGlassButton(title: String(localized: "Close"), systemImage: "xmark") {
                            PluginCenter.shared.userClosedWindow(windowID)
                        }
                        .glassEffectID("close", in: glassNamespace)
                    }
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 6)

            PluginWindowContent(windowID: windowID)
                .environment(\.pluginContentFitsContainer, true)
                .padding(.horizontal, 12)
                .padding(.bottom, 10)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                .clipped()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

// MARK: - Picture in Picture

/// Stage windows minimized to picture in picture, floating inside a server
/// window's detail area. Overlay it with `.topLeading` alignment.
struct PluginStagePiPLayer: View {
    let windows: [PluginWindowID]
    /// Size of the area the panels float in.
    let containerSize: CGSize

    var body: some View {
        ZStack(alignment: .topLeading) {
            ForEach(windows, id: \.self) { id in
                PluginStagePiPPanel(windowID: id, containerSize: containerSize)
            }
        }
    }
}

/// Corner a PiP panel snaps to.
enum PluginStagePiPCorner: String, CaseIterable, Sendable {
    case topLeading, topTrailing, bottomLeading, bottomTrailing

    var isLeading: Bool { self == .topLeading || self == .bottomLeading }
    var isTop: Bool { self == .topLeading || self == .topTrailing }

    static func nearest(to point: CGPoint, in size: CGSize) -> PluginStagePiPCorner {
        let leading = point.x < size.width / 2
        let top = point.y < size.height / 2
        switch (top, leading) {
        case (true, true): return .topLeading
        case (true, false): return .topTrailing
        case (false, true): return .bottomLeading
        case (false, false): return .bottomTrailing
        }
    }
}

/// A draggable, corner-snapping, resizable PiP panel with hover buttons
/// (Expand, Pop Out, Close).
private struct PluginStagePiPPanel: View {
    let windowID: PluginWindowID
    let containerSize: CGSize

    static let minSize = CGSize(width: 220, height: 140)
    private static let margin: CGFloat = 16

    @AppStorage("Swimble_PluginStagePiPCorner") private var cornerRaw = PluginStagePiPCorner.bottomTrailing.rawValue
    @AppStorage("Swimble_PluginStagePiPWidth") private var storedWidth: Double = 320
    @AppStorage("Swimble_PluginStagePiPHeight") private var storedHeight: Double = 200

    @State private var dragOffset: CGSize = .zero
    @State private var resizeStart: CGSize?
    @State private var isHovering = false
    @Namespace private var glassNamespace

    private var corner: PluginStagePiPCorner { PluginStagePiPCorner(rawValue: cornerRaw) ?? .bottomTrailing }

    private var title: String {
        PluginCenter.shared.windows[windowID]?.title ?? PluginCenter.shared.displayName(for: windowID.pluginKey)
    }

    private var maxSize: CGSize {
        CGSize(width: max(Self.minSize.width, containerSize.width - 2 * Self.margin),
               height: max(Self.minSize.height, containerSize.height - 2 * Self.margin))
    }

    private var size: CGSize {
        CGSize(width: min(max(CGFloat(storedWidth), Self.minSize.width), maxSize.width),
               height: min(max(CGFloat(storedHeight), Self.minSize.height), maxSize.height))
    }

    private func origin(for corner: PluginStagePiPCorner) -> CGPoint {
        let size = self.size
        let x = corner.isLeading ? Self.margin : containerSize.width - size.width - Self.margin
        let y = corner.isTop ? Self.margin : containerSize.height - size.height - Self.margin
        return CGPoint(x: max(0, x), y: max(0, y))
    }

    var body: some View {
        let origin = origin(for: corner)
        PluginWindowContent(windowID: windowID)
            .environment(\.pluginContentFitsContainer, true)
            .padding(8)
            .frame(width: size.width, height: size.height, alignment: .top)
            .clipped()
            .background(.background, in: .rect(cornerRadius: 14))
            .clipShape(.rect(cornerRadius: 14))
            .overlay {
                RoundedRectangle(cornerRadius: 14)
                    .strokeBorder(.separator, lineWidth: 0.5)
            }
            .overlay(alignment: .top) {
                if isHovering || resizeStart != nil {
                    hoverBar
                        .transition(.opacity)
                }
            }
            .overlay(alignment: resizeGripAlignment) {
                if isHovering || resizeStart != nil {
                    resizeGrip
                        .transition(.opacity)
                }
            }
            .shadow(color: .black.opacity(0.25), radius: 14, y: 6)
            .contentShape(.rect(cornerRadius: 14))
            .onHover { hovering in
                withAnimation(.easeInOut(duration: 0.15)) { isHovering = hovering }
            }
            .gesture(moveGesture(from: origin))
            .offset(x: origin.x + dragOffset.width, y: origin.y + dragOffset.height)
            .accessibilityElement(children: .contain)
            .accessibilityLabel(title)
    }

    // MARK: Hover controls

    private var hoverBar: some View {
        HStack(spacing: 6) {
            Text(title)
                .font(.caption.weight(.semibold))
                .lineLimit(1)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .glassEffect(.regular, in: .capsule)
            Spacer(minLength: 6)
            GlassEffectContainer(spacing: 8) {
                HStack(spacing: 6) {
                    PluginStageGlassButton(title: String(localized: "Expand"), systemImage: "pip.exit") {
                        PluginCenter.shared.setStageMode(windowID, .docked)
                    }
                    .glassEffectID("expand", in: glassNamespace)
                    PluginStageGlassButton(title: String(localized: "Pop Out"), systemImage: "macwindow") {
                        PluginCenter.shared.setStageMode(windowID, .window)
                    }
                    .glassEffectID("popout", in: glassNamespace)
                    PluginStageGlassButton(title: String(localized: "Close"), systemImage: "xmark") {
                        PluginCenter.shared.userClosedWindow(windowID)
                    }
                    .glassEffectID("close", in: glassNamespace)
                }
            }
        }
        .padding(8)
    }

    /// The grip sits on the corner facing the middle of the window, so the
    /// snapped corner stays put while resizing.
    private var resizeGripAlignment: Alignment {
        switch corner {
        case .topLeading: return .bottomTrailing
        case .topTrailing: return .bottomLeading
        case .bottomLeading: return .topTrailing
        case .bottomTrailing: return .topLeading
        }
    }

    private var resizeGrip: some View {
        Image(systemName: "arrow.up.left.and.arrow.down.right")
            .font(.system(size: 9, weight: .semibold))
            .rotationEffect(corner.isLeading == corner.isTop ? .zero : .degrees(90))
            .frame(width: 20, height: 20)
            .glassEffect(.regular.interactive(), in: .circle)
            .padding(corner.isTop ? .bottom : .top, corner.isTop ? 4 : 40)
            .padding(corner.isLeading ? .trailing : .leading, 4)
            .contentShape(.rect)
            .pointerStyle(.frameResize(position: gripPosition))
            .highPriorityGesture(resizeGesture)
            .help("Drag to resize")
    }

    private var gripPosition: FrameResizePosition {
        switch corner {
        case .topLeading: return .bottomTrailing
        case .topTrailing: return .bottomLeading
        case .bottomLeading: return .topTrailing
        case .bottomTrailing: return .topLeading
        }
    }

    // MARK: Gestures

    private func moveGesture(from origin: CGPoint) -> some Gesture {
        DragGesture(minimumDistance: 4, coordinateSpace: .global)
            .onChanged { value in
                guard resizeStart == nil else { return }
                dragOffset = value.translation
            }
            .onEnded { value in
                guard resizeStart == nil else { return }
                let size = self.size
                let end = CGPoint(x: origin.x + value.predictedEndTranslation.width + size.width / 2,
                                  y: origin.y + value.predictedEndTranslation.height + size.height / 2)
                let target = PluginStagePiPCorner.nearest(to: end, in: containerSize)
                withAnimation(.snappy) {
                    cornerRaw = target.rawValue
                    dragOffset = .zero
                }
            }
    }

    private var resizeGesture: some Gesture {
        DragGesture(minimumDistance: 1, coordinateSpace: .global)
            .onChanged { value in
                let start = resizeStart ?? size
                if resizeStart == nil { resizeStart = start }
                // The grip is on the side away from the snapped corner.
                let dx = corner.isLeading ? value.translation.width : -value.translation.width
                let dy = corner.isTop ? value.translation.height : -value.translation.height
                storedWidth = Double(min(max(start.width + dx, Self.minSize.width), maxSize.width))
                storedHeight = Double(min(max(start.height + dy, Self.minSize.height), maxSize.height))
            }
            .onEnded { _ in resizeStart = nil }
    }
}

// MARK: - Buttons

/// Small Liquid Glass circle button used by the stage header and PiP panel.
private struct PluginStageGlassButton: View {
    let title: String
    let systemImage: String
    let action: () -> Void

    var body: some View {
        Button {
            withAnimation(.snappy) { action() }
        } label: {
            Image(systemName: systemImage)
                .font(.system(size: 11, weight: .semibold))
                .frame(width: 26, height: 26)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: .circle)
        .help(title)
        .accessibilityLabel(title)
    }
}
