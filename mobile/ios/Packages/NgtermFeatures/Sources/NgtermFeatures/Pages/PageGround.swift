import NgtermDesign

/// The ground under a page's documents, and the one place that says when it changes.
///
/// The core gives a themed document its colors and loads the page again for new ones. The machine can refuse that load,
/// so a themed document keeps the ground that it came with until the next one comes, and its text stays readable.
/// The core loads no other page again: that page takes each ground at once.
internal struct PageGround {
    /// The ground to draw now.
    internal private(set) var shown: RGB
    /// Whether a document of the page shows.
    internal private(set) var hasDocument = false
    // the ground of the next document
    private var wanted: RGB
    // the ground of the document that shows, while the next one is about to take its place
    private var replaced: RGB?
    private let isThemed: Bool

    /// The ground `first` of a page with no document yet, which the core gives its colors when it `isThemed`.
    internal init(_ first: RGB, isThemed: Bool) {
        shown = first
        wanted = first
        self.isThemed = isThemed
    }

    /// The pages' colors change, and `next` is the ground that goes with them.
    internal mutating func wear(_ next: RGB) {
        wanted = next
        // a themed document has its colors from the moment that it comes
        guard !isThemed || (!hasDocument && replaced == nil) else {
            return
        }
        shown = next
        if replaced != nil {
            replaced = next
        }
    }

    /// The web view has a new document, and shows it next: its scripts already ask for light or dark.
    internal mutating func comes() {
        replaced = replaced ?? shown
        shown = wanted
    }

    /// The document that came did not show after all: the one before it stays, if there is one.
    internal mutating func stays() {
        if let replaced {
            shown = hasDocument ? replaced : wanted
        }
        replaced = nil
    }

    /// A document shows; returns whether only the document knows its ground.
    ///
    /// It can be one from before, which comes back as it was drawn then, and the colors can change while it comes.
    internal mutating func commits() -> Bool {
        let isUnsure = isThemed && (replaced == nil || shown != wanted)
        replaced = nil
        hasDocument = true
        return isUnsure
    }

    /// The document that shows was drawn for `ground`; one that does not say so has the newest.
    internal mutating func drew(_ ground: RGB?) {
        if replaced == nil {
            shown = ground ?? wanted
        } else {
            replaced = ground ?? wanted
        }
    }

    /// The page's process ended, and its document is gone.
    internal mutating func ended() {
        hasDocument = false
        replaced = nil
        shown = wanted
    }
}
