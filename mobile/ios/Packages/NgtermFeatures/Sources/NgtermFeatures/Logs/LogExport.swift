import CoreTransferable
import UniformTypeIdentifiers

/// The whole log as a text file for the share sheet, written when the sheet first asks for it.
internal struct LogExport: Transferable {
    internal static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(exportedContentType: .plainText) { export in
            SentTransferredFile(try await export.model.export(for: export.share))
        }
        .suggestedFileName(LogsModel.exportName)
    }

    /// The page whose log it is.
    internal let model: LogsModel
    /// The Share it is for.
    internal let share: LogShare
}
