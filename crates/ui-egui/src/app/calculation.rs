// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use lantern_grid_engine::cmd::formulas::{CalculatedWorkbook, CalculationJob};

use super::{Json, SheetApp, background::Background};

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
}
