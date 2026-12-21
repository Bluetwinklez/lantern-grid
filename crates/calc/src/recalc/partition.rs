// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Step 1 of multithreaded recalculation: splitting the formulas into groups that never read
//! each other, so each group could be calculated on its own thread. Nothing evaluates in parallel
//! yet; see "Multithreaded recalculation" in `docs/decisions.md` for the plan.

use lantern_grid_model::Workbook;

use super::graph::{Graph, HashMap, Key};

/// The groups [`Graph::independent_groups`] returns.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Partition {
    /// Formulas that must stay on one thread, in the order the serial pass uses today: the ones
    /// whose precedents are not known before they run (INDIRECT, OFFSET, names, volatile and
    /// unknown functions), spill anchors, and every formula linked to one of those.
    pub serial: Vec<Key>,
    /// Groups no formula of another group reads, each sorted; groups sorted by their first key.
    pub independent: Vec<Vec<Key>>,
}

/// Union-find over formula indices, with path halving.
struct Sets {
    parent: Vec<usize>,
}

impl Sets {
    fn new(n: usize) -> Self {
        Self { parent: (0..n).collect() }
    }

    fn find(&mut self, mut i: usize) -> usize {
        while let Some(&p) = self.parent.get(i) {
            if p == i {
                break;
            }
            let grand = self.parent.get(p).copied().unwrap_or(p);
            if let Some(slot) = self.parent.get_mut(i) {
                *slot = grand;
            }
            i = grand;
        }
        i
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb
            && let Some(slot) = self.parent.get_mut(ra.max(rb))
        {
            *slot = ra.min(rb);
        }
    }
}

impl Graph {
    /// Splits the formulas into groups that can be calculated without each other: two formulas
    /// share a group when one reads the other, directly or through other formulas. A formula
    /// whose precedents are dynamic, a spill anchor (its area can grow onto other cells), and
    /// whatever is linked to them go to [`Partition::serial`]. Reading the same constant cells
    /// does not link formulas: a constant is never written while formulas are calculated.
    pub fn independent_groups(&self, wb: &Workbook) -> Partition {
        let mut keys: Vec<Key> = self.nodes.keys().copied().collect();
        keys.sort_unstable();
        let index: HashMap<Key, usize> = keys.iter().enumerate().map(|(i, k)| (*k, i)).collect();
        // One extra element stands for "serial".
        let serial = keys.len();
        let mut sets = Sets::new(keys.len() + 1);
        let mut readers: Vec<Key> = Vec::new();
        for (i, &(sheet, cell)) in keys.iter().enumerate() {
            readers.clear();
            self.dependents(sheet, cell, &mut readers);
            if let Some(area) = wb.sheet(sheet).and_then(|s| s.spill_ranges.get(&cell)) {
                self.dependents_of_range(sheet, *area, &mut readers);
                sets.union(i, serial);
            }
            if self.dynamic.contains(&(sheet, cell)) {
                sets.union(i, serial);
            }
            for reader in &readers {
                if let Some(&j) = index.get(reader) {
                    sets.union(i, j);
                }
            }
        }
        let serial_root = sets.find(serial);
        let mut partition = Partition::default();
        let mut groups: HashMap<usize, Vec<Key>> = HashMap::default();
        for (i, k) in keys.iter().enumerate() {
            let root = sets.find(i);
            if root == serial_root {
                partition.serial.push(*k);
            } else {
                groups.entry(root).or_default().push(*k);
            }
        }
        // `keys` is sorted, so each group is too; order the groups by their first key.
        partition.independent = groups.into_values().collect();
        partition.independent.sort_unstable_by(|a, b| a.first().cmp(&b.first()));
        partition
    }
}

#[cfg(test)]
mod tests {
    use lantern_grid_core::CellRef;
    use lantern_grid_model::{Cell, Formula, Workbook};

    use crate::Calc;

    fn at(s: &str) -> (usize, CellRef) {
        (0, CellRef::parse(s).unwrap())
    }

    fn workbook(cells: &[(&str, &str)]) -> (Workbook, Calc) {
        let mut wb = Workbook::new();
        for (a, input) in cells {
            let cell = match input.strip_prefix('=') {
                Some(_) => Cell::formula(Formula::new(input)),
                None => Cell::value(lantern_grid_core::parse::parse_input(input, wb.date_system).value),
            };
            wb.sheet_mut(0).unwrap().cells.set(at(a).1, cell);
        }
        let mut calc = Calc::new();
        calc.recalc_all(&mut wb);
        (wb, calc)
    }

    #[test]
    fn chains_that_never_read_each_other_are_separate_groups() {
        let (wb, calc) = workbook(&[
            // Chain 1: A1 → B1 → C1.
            ("A1", "1"),
            ("B1", "=A1+1"),
            ("C1", "=B1*2"),
            // Chain 2 reads the same constant A1, and nothing of chain 1's formulas.
            ("A2", "5"),
            ("B2", "=A2*3+A1"),
            ("C2", "=B2-1"),
            // Alone.
            ("E1", "=A2"),
        ]);
        let p = calc.graph.independent_groups(&wb);
        assert!(p.serial.is_empty(), "{p:?}");
        // Keys sort by sheet, then row, then column: E1 comes before row 2.
        assert_eq!(p.independent, vec![vec![at("B1"), at("C1")], vec![at("E1")], vec![at("B2"), at("C2")]]);
    }

    #[test]
    fn a_formula_reading_two_chains_joins_them() {
        let (wb, calc) = workbook(&[("A1", "1"), ("B1", "=A1+1"), ("B2", "=A1+2"), ("C1", "=SUM(B1:B2)"), ("E5", "=7")]);
        let p = calc.graph.independent_groups(&wb);
        assert_eq!(p.independent, vec![vec![at("B1"), at("C1"), at("B2")], vec![at("E5")]]);
    }

    #[test]
    fn dynamic_precedents_and_spills_stay_serial() {
        let (wb, calc) = workbook(&[
            ("A1", "1"),
            ("B1", "=INDIRECT(\"A1\")"),
            ("C1", "=B1+1"),
            ("D1", "=SEQUENCE(3)"),
            ("E1", "=SUM(D1:D3)"),
            ("F1", "=RAND()"),
            ("G1", "=A1*2"),
        ]);
        let p = calc.graph.independent_groups(&wb);
        assert_eq!(p.serial, vec![at("B1"), at("C1"), at("D1"), at("E1"), at("F1")]);
        assert_eq!(p.independent, vec![vec![at("G1")]]);
        // Every formula is in exactly one place.
        let mut all: Vec<_> = p.serial.iter().chain(p.independent.iter().flatten()).copied().collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), calc.graph.len());
    }
}
