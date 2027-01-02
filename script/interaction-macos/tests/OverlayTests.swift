import AppKit

@main
struct OverlayTests {
    static func main() async throws {
        guard ProcessInfo.processInfo.environment["YCODING_TEST_ISOLATED_MACOS"] == "1" else {
            LocalMacTest.requireConsole()
            return try await run()
        }
        try await run()
    }

    @MainActor
    private static func run() async throws {
        var failures = 0
        func check(_ condition: Bool, _ message: String) {
            if !condition { failures += 1; print(message) }
        }
        func refused(_ message: String, _ body: () throws -> Void) {
            do { try body(); check(false, message) } catch Refusal.invalidRequest {} catch { check(false, "\(message): \(error)") }
        }

        let size = CGSize(width: 400, height: 300)
        let control = CGRect(x: 150, y: 120, width: 120, height: 28)
        let local = CGRect(origin: .zero, size: size)

        let stroke = try OverlayLayout.shapes(kind: "freehand", control: nil, label: nil,
                                              points: [OverlayPoint(x: 0, y: 0), OverlayPoint(x: 0.5, y: 0.25), OverlayPoint(x: 1, y: 1)], in: size)
        check(stroke.count == 1 && stroke[0].kind == .freehand, "Points did not become one freehand stroke: \(stroke)")
        check(stroke[0].points == [CGPoint(x: 0, y: 0), CGPoint(x: 199.5, y: 74.75), CGPoint(x: 399, y: 299)],
              "Normalized points not mapped top-left onto the window: \(stroke[0].points)")
        check(stroke[0].points.allSatisfy { local.contains($0) }, "Stroke left the window")
        for (name, points) in [
            ("one point", [OverlayPoint(x: 0.1, y: 0.1)]),
            ("no points", []),
            ("past the right edge", [OverlayPoint(x: 0.1, y: 0.1), OverlayPoint(x: 1.01, y: 0.5)]),
            ("negative", [OverlayPoint(x: -0.01, y: 0.1), OverlayPoint(x: 0.5, y: 0.5)]),
            ("not a number", [OverlayPoint(x: .nan, y: 0.1), OverlayPoint(x: 0.5, y: 0.5)]),
            ("infinite", [OverlayPoint(x: 0.1, y: .infinity), OverlayPoint(x: 0.5, y: 0.5)]),
            ("too many", Array(repeating: OverlayPoint(x: 0.5, y: 0.5), count: 257)),
        ] {
            refused("Accepted \(name)") { _ = try OverlayLayout.shapes(kind: "freehand", control: nil, label: nil, points: points, in: size) }
        }
        let longest = try OverlayLayout.shapes(kind: "freehand", control: nil, label: nil,
                                               points: Array(repeating: OverlayPoint(x: 0.5, y: 0.5), count: 256), in: size)
        check(longest[0].points.count == 256, "Rejected the longest stroke")
        let two = [OverlayPoint(x: 0.25, y: 0.5), OverlayPoint(x: 0.75, y: 0.6)]
        let one = [OverlayPoint(x: 0.25, y: 0.5)]
        for (kind, points) in [("rectangle", one), ("circle", one), ("underline", one), ("arrow", one), ("freehand", one), ("pointer", two), ("label", two),
                               ("spotlight", two), ("blink", two), ("clear", two)] {
            refused("Accepted \(kind) with \(points.count) points") { _ = try OverlayLayout.shapes(kind: kind, control: control, label: "Set the limit", points: points, in: size) }
        }
        let box = try OverlayLayout.shapes(kind: "rectangle", control: nil, label: nil, points: two, in: size)
        check(box.count == 1 && box[0].kind == .rectangle && abs(box[0].rect.minX - 99.75) < 0.01 && abs(box[0].rect.maxX - 299.25) < 0.01
              && abs(box[0].rect.minY - 149.5) < 0.01 && abs(box[0].rect.maxY - 179.4) < 0.01,
              "Rectangle points did not frame their bounding box: \(box)")
        let dot = try OverlayLayout.shapes(kind: "pointer", control: nil, label: nil, points: one, in: size)
        check(dot.count == 1 && dot[0].kind == .pointer && abs(dot[0].rect.midX - 99.75) < 0.01 && abs(dot[0].rect.midY - 149.5) < 0.01,
              "Pointer not centered on its point: \(dot)")
        let named = try OverlayLayout.shapes(kind: "label", control: nil, label: "Here", points: one, in: size)
        check(named.count == 1 && named[0].kind == .label && named[0].label == "Here" && local.contains(named[0].rect) && abs(named[0].rect.midY - 149.5) < 1,
              "Label not placed at its point: \(named)")
        refused("Accepted a label point without text") { _ = try OverlayLayout.shapes(kind: "label", control: nil, label: nil, points: one, in: size) }
        let arrowed = try OverlayLayout.shapes(kind: "arrow", control: nil, label: nil, points: [OverlayPoint(x: 0.1, y: 0.1), OverlayPoint(x: 0.5, y: 0.2), OverlayPoint(x: 0.9, y: 0.9)], in: size)
        check(arrowed.count == 1 && arrowed[0].kind == .arrow && arrowed[0].points.count == 2 && hypot(arrowed[0].points[0].x - 39.9, arrowed[0].points[0].y - 29.9) < 0.01
              && hypot(arrowed[0].points[1].x - 359.1, arrowed[0].points[1].y - 269.1) < 0.01,
              "Arrow must run from the first to the last point: \(arrowed)")
        refused("Accepted a zero length arrow") { _ = try OverlayLayout.shapes(kind: "arrow", control: nil, label: nil, points: [two[0], two[0]], in: size) }
        let ringed = try OverlayLayout.shapes(kind: "circle", control: nil, label: "Set the limit", points: two, in: size)
        let ringBox = ringed[0].points.reduce(CGRect.null) { $0.union(CGRect(origin: $1, size: .zero)) }
        check(ringed.map(\.kind) == [.freehand, .arrow, .label] && ringBox.contains(CGPoint(x: 99.75, y: 149.5)) && ringBox.contains(CGPoint(x: 299.25, y: 179.3)),
              "Circle points must surround their bounding box: \(ringed.map(\.kind)) \(ringBox)")
        let under = try OverlayLayout.shapes(kind: "underline", control: nil, label: nil, points: two, in: size)
        check(under.count == 1 && under[0].points.count == 2 && abs(under[0].points[1].y - 179.4) < 0.01 && abs(under[0].points[0].x - 99.75) < 0.01, "Underline must follow its points: \(under)")
        let both = try OverlayLayout.shapes(kind: "freehand", control: control, label: nil, points: two, in: size)
        check(both.count == 1 && both[0].points == under[0].points, "Points must win over an element frame")
        for kind in ["circle", "underline", "rectangle", "pointer", "spotlight", "arrow", "label", "freehand"] {
            refused("Accepted \(kind) without a control or points") { _ = try OverlayLayout.shapes(kind: kind, control: nil, label: "Set the limit", in: size) }
        }

        let ring = try OverlayLayout.shapes(kind: "freehand", control: control, label: nil, in: size)
        check(ring.count == 1 && ring[0].points.count >= 32, "Element ring is not a dense stroke: \(ring)")
        let ringBounds = ring[0].points.reduce(CGRect.null) { $0.union(CGRect(origin: $1, size: .zero)) }
        check(ringBounds.contains(control), "Ring does not surround the control: \(ringBounds)")
        check(ring[0].points.first != ring[0].points.last, "Ring is a closed generated ellipse, not a hand-drawn loop")
        let circle = try OverlayLayout.shapes(kind: "circle", control: control, label: nil, in: size)
        check(circle == ring, "circle and the element ring differ")
        check(circle[0].points.allSatisfy { local.contains($0) }, "Ring left the window")

        let near = CGRect(x: 40, y: 120, width: 120, height: 28)
        let nearRing = try OverlayLayout.shapes(kind: "circle", control: near, label: nil, in: size)[0].points.reduce(CGRect.null) { $0.union(CGRect(origin: $1, size: .zero)) }
        let guided = try OverlayLayout.shapes(kind: "circle", control: near, label: "Set the\u{202E} limit", in: size)
        check(guided.map(\.kind) == [.freehand, .arrow, .label], "Ring, arrow and label expected: \(guided.map(\.kind))")
        check(guided[2].label == "Set the limit", "Label kept a format character")
        check(local.contains(guided[2].rect) && !guided[2].rect.intersects(near), "Label overlaps the control or leaves the window: \(guided[2].rect)")
        check(guided[1].points.count == 2 && local.contains(guided[1].points[0]) && local.contains(guided[1].points[1]), "Arrow left the window")
        check(nearRing.insetBy(dx: -12, dy: -12).contains(guided[1].points[1]) && !near.contains(guided[1].points[1]),
              "Arrow does not stop beside the ring: \(guided[1].points)")
        check(guided[2].rect.minX > near.maxX, "Label should sit to the right of a control with room: \(guided[2].rect)")
        let crowded = try OverlayLayout.shapes(kind: "circle", control: CGRect(x: 250, y: 120, width: 140, height: 28), label: "Set the limit", in: size)
        check(local.contains(crowded[2].rect) && !crowded[2].rect.intersects(CGRect(x: 250, y: 120, width: 140, height: 28)),
              "Crowded label overlaps the control or leaves the window: \(crowded[2].rect)")

        let underline = try OverlayLayout.shapes(kind: "underline", control: control, label: nil, in: size)
        check(underline.count == 1 && underline[0].kind == .freehand && underline[0].points.count >= 8, "Underline is not a stroke: \(underline)")
        check(underline[0].points.allSatisfy { $0.y > control.maxY - 1 && $0.y < control.maxY + 16 && local.contains($0) },
              "Underline is not under the control: \(underline[0].points)")
        let labelled = try OverlayLayout.shapes(kind: "label", control: control, label: "Parallel jobs", in: size)
        check(labelled.map(\.kind) == [.arrow, .label] && labelled[1].label == "Parallel jobs", "Label kind expected an arrow and text: \(labelled.map(\.kind))")
        refused("Accepted a label without text") { _ = try OverlayLayout.shapes(kind: "label", control: control, label: nil, in: size) }
        refused("Accepted an unknown kind") { _ = try OverlayLayout.shapes(kind: "blink", control: control, label: nil, in: size) }
        let placement = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 200, width: 400, height: 300), displayID: 1, scale: 2, space: 5)
        for shapes in [stroke, ring, guided, underline, labelled, box, dot, named, arrowed, ringed, under] {
            check((try? OverlayAnchor(placement: placement, revision: "r1", shapes: shapes)) != nil, "Layout was refused by the anchor: \(shapes.map(\.kind))")
        }

        let line = [CGPoint(x: 0, y: 0), CGPoint(x: 10, y: 0), CGPoint(x: 10, y: 10)]
        check(Ink.length(line) == 20, "Length of a polyline")
        check(Ink.prefix(line, fraction: 0) == [CGPoint(x: 0, y: 0)], "Empty reveal")
        check(Ink.prefix(line, fraction: 1) == line, "Full reveal")
        check(Ink.prefix(line, fraction: 0.75) == [CGPoint(x: 0, y: 0), CGPoint(x: 10, y: 0), CGPoint(x: 10, y: 5)], "Three quarters reveal")
        check(Ink.prefix(line, fraction: -3) == [CGPoint(x: 0, y: 0)] && Ink.prefix(line, fraction: 9) == line, "Reveal not clamped")
        let curve = Ink.smooth([CGPoint(x: 0, y: 0), CGPoint(x: 50, y: 40), CGPoint(x: 100, y: 0), CGPoint(x: 150, y: 40)])
        check(curve.first == CGPoint(x: 0, y: 0) && curve.last == CGPoint(x: 150, y: 40), "Smoothing moved the endpoints")
        check(curve.count > 4 && curve.count <= 4 * 8, "Smoothing sample count: \(curve.count)")
        check(curve.contains { abs($0.x - 50) < 1e-9 && abs($0.y - 40) < 1e-9 }, "Smoothing missed a control point")
        check(Ink.smooth([CGPoint(x: 1, y: 1)]) == [CGPoint(x: 1, y: 1)] && Ink.smooth([]).isEmpty, "Smoothing of tiny input")
        let arrow = Ink.arrow(from: CGPoint(x: 100, y: 50), to: CGPoint(x: 0, y: 50))
        check(arrow.shaft.first != nil && arrow.shaft.last == CGPoint(x: 0, y: 50), "Arrow shaft must end on the tip: \(arrow.shaft)")
        check(arrow.head.count >= 3 && arrow.head.contains { $0.x > 0 && $0.x < 20 }, "Arrow head sits behind the tip: \(arrow.head)")

        check(Reveal.fraction(.freehand, elapsed: 0) == 0 && Reveal.fraction(.freehand, elapsed: 0.7) == 1, "Stroke reveal window")
        check(Reveal.fraction(.arrow, elapsed: 0.5) == 0 && Reveal.fraction(.arrow, elapsed: 0.51 + 0.47) == 1, "Arrow reveal window")
        check(Reveal.fraction(.label, elapsed: 0.84) == 0 && Reveal.fraction(.label, elapsed: 0.84 + 0.28) == 1, "Label reveal window")
        check(Reveal.fraction(.rectangle, elapsed: 0) == 1 && Reveal.fraction(.spotlight, elapsed: 0) == 1 && Reveal.fraction(.pointer, elapsed: 0) == 1,
              "Instant shapes must be visible at once")
        let mid = Reveal.fraction(.freehand, elapsed: 0.35)
        check(mid > 0.2 && mid < 0.9, "Stroke reveal is not progressive: \(mid)")
        check(Reveal.fraction(.freehand, elapsed: 0, reducedMotion: true) == 1 && Reveal.fraction(.label, elapsed: 0, reducedMotion: true) == 1,
              "Reduced motion must skip the reveal")
        check(Reveal.duration >= 1.12, "Reveal duration does not cover the label: \(Reveal.duration)")

        var model = OverlayModel()
        let spotlight = OverlayShape(kind: .rectangle, rect: CGRect(x: 10, y: 10, width: 30, height: 20), points: [], label: nil)
        let other = OverlayShape(kind: .freehand, rect: .zero, points: [CGPoint(x: 1, y: 1), CGPoint(x: 9, y: 9)], label: nil)
        model.show(id: "a", shapes: [spotlight], at: 0, expiresMs: nil)
        model.show(id: "b", shapes: [other], at: 1, expiresMs: 2000)
        check(model.layers.map(\.id) == ["a", "b"], "Layers keep insertion order")
        model.show(id: "a", shapes: [other], at: 2, expiresMs: nil)
        check(model.layers.map(\.id) == ["a", "b"] && model.layers[0].shapes == [other] && model.layers[0].shownAt == 2, "Same id did not replace in place")
        model.show(id: nil, shapes: [spotlight], at: 3, expiresMs: nil)
        model.show(id: nil, shapes: [other], at: 4, expiresMs: nil)
        check(model.layers.count == 3 && model.layers.last?.shapes == [other], "An anonymous overlay must replace the previous anonymous one")
        model.clear(id: "b")
        check(model.layers.map(\.id).contains("b") == false && model.layers.count == 2, "Clear by id removed the wrong layers")
        model.clear(id: "missing")
        check(model.layers.count == 2, "Clearing an unknown id changed the model")
        model.show(id: "e", shapes: [other], at: 10, expiresMs: 1000)
        check(model.nextExpiry == 11, "Next expiry: \(String(describing: model.nextExpiry))")
        model.expire(at: 10.9)
        check(model.layers.contains { $0.id == "e" }, "Expired early")
        model.expire(at: 11)
        check(!model.layers.contains { $0.id == "e" }, "Did not expire")
        for index in 0..<20 { model.show(id: "n\(index)", shapes: [other], at: Double(20 + index), expiresMs: nil) }
        check(model.layers.count == OverlayModel.maximumLayers && model.layers.last?.id == "n19" && !model.layers.contains { $0.id == "n0" },
              "Layers not bounded to the newest \(OverlayModel.maximumLayers): \(model.layers.map(\.id))")
        model.beginPen(in: CGSize(width: 400, height: 300))
        check(model.penActive, "Pen did not start")
        model.strokeBegan(CGPoint(x: 5, y: 5))
        model.strokeMoved(CGPoint(x: 5.5, y: 5.5))
        model.strokeMoved(CGPoint(x: 40, y: 40))
        model.strokeEnded()
        model.strokeBegan(CGPoint(x: 50, y: 50))
        model.strokeMoved(CGPoint(x: 80, y: 90))
        model.strokeEnded()
        check(model.pen.count == 2 && model.pen[0].first == CGPoint(x: 5, y: 5) && model.pen[0].last == CGPoint(x: 40, y: 40), "Pen strokes: \(model.pen)")
        model.undo()
        check(model.pen.count == 1 && model.pen[0].last == CGPoint(x: 40, y: 40), "Undo did not remove the newest stroke")
        model.endPen()
        check(!model.penActive && model.pen.count == 1, "Exiting the pen must keep the marks")
        model.strokeBegan(CGPoint(x: 1, y: 1))
        check(model.pen.count == 1, "Gesture consumed while the pen was away")
        model.beginPen(in: CGSize(width: 400, height: 300))
        model.strokeBegan(CGPoint(x: -20, y: 500))
        model.strokeMoved(CGPoint(x: 999, y: -4))
        model.strokeEnded()
        check(model.pen.last == [CGPoint(x: 0, y: 299), CGPoint(x: 399, y: 0)], "Pen points not clamped into the drawing area: \(model.pen.last ?? [])")
        for index in 0..<(OverlayModel.maximumStrokes + 5) {
            model.strokeBegan(CGPoint(x: 1, y: 1))
            model.strokeMoved(CGPoint(x: 20 + Double(index % 300), y: 30))
            model.strokeEnded()
        }
        check(model.pen.count == OverlayModel.maximumStrokes, "Pen strokes unbounded: \(model.pen.count)")
        model.strokeBegan(CGPoint(x: 0, y: 0))
        for index in 0..<(OverlayModel.maximumPoints + 500) { model.strokeMoved(CGPoint(x: Double(index % 390) + 3, y: Double(index % 7) * 40)) }
        model.strokeEnded()
        check(model.pen.last?.count ?? 0 <= OverlayModel.maximumPoints, "Pen points unbounded")
        model.clear()
        check(model.layers.isEmpty && model.pen.isEmpty && !model.penActive && model.nextExpiry == nil, "Clear left state behind")

        _ = NSApplication.shared
        let canvasSize = CGSize(width: 400, height: 300)
        let canvas = OverlayCanvas(frame: CGRect(origin: .zero, size: canvasSize))
        canvas.reducedMotion = true
        let ink = NSColor(srgbRed: 255 / 255, green: 223 / 255, blue: 142 / 255, alpha: 1)
        func pixel(_ rep: NSBitmapImageRep, _ x: Int, _ y: Int) -> NSColor { rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) ?? .clear }
        func gold(_ color: NSColor) -> Bool {
            abs(color.redComponent - ink.redComponent) < 0.05 && abs(color.greenComponent - ink.greenComponent) < 0.05
                && abs(color.blueComponent - ink.blueComponent) < 0.05 && color.alphaComponent > 0.95
        }
        canvas.model.show(id: nil, shapes: [OverlayShape(kind: .freehand, rect: .zero, points: [CGPoint(x: 20, y: 150), CGPoint(x: 380, y: 150)], label: nil)], at: 0, expiresMs: nil)
        let rep = canvas.render(at: 5)
        check(rep.pixelsWide == 400 && rep.pixelsHigh == 300 || rep.pixelsWide == 800, "Render size \(rep.pixelsWide)x\(rep.pixelsHigh)")
        let scale = rep.pixelsWide / 400
        check(gold(pixel(rep, 200 * scale, 150 * scale)), "Stroke is not warm gold #ffdf8e: \(pixel(rep, 200 * scale, 150 * scale))")
        check(pixel(rep, 200 * scale, 100 * scale).alphaComponent == 0 && pixel(rep, 5 * scale, 5 * scale).alphaComponent == 0, "Canvas is not transparent around the stroke")
        let lineWidth = (0..<(20 * scale)).filter { gold(pixel(rep, 200 * scale, 140 * scale + $0)) }.count
        check(abs(Double(lineWidth) / Double(scale) - 3.3) < 1.2, "Stroke is not 3.3 pt wide: \(Double(lineWidth) / Double(scale))")
        let shadowed = (0..<(8 * scale)).contains { offset in
            let c = pixel(rep, 200 * scale, 152 * scale + offset)
            return c.alphaComponent > 0.05 && !gold(c)
        }
        check(shadowed, "Stroke has no subtle shadow")
        canvas.model.clear()
        let blank = canvas.render(at: 6)
        check((0..<(300 * scale)).allSatisfy { y in (0..<(400 * scale)).allSatisfy { pixel(blank, $0, y).alphaComponent == 0 } }, "Cleared canvas still draws")
        canvas.reducedMotion = false
        canvas.model.show(id: nil, shapes: [OverlayShape(kind: .freehand, rect: .zero, points: [CGPoint(x: 20, y: 150), CGPoint(x: 380, y: 150)], label: nil)], at: 0, expiresMs: nil)
        let early = canvas.render(at: 0.2)
        check(gold(pixel(early, 40 * scale, 150 * scale)) && pixel(early, 360 * scale, 150 * scale).alphaComponent == 0, "Stroke not revealed progressively")
        let penTarget = InteractionTarget(pid: 42, started: "100:1", bundleID: "local.synthetic.Canvas", windowID: 7)
        var penPlacement: WindowPlacement? = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 100, width: 400, height: 300), displayID: 1, scale: 2, space: nil)
        let penOverlay = LiveOverlay(target: penTarget, placement: { _ in penPlacement })
        var announced: [Bool] = []
        penOverlay.penChanged = { announced.append($0) }
        check(penOverlay.beginPen() && penOverlay.penActive && announced == [true], "Draw did not announce the pen: \(announced)")
        penOverlay.clear()
        check(!penOverlay.penActive && announced == [true, false], "Clear drawing left the pill drawing: \(announced)")
        check(penOverlay.beginPen() && announced == [true, false, true], "A single Draw after clear did not start the pen again: \(announced)")
        penOverlay.endPen()
        check(announced == [true, false, true, false], "Stop drawing did not announce: \(announced)")
        penOverlay.endPen()
        penOverlay.clear()
        check(announced.count == 4, "Repeated ends announced twice: \(announced)")
        check(penOverlay.beginPen(), "Pen did not restart")
        penPlacement = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 100, width: 500, height: 300), displayID: 1, scale: 2, space: nil)
        penOverlay.reproject()
        check(!penOverlay.penActive && announced.last == false, "A resized target left the pen on: \(announced)")
        penPlacement = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 100, width: 400, height: 300), displayID: 1, scale: 2, space: nil)
        check(penOverlay.beginPen(), "Pen did not start after resize")
        penPlacement = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 100, width: 400, height: 300), displayID: 2, scale: 2, space: nil)
        penOverlay.reproject()
        check(!penOverlay.penActive && announced.last == false, "Moving to another display left the pen on: \(announced)")
        check(penOverlay.beginPen(), "Pen did not start on the new display")
        penPlacement = nil
        penOverlay.reproject()
        check(!penOverlay.penActive && announced.last == false, "A lost target left the pen on: \(announced)")
        penPlacement = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 100, width: 400, height: 300), displayID: 2, scale: 2, space: nil)
        check(penOverlay.beginPen(), "Pen did not start before close")
        penOverlay.close()
        check(!penOverlay.penActive && announced.last == false, "Teardown left the pen on: \(announced)")

        let first = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 100, width: 400, height: 300), displayID: 1, scale: 2, space: nil)
        let resized = WindowPlacement(windowID: 7, bounds: CGRect(x: 100, y: 100, width: 500, height: 300), displayID: 1, scale: 2, space: nil)
        var inkPlacement: WindowPlacement? = first
        let inkOverlay = LiveOverlay(target: penTarget, placement: { _ in inkPlacement })
        let firstInk = try OverlayAnchor(placement: first, revision: "r1", shapes: [OverlayShape(kind: .spotlight, rect: CGRect(x: 10, y: 20, width: 120, height: 24), points: [], label: nil)])
        check(inkOverlay.show(firstInk) && inkOverlay.revision == "r1", "An anchored overlay was refused on its own window")
        inkPlacement = resized
        check(!inkOverlay.reproject() && inkOverlay.revision == nil && !inkOverlay.visible && inkOverlay.focus == nil,
              "A target change kept the old observation's ink: revision \(String(describing: inkOverlay.revision)), visible \(inkOverlay.visible)")
        let lateInk = try OverlayAnchor(placement: first, revision: "r1", shapes: [OverlayShape(kind: .spotlight, rect: CGRect(x: 10, y: 20, width: 120, height: 24), points: [], label: nil)])
        check(!inkOverlay.show(lateInk) && inkOverlay.revision == nil && !inkOverlay.visible,
              "A late old anchor drew on the changed target: revision \(String(describing: inkOverlay.revision)), visible \(inkOverlay.visible)")
        let freshInk = try OverlayAnchor(placement: resized, revision: "r2", shapes: [OverlayShape(kind: .spotlight, rect: CGRect(x: 440, y: 20, width: 50, height: 24), points: [], label: nil)])
        check(inkOverlay.show(freshInk) && inkOverlay.revision == "r2", "The new observation's anchor was refused on the changed target")
        inkOverlay.clear()
        check(inkOverlay.revision == nil && !inkOverlay.visible && inkOverlay.focus == nil, "Clear left anchored ink behind")
        inkOverlay.close()

        if let directory = ProcessInfo.processInfo.environment["YCODING_OVERLAY_RENDER_DIR"] {
            try blank.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: "\(directory)/cleared.png"))
            try early.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: "\(directory)/progress.png"))
            let fixture = canvas
            fixture.model.clear()
            fixture.reducedMotion = true
            let window = CGSize(width: 400, height: 300)
            let target = CGRect(x: 120, y: 120, width: 150, height: 30)
            for (name, kind, label) in [("ring-arrow-label", "circle", "Set the limit"), ("underline", "underline", nil), ("ring", "freehand", nil), ("label", "label", "Parallel jobs")] as [(String, String, String?)] {
                fixture.model.clear()
                fixture.model.show(id: nil, shapes: try OverlayLayout.shapes(kind: kind, control: target, label: label, in: window), at: 0, expiresMs: nil)
                try fixture.render(at: 5).representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: "\(directory)/\(name).png"))
            }
            fixture.model.clear()
            fixture.model.show(id: nil, shapes: try OverlayLayout.shapes(kind: "freehand", control: nil, label: nil,
                points: [OverlayPoint(x: 0.1, y: 0.8), OverlayPoint(x: 0.3, y: 0.4), OverlayPoint(x: 0.5, y: 0.7), OverlayPoint(x: 0.7, y: 0.3), OverlayPoint(x: 0.9, y: 0.6)], in: window), at: 0, expiresMs: nil)
            try fixture.render(at: 5).representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: "\(directory)/stroke.png"))
        }

        if failures > 0 { print("\(failures) overlay checks failed"); exit(1) }
        print("overlay tests passed")
    }
}
