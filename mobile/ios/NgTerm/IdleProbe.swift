#if DEBUG
    import ObjectiveC
    import QuartzCore
    import UIKit

    /// Probe 2632: records each start and stop that XCTest counts, and the code that added the animation.
    @objc(NgtIdleProbe)
    internal final class IdleProbe: NSObject {
        private struct Event {
            let time: CFTimeInterval
            let what: String
            let state: UInt
            let detail: String
            let stack: [NSNumber]
        }

        private static let lock = NSLock()
        nonisolated(unsafe) private static var events: [Event] = []
        nonisolated(unsafe) private static var open: [UInt: Int] = [:]
        nonisolated(unsafe) private static var counted = 0
        nonisolated(unsafe) private static var early = 0
        nonisolated(unsafe) private static var stateClass: AnyClass?
        nonisolated(unsafe) private static var adds: [String: (count: Int, stack: [NSNumber])] = [:]
        private static let kept = 3_000
        private static let shown = 260

        private static func note(_ what: String, _ state: AnyObject, _ detail: String) {
            let pointer = UInt(bitPattern: Unmanaged.passUnretained(state).toOpaque())
            let stack = Array(Thread.callStackReturnAddresses.dropFirst(2).prefix(60))
            lock.lock()
            defer { lock.unlock() }
            if what == "add" {
                let chain = detail.components(separatedBy: ") ").last ?? detail
                let sum = adds[chain]?.count ?? 0
                adds[chain] = (sum + 1, stack)
            }
            if what == "START" {
                counted += 1
                open[pointer, default: 0] += 1
            } else if what == "STOP" {
                if counted == 0 {
                    early += 1
                } else {
                    counted -= 1
                }
                open[pointer, default: 0] -= 1
                if open[pointer] == 0 {
                    open[pointer] = nil
                }
            }
            events.append(
                Event(time: CACurrentMediaTime(), what: what, state: pointer, detail: detail, stack: stack)
            )
            if events.count > kept {
                events.removeFirst(kept / 3)
            }
        }

        private static func about(_ animation: CAAnimation) -> String {
            let path = (animation as? CAPropertyAnimation)?.keyPath ?? "-"
            return "\(type(of: animation)) \(path) duration=\(animation.duration) begin=\(animation.beginTime)"
        }

        private static func isCounted(_ animation: CAAnimation) -> AnyObject? {
            guard let delegate = animation.delegate as AnyObject?, let stateClass,
                (delegate as? NSObject)?.isKind(of: stateClass) == true
            else {
                return nil
            }
            return delegate
        }

        internal static func install() {
            guard let found = NSClassFromString("UIViewAnimationState") else {
                return
            }
            stateClass = found
            wrapStart(found)
            wrapStop(found)
            wrapAdd()
            wrapRemove()
        }

        /// Variant "public": nothing turns the view animations on again.
        internal static func holdOffPublic() {
            guard let method = class_getClassMethod(UIView.self, #selector(UIView.setAnimationsEnabled(_:))) else {
                return
            }
            let block: @convention(block) (AnyObject, ObjCBool) -> Void = { _, _ in
                // the view animations stay off
            }
            method_setImplementation(method, imp_implementationWithBlock(block))
        }

        /// Variant "private": a system block that asks for animations runs without them.
        internal static func holdOffPrivate() {
            let selector = NSSelectorFromString("_performWithAnimation:")
            guard let method = class_getClassMethod(UIView.self, selector) else {
                return
            }
            let block: @convention(block) (AnyObject, @convention(block) () -> Void) -> Void = { _, body in
                body()
            }
            method_setImplementation(method, imp_implementationWithBlock(block))
        }

        private static func wrapStart(_ found: AnyClass) {
            typealias Call = @convention(c) (AnyObject, Selector, AnyObject?) -> Void
            let selector = NSSelectorFromString("animationDidStart:")
            guard let method = class_getInstanceMethod(found, selector) else {
                return
            }
            let old = unsafeBitCast(method_getImplementation(method), to: Call.self)
            let block: @convention(block) (AnyObject, AnyObject?) -> Void = { state, animation in
                IdleProbe.note("start-in", state, (animation as? CAAnimation).map(IdleProbe.about) ?? "no animation")
                old(state, selector, animation)
                IdleProbe.note("START", state, String(describing: type(of: state)))
            }
            method_setImplementation(method, imp_implementationWithBlock(block))
        }

        private static func wrapStop(_ found: AnyClass) {
            typealias Call = @convention(c) (AnyObject, Selector, AnyObject?, ObjCBool) -> Void
            let selector = NSSelectorFromString("animationDidStop:finished:")
            guard let method = class_getInstanceMethod(found, selector) else {
                return
            }
            let old = unsafeBitCast(method_getImplementation(method), to: Call.self)
            let block: @convention(block) (AnyObject, AnyObject?, ObjCBool) -> Void = { state, animation, finished in
                let detail = (animation as? CAAnimation).map(IdleProbe.about) ?? "no animation"
                IdleProbe.note("stop-in", state, "\(detail) finished=\(finished.boolValue)")
                old(state, selector, animation, finished)
                IdleProbe.note("STOP", state, "")
            }
            method_setImplementation(method, imp_implementationWithBlock(block))
        }

        private static func wrapAdd() {
            typealias Call = @convention(c) (CALayer, Selector, CAAnimation, NSString?) -> Void
            let selector = #selector(CALayer.add(_:forKey:))
            guard let method = class_getInstanceMethod(CALayer.self, selector) else {
                return
            }
            let old = unsafeBitCast(method_getImplementation(method), to: Call.self)
            let block: @convention(block) (CALayer, CAAnimation, NSString?) -> Void = { layer, animation, key in
                if let state = IdleProbe.isCounted(animation) {
                    IdleProbe.note("add", state, "key=\(key ?? "-") \(IdleProbe.about(animation)) on \(IdleProbe.place(layer))")
                }
                old(layer, selector, animation, key)
            }
            method_setImplementation(method, imp_implementationWithBlock(block))
        }

        private static func wrapRemove() {
            typealias Call = @convention(c) (CALayer, Selector, NSString) -> Void
            let selector = #selector(CALayer.removeAnimation(forKey:))
            guard let method = class_getInstanceMethod(CALayer.self, selector) else {
                return
            }
            let old = unsafeBitCast(method_getImplementation(method), to: Call.self)
            let block: @convention(block) (CALayer, NSString) -> Void = { layer, key in
                if let animation = layer.animation(forKey: key as String), let state = IdleProbe.isCounted(animation) {
                    IdleProbe.note("remove", state, "key=\(key) on \(IdleProbe.place(layer))")
                }
                old(layer, selector, key)
            }
            method_setImplementation(method, imp_implementationWithBlock(block))
        }

        private static func place(_ layer: CALayer) -> String {
            var names: [String] = []
            var next: CALayer? = layer
            while let now = next, names.count < 7 {
                names.append(now.delegate.map { String(describing: type(of: $0)) } ?? String(describing: type(of: now)))
                next = now.superlayer
            }
            return "\(Unmanaged.passUnretained(layer).toOpaque()) \(layer.frame) " + names.joined(separator: " < ")
        }

        @objc
        internal static func report() -> NSString {
            lock.lock()
            defer { lock.unlock() }
            var lines = ["counted=\(counted) stops-before-a-start=\(early) events=\(events.count)"]
            for (chain, sum) in adds {
                let stack = sum.stack.map { "@0x" + String($0.uintValue, radix: 16) }.joined(separator: " ")
                lines.append("ADDS \(sum.count) \(chain)")
                lines.append("        stack \(stack)")
            }
            for (state, count) in open {
                lines.append("OPEN state=0x\(String(state, radix: 16)) count=\(count)")
            }
            let held = Set(open.keys)
            let tail = events.count - shown
            for (index, event) in events.enumerated() where index >= tail || held.contains(event.state) {
                let mark = held.contains(event.state) ? "HELD" : "    "
                let stack = event.stack.map { "@0x" + String($0.uintValue, radix: 16) }.joined(separator: " ")
                let isLong = held.contains(event.state) || index >= events.count - 60
                let state = String(event.state, radix: 16)
                lines.append("\(mark) \(event.time) \(event.what) 0x\(state) \(event.detail)")
                if isLong, event.what != "START", event.what != "STOP" {
                    lines.append("        stack \(stack)")
                }
            }
            return lines.joined(separator: "\n") as NSString
        }

        deinit {
            // nothing to release
        }
    }
#endif
