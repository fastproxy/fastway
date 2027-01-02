public import SwiftUI

extension View {
    public func pageSearch(text: Binding<String>, isSearching: Binding<Bool>, prompt: String) -> some View {
        modifier(PageSearch(text: text, isSearching: isSearching, prompt: prompt))
    }
}

private struct PageSearch: ViewModifier {
    @Binding var text: String
    @Binding var isSearching: Bool
    let prompt: String
    @FocusState private var focused: Bool

    func body(content: Content) -> some View {
        content
            .searchable(text: $text, placement: .toolbar, prompt: prompt)
            .searchFocused($focused)
            .task(id: isSearching) {
                guard isSearching else { return }
                focused = true
                isSearching = false
            }
    }
}
