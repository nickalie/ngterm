import SwiftUI
import UIKit
import VisionKit

/// The system's scanner (VisionKit) looking for QR codes in the camera's picture.
internal struct CodeScanner: UIViewControllerRepresentable {
    /// Hands on what the scanner finds, and that it stopped.
    @MainActor
    internal final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        private let onCode: @MainActor (String) -> Void
        private let onFailure: @MainActor () -> Void

        internal init(onCode: @escaping @MainActor (String) -> Void, onFailure: @escaping @MainActor () -> Void) {
            self.onCode = onCode
            self.onFailure = onFailure
        }

        internal func dataScanner(
            _: DataScannerViewController,
            didAdd addedItems: [RecognizedItem],
            allItems _: [RecognizedItem]
        ) {
            for case .barcode(let code) in addedItems {
                if let text = code.payloadStringValue {
                    onCode(text)
                }
            }
        }

        internal func dataScanner(
            _: DataScannerViewController,
            becameUnavailableWithError _: DataScannerViewController.ScanningUnavailable
        ) {
            onFailure()
        }

        internal func start(_ scanner: DataScannerViewController) {
            do {
                try scanner.startScanning()
            } catch {
                // told after this update of the view, which must not change what it shows
                Task { [onFailure] in
                    onFailure()
                }
            }
        }

        deinit {
            // nothing to release: the scanner goes with its view
        }
    }

    internal let onCode: @MainActor (String) -> Void
    internal let onFailure: @MainActor () -> Void

    internal static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator _: Coordinator) {
        scanner.stopScanning()
    }

    internal func makeCoordinator() -> Coordinator {
        Coordinator(onCode: onCode, onFailure: onFailure)
    }

    internal func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            qualityLevel: .balanced,
            isHighlightingEnabled: true
        )
        scanner.delegate = context.coordinator
        context.coordinator.start(scanner)
        return scanner
    }

    internal func updateUIViewController(_: DataScannerViewController, context _: Context) {
        // the scanner keeps what it was made with
    }
}
