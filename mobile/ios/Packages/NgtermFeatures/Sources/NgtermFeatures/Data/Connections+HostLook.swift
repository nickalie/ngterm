extension Connections {
    /// Whether the attached sessions take the look of their machines; the core hears of each value once.
    ///
    /// The core says each session's look as it comes and as it changes, and that there is none once this is off.
    internal func useHostLook(_ usesLook: Bool) {
        guard usesLook != usesHostLook else {
            return
        }
        usesHostLook = usesLook
        guarded { try core.useHostLook(usesLook) }
    }
}
