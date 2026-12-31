import NgtermCore
import UIKit

/// The images that a program prints on a ``TerminalView``.
///
/// Their pixels load off the main thread, one time for each, after the text of their frame. No frame is read until
/// they are here: the core has the pixels of the frame read last only. They go when the pane has a fresh terminal, when
/// the view leaves its window and when the app leaves the screen. When iOS asks for memory, those that the screen does
/// not draw go: the others would load again at once.
@preconcurrency
@MainActor
internal final class TerminalImages {
    private weak var view: TerminalView?
    private let store: ImageStore
    private let center: NotificationCenter
    private var observers: [any NSObjectProtocol] = []

    /// The load on its way.
    internal private(set) var load: Task<Void, Never>?

    /// The bytes of the pixels held.
    internal var bytes: Int {
        store.bytes
    }

    /// The images of the screen of `view`, at most `budget` bytes of them, with the app's notifications from `center`.
    internal init(view: TerminalView, center: NotificationCenter, budget: Int) {
        self.view = view
        self.center = center
        store = ImageStore(budget: budget)
        observe(UIApplication.didReceiveMemoryWarningNotification) { $0.store.trim() }
        observe(UIApplication.didEnterBackgroundNotification) { $0.release() }
    }

    // asks `pane` for the pixels of `images`, which it converts and scales as it is asked
    @concurrent
    private static func read(_ images: [TerminalImage], from pane: any PaneClient) async -> [ImagePixels?] {
        images.map { image in
            pane.image(id: image.key.id, generation: image.key.generation).flatMap(ImagePixels.init)
        }
    }

    private func observe(_ name: Notification.Name, _ act: @escaping @MainActor (TerminalImages) -> Void) {
        let observer = center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                if let self {
                    act(self)
                }
            }
        }
        observers.append(observer)
    }

    /// The pixels to draw for `image`; `nil` while there are none.
    internal func pixels(of image: TerminalImage) -> CGImage? {
        store.pixels(of: image)
    }

    /// The view took `update`: its images are the screen's now, and those with no pixels yet load.
    internal func took(_ update: FrameUpdate, on screen: TerminalScreen) {
        if update.header.full {
            // a fresh terminal's image is another picture, also under a key of the last one's: its first frame can be
            // here before `PaneAttached`
            store.clear()
        }
        if update.header.full || update.images != nil {
            store.show(screen.images)
        }
        let wanted = store.wanted
        guard load == nil, !wanted.isEmpty, let pane = view?.pane else {
            return
        }
        load = Task { [weak self] in
            let pixels = await Self.read(wanted, from: pane)
            if !Task.isCancelled {
                self?.take(pixels, of: wanted)
            }
        }
    }

    /// Lets go of the pixels.
    ///
    /// The rows keep what they drew. The next frame loads the images on the screen again; a view with no window and an
    /// app in the background read none.
    internal func release() {
        load?.cancel()
        load = nil
        store.clear()
        goOn()
    }

    private func take(_ pixels: [ImagePixels?], of loaded: [TerminalImage]) {
        load = nil
        let changed = store.take(pixels, of: loaded)
        if let view {
            view.redraw(rows: view.screen.imageRows.showing(changed))
        }
        goOn()
    }

    // lets the view read frames again: at once when more images wait, which load after the text of the next one
    private func goOn() {
        if store.wanted.isEmpty {
            view?.runLink()
        } else {
            view?.dirty()
        }
    }

    isolated deinit {
        load?.cancel()
        for observer in observers {
            center.removeObserver(observer)
        }
    }
}
