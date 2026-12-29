import NgtermCore
import NgtermDesign
import SwiftUI

/// The held question a window opened from a list, in a sheet over it (mobile/android's `QuestionPrompt`).
///
/// Closing the sheet, by its button or a swipe, answers nothing: the question stays held on its machine. The time left
/// counts down each second.
internal struct QuestionPrompt: ViewModifier {
    @Environment(\.fixedNow)
    private var fixedNow

    internal let questions: Questions
    internal let onOpenSession: @MainActor (SessionKey) -> Void

    private var presented: Binding<ShownQuestion?> {
        Binding {
            questions.open
        } set: { question in
            if question == nil {
                questions.close()
            }
        }
    }

    internal func body(content: Content) -> some View {
        content
            .sheet(item: presented) { shown in
                NavigationStack {
                    // the sheet keeps the question it opened with; what became of it since is the model's
                    page(questions.open ?? shown)
                        .navigationTitle(String(localized: "Question"))
                        .navigationBarTitleDisplayMode(.inline)
                        .toolbar {
                            ToolbarItem(placement: .cancellationAction) {
                                Button(String(localized: "Close"), action: questions.close)
                                    .accessibilityIdentifier("question-close")
                            }
                        }
                }
                .ngtermTheme()
            }
    }

    @ViewBuilder
    private func page(_ question: ShownQuestion) -> some View {
        if let fixedNow {
            page(question, at: fixedNow)
        } else {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                page(question, at: context.date)
            }
        }
    }

    private func page(_ question: ShownQuestion, at now: Date) -> some View {
        QuestionPage(question: question, now: now, draft: draft(of: question)) { reply in
            questions.answer(reply)
        } onOpenSession: {
            questions.close()
            onOpenSession(question.key)
        }
    }

    private func draft(of question: ShownQuestion) -> Binding<AskDraft> {
        Binding {
            questions.open?.draft ?? question.draft
        } set: { draft in
            questions.keep(draft, of: question.id)
        }
    }
}

extension View {
    /// Shows the question `questions` has open in a sheet over this view; Open session closes it and calls
    /// `onOpenSession` with its session.
    @preconcurrency
    public func questionPrompt(
        _ questions: Questions,
        onOpenSession: @escaping @MainActor (SessionKey) -> Void
    ) -> some View {
        modifier(QuestionPrompt(questions: questions, onOpenSession: onOpenSession))
    }
}
