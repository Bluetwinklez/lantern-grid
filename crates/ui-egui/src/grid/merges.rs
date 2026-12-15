// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use super::{CellRef, RangeRef, Sheet};

/// Keep the index across repaints and worksheet edits that leave the merge layout alone.
#[derive(Default)]
pub(crate) struct MergeIndex {
    sheet: Option<Weak<Sheet>>,
    ranges: Vec<RangeRef>,
    root: Option<Box<Node>>,
}

impl MergeIndex {
    pub(crate) fn update(&mut self, sheet: &Arc<Sheet>) {
        if self.sheet.as_ref().is_some_and(|old| old.as_ptr() == Arc::as_ptr(sheet)) {
            return;
        }
        self.sheet = Some(Arc::downgrade(sheet));
        if self.ranges == sheet.merges {
            return;
        }
        self.ranges.clone_from(&sheet.merges);
        let mut entries: Vec<_> = self.ranges.iter().copied().enumerate().collect();
        entries.sort_unstable_by_key(|(_, r)| (r.start.row, r.start.col));
        self.root = Node::build(&entries).map(Box::new);
    }
}

struct Node {
    bounds: RangeRef,
    kind: NodeKind,
}

enum NodeKind {
    Merge(usize),
    Branch(Box<Node>, Box<Node>),
}

impl Node {
    fn build(entries: &[(usize, RangeRef)]) -> Option<Self> {
        match entries {
            [] => None,
            [(i, range)] => Some(Self { bounds: *range, kind: NodeKind::Merge(*i) }),
            _ => {
                let (left, right) = entries.split_at(entries.len() / 2);
                let left = Box::new(Self::build(left)?);
                let right = Box::new(Self::build(right)?);
                let (a, b) = (left.bounds, right.bounds);
                let bounds = RangeRef::new(
                    CellRef::new(a.start.row.min(b.start.row), a.start.col.min(b.start.col)),
                    CellRef::new(a.end.row.max(b.end.row), a.end.col.max(b.end.col)),
                );
                Some(Self { bounds, kind: NodeKind::Branch(left, right) })
            }
        }
    }

    fn find(&self, cell: CellRef, near: &RangeRef, anchor_only: bool) -> Option<usize> {
        if !self.bounds.contains(cell) || !self.bounds.intersects(near) {
            return None;
        }
        match &self.kind {
            NodeKind::Merge(i) => (!anchor_only || cell == self.bounds.start).then_some(*i),
            // Imported layouts can overlap. Preserve the first match in original sheet order.
            NodeKind::Branch(left, right) => match (left.find(cell, near, anchor_only), right.find(cell, near, anchor_only)) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
        }
    }
}

/// Memoizes the sheet index's lookups for one quadrant, including its text-overflow margin.
pub(super) struct VisibleMerges<'a> {
    index: &'a MergeIndex,
    near: RangeRef,
    cells: RefCell<HashMap<CellRef, Option<RangeRef>>>,
}

impl<'a> VisibleMerges<'a> {
    pub(super) fn new(index: &'a MergeIndex, near: RangeRef) -> Self {
        Self { index, near, cells: RefCell::default() }
    }

    pub(super) fn at(&self, cell: CellRef) -> Option<RangeRef> {
        let root = self.index.root.as_ref()?;
        *self.cells.borrow_mut().entry(cell).or_insert_with(|| {
            root.find(cell, &self.near, false).map(|i| self.index.ranges[i])
        })
    }

    pub(super) fn anchored_at(&self, cell: CellRef) -> Option<RangeRef> {
        self.index.root.as_ref()?.find(cell, &self.near, true).map(|i| self.index.ranges[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_reuses_layout_and_invalidates_when_merges_change() {
        let mut sheet = Arc::new(Sheet::new("Sheet1"));
        let range = RangeRef::new(CellRef::new(2, 0), CellRef::new(9, 2));
        Arc::make_mut(&mut sheet).merges.push(range);
        let mut index = MergeIndex::default();
        index.update(&sheet);
        let root = |index: &MergeIndex| index.root.as_deref().map(std::ptr::from_ref);
        let original = root(&index);
        index.update(&sheet);
        Arc::make_mut(&mut sheet).name = "Renamed".into();
        index.update(&sheet);
        assert_eq!(root(&index), original);

        Arc::make_mut(&mut sheet).merges.clear();
        index.update(&sheet);
        assert_eq!(root(&index), None);
        assert_eq!(VisibleMerges::new(&index, range).at(range.end), None);
    }

    #[test]
    fn quadrant_lookup_preserves_overlap_order_and_offscreen_anchors() {
        let point = CellRef::new(4, 3);
        let first = RangeRef::new(CellRef::new(3, 1), point);
        let second = RangeRef::new(CellRef::new(1, 2), CellRef::new(5, 5));
        let mut sheet = Sheet::new("Sheet1");
        sheet.merges = vec![first, second];
        let mut index = MergeIndex::default();
        index.update(&Arc::new(sheet));
        let merges = VisibleMerges::new(&index, RangeRef::cell(point));
        assert_eq!(merges.at(point), Some(first));
        assert_eq!(merges.anchored_at(second.start), Some(second));
        assert_eq!(merges.at(CellRef::new(9, 9)), None);
    }
}
