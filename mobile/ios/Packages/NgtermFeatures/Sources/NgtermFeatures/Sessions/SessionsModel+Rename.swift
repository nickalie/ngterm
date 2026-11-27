import NgtermCore

extension SessionsModel {
    /// Opens the Rename session sheet for the session `sessionId`, now named `name`.
    public func openRename(sessionId: String, name: String) {
        renameSheet += 1
        renaming = RenameState(sessionId: sessionId, name: name)
    }

    /// Closes the Rename session sheet; a rename under way goes on, its new name shows in the list and its failure in
    /// ``notice``, and a sheet opened after it is not its.
    public func closeRename() {
        renameSheet += 1
        renaming = nil
    }

    /// Renames the sheet's session to `name`: the sheet closes once the machine has taken it, and a failure stays in
    /// the sheet, or goes to ``notice`` once the sheet is closed.
    @discardableResult
    public func rename(to name: String) -> Task<Void, Never>? {
        guard let open = renaming, open.takesRename(name) else {
            return nil
        }
        let mine = renameSheet
        renaming = RenameState(sessionId: open.sessionId, name: open.name, isRunning: true)
        return Task {
            do {
                try await graph.connections.renameSession(machineId: machineId, sessionId: open.sessionId, name: name)
                if renameSheet == mine {
                    renaming = nil
                }
            } catch let error as MobileError {
                // a sheet closed meanwhile has no one to tell: the failure goes to the banner
                if renameSheet == mine {
                    renaming = RenameState(sessionId: open.sessionId, name: open.name, failure: error.reason)
                } else {
                    notice = error.reason
                }
            } catch {
                // the task was cancelled: the core still renames it, and its listing shows the new name
                if renameSheet == mine {
                    renaming = RenameState(sessionId: open.sessionId, name: open.name)
                }
            }
        }
    }
}
