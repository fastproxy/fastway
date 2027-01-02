import AppKit
@testable import DesignSystem
import SwiftUI
import Testing

struct DataTableTests {
    private struct Row: Identifiable {
        let id: Int
    }

    @Test @MainActor
    func selectionFollowsIdentifiersAcrossSortingFilteringAndClearing() {
        _ = NSApplication.shared
        let table = DataTableView()
        table.allowsMultipleSelection = true
        table.addTableColumn(NSTableColumn(identifier: .init("id")))
        let scroll = NSScrollView()
        scroll.documentView = table
        func page(_ ids: [Int], selecting selected: Set<Int>) -> DataTable<Row> {
            DataTable(rows: ids.map(Row.init), grid: DataGrid(tracks: []), widths: .named("test"),
                      selection: .multiple(.constant(selected)), behavior: DataBehavior(cells: { _ in [] }), search: "", scope: [],
                      link: DataTableLink(), widthChanged: { _ in })
        }
        let coordinator = page([1, 2, 3], selecting: []).makeCoordinator()
        table.dataSource = coordinator
        table.delegate = coordinator
        coordinator.attach(table)
        coordinator.update(page([1, 2, 3], selecting: [2, 3]))
        #expect(table.selectedRowIndexes == [1, 2])
        coordinator.update(page([3, 1, 2], selecting: [2, 3]))
        #expect(table.selectedRowIndexes == [0, 2])
        coordinator.update(page([3, 1], selecting: [2, 3]))
        #expect(table.selectedRowIndexes == [0])
        coordinator.update(page([3, 1], selecting: []))
        #expect(table.selectedRowIndexes.isEmpty)
        coordinator.update(page([], selecting: [1]))
        #expect(table.numberOfRows == 0 && table.selectedRowIndexes.isEmpty)
    }
}
