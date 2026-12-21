// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use lantern_grid_engine::cmd::formulas::{CalculatedWorkbook, CalculationJob, RecalculatedCells};

use super::{Json, SheetApp, background::Background};

/// An edit whose cells more formulas than this depend on is recalculated on a worker: the window
/// stays responsive, and the next command waits for the result (see
/// `Session::defer_recalc_over`).
pub(crate) const DEFER_RECALC_OVER: usize = 10_000;

pub(crate) struct PendingCalculation {
    id: &'static str,
    params: Json,
    job: Background<CalculatedWorkbook>,
}

impl SheetApp {
    pub(super) fn queue_calculation(&mut self, id: &str, params: &Json) -> Result<bool, String> {
        let id = match id {
            "formulas.calculateNow" => "formulas.calculateNow",
            "formulas.calculateSheet" => "formulas.calculateSheet",
            _ => return Ok(false),
        };
        let Some(d) = self.session.active() else { return Ok(false) };
        if self.session.macro_debug.is_some() || self.session.recorder.is_some() || d.calc.graph.len() < 4096 {
            return Ok(false);
        }
        if self.calculation.is_some() {
            return Err("A calculation is already in progress.".into());
        }
        let job = CalculationJob::new(d);
        let job = Background::start("workbook-calculation", move || job.calculate()).map_err(|e| e.to_string())?;
        self.calculation = Some(PendingCalculation { id, params: params.clone(), job });
        self.wake_background_logic = true;
        Ok(true)
    }

    pub(super) fn poll_calculation(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.calculation.as_ref().and_then(|pending| pending.job.poll(ctx)) {
            let Some(pending) = self.calculation.take() else { return };
            match result {
                Ok(calculated) if self.session.macro_debug.is_none() => {
                    calculated.finish(&mut self.session, pending.id, pending.params);
                }
                Ok(_) => {}
                Err(e) => self.alert(e.into()),
            }
        }
    }

    /// Hands a recalculation an edit left for later to a worker, unless one is already running.
    pub(super) fn start_deferred_calc(&mut self) {
        if self.deferred_calc.is_some() {
            return;
        }
        let Some(job) = self.session.take_deferred_recalc() else { return };
        match Background::start("edit-recalculation", move || job.calculate()) {
            Ok(job) => {
                self.deferred_calc = Some(job);
                self.wake_background_logic = true;
            }
            // No worker: recalculate here, as the edit would have.
            Err(_) => self.session.settle_deferred_recalc(),
        }
    }

    fn install_deferred_calc(&mut self, result: Result<RecalculatedCells, &'static str>) {
        // A result the workbook moved past is dropped and the workbook recalculated here.
        if !result.is_ok_and(|done| done.finish(&mut self.session)) {
            self.session.settle_deferred_recalc();
        }
    }

    /// Waits for the worker's recalculation and installs it, so what runs next reads current
    /// values. Nothing pending returns at once.
    pub(crate) fn finish_deferred_calc_now(&mut self) {
        if let Some(job) = self.deferred_calc.take() {
            let result = job.wait();
            self.install_deferred_calc(result);
        }
    }

    /// Installs a finished worker recalculation, and starts the next one an edit left.
    pub(super) fn poll_deferred_calc(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.deferred_calc.as_ref().and_then(|job| job.poll(ctx)) {
            self.deferred_calc = None;
            self.install_deferred_calc(result);
            ctx.request_repaint();
        }
        self.start_deferred_calc();
    }

    /// Whether an edit's recalculation is still running on a worker.
    pub fn deferred_calc_pending(&self) -> bool {
        self.deferred_calc.is_some()
    }
}

#[cfg(test)]
mod tests {
    use lantern_grid_engine::Session;
    use lantern_grid_engine::core::{CellRef, Value};
    use serde_json::json;

    /// A1 and 30 formulas reading it; the edit of A1 past `threshold` dependents.
    fn edit_a1(session: &mut Session) {
        session.execute("cell.set", json!({"cell": "A1", "input": "1"})).unwrap();
        for row in 1..=30 {
            session.execute("cell.set", json!({"cell": format!("B{row}"), "input": format!("=A1*{row}")})).unwrap();
        }
    }

    fn column_b(session: &Session) -> Vec<Value> {
        let sh = session.active().unwrap().wb.active().unwrap().clone();
        (0..30).map(|row| sh.value(CellRef::new(row, 1))).collect()
    }

    #[test]
    fn an_edit_past_the_threshold_schedules_a_background_calculation() {
        let mut sync = Session::new();
        sync.new_workbook();
        edit_a1(&mut sync);
        sync.execute("cell.set", json!({"cell": "A1", "input": "2"})).unwrap();

        let mut session = Session::new();
        session.new_workbook();
        session.defer_recalc_over = Some(10);
        edit_a1(&mut session);
        let mut app = crate::SheetApp::new(session, Default::default());
        assert_eq!(app.session.defer_recalc_over, Some(10), "a front end's own threshold is kept");
        app.run("cell.set", json!({"cell": "A1", "input": "2"})).unwrap();
        assert!(app.deferred_calc_pending(), "30 dependents > 10: calculated on a worker");
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.deferred_calc_pending() && std::time::Instant::now() < deadline {
            app.poll_deferred_calc(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!app.deferred_calc_pending());
        assert!(!app.session.recalc_deferred());
        assert_eq!(column_b(&app.session), column_b(&sync), "the worker's result is the synchronous one");

        // The next command waits for a running calculation, so it reads current values.
        app.run("cell.set", json!({"cell": "A1", "input": "3"})).unwrap();
        assert!(app.deferred_calc_pending());
        let b30 = app.run("cell.get", json!({"cell": "B30"})).unwrap();
        assert!(!app.deferred_calc_pending());
        assert_eq!(app.session.active().unwrap().wb.active().unwrap().value(CellRef::new(29, 1)), Value::Number(90.0), "{b30}");
    }
}
