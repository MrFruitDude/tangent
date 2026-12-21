import Foundation

/// Dragging a status within its category in Team settings › Workflow (PROP-02): the dragged row
/// follows the pointer, the rows it passes step aside, and letting go drops it on the row it
/// covers (`Workspace.dropState`). Rows have one fixed height.
public enum WorkflowDrag {
    /// The index the dragged row lands on after moving `translation` points (down is positive),
    /// kept inside the category: it takes a row's place once it covers more than half of it.
    public static func targetIndex(from index: Int, translation: Double, rowHeight: Double, count: Int) -> Int {
        guard count > 0, rowHeight > 0 else { return index }
        let steps = Int((translation / rowHeight).rounded())
        return min(max(index + steps, 0), count - 1)
    }

    /// How far the row at `index` moves while the row at `from` is dragged towards `target`:
    /// the dragged row itself follows the pointer (`translation`), the rows between step one row
    /// the other way, the rest stay.
    public static func offset(of index: Int, dragging from: Int, translation: Double, rowHeight: Double, count: Int) -> Double {
        if index == from { return translation }
        let target = targetIndex(from: from, translation: translation, rowHeight: rowHeight, count: count)
        if from < target, index > from, index <= target { return -rowHeight }
        if target < from, index >= target, index < from { return rowHeight }
        return 0
    }
}
