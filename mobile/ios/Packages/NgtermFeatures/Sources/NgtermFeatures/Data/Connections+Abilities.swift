import NgtermCore

extension Connections {
    /// Tells the core what this app does, before the first machine connects.
    ///
    /// It follows the sessions of a desktop's windows as they change, with the questions they hold, and each machine
    /// hears that an iPhone or iPad answers them. Its terminal draws the images that programs print, so the core keeps
    /// them.
    internal func showWindows() {
        // a core that has stopped follows nothing
        try? core.setDevice(.iphone)
        try? core.followWindows(true)
        try? core.showImages(true)
    }
}
