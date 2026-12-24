use std::collections::VecDeque;
use std::io::BufRead;
use std::process::ExitCode;

use pengvin_gui::locale::en;
use pengvin_gui::slint::ComponentHandle;
use pengvin_gui::{App, Ink, ShaderWindow};

use super::view::s;
use crate::run::channel::Progress;

/// The card's text is English for the window to translate, with the numbers apart.
pub(super) struct ShaderState {
    pub stage: &'static str,
    /// With `counts` in place of {ready}, {total} and {failed}.
    pub count: &'static str,
    pub counts: [String; 3],
    pub totals: [String; 4],
    /// With `clock` in place of its placeholder.
    pub time: &'static str,
    pub clock: String,
    pub percent: String,
    pub fraction: f32,
}

#[derive(Default)]
pub(super) struct Preparation {
    total: u64,
    done: u64,
    failed: u64,
    skipped: u64,
    compiled: u64,
    recovered: u64,
    /// Seconds, shaders done and work done, over the last 12 seconds.
    samples: VecDeque<(u64, u64, u64)>,
}

fn count(value: u64) -> String {
    if value < 1000 {
        value.to_string()
    } else {
        format!("{},{:03}", count(value / 1000), value % 1000)
    }
}

fn totals(state: &ShaderState) -> pengvin_gui::ShaderTotals {
    let [reused, recovered, compiled, left] = &state.totals;
    let [ready, total, failed] = &state.counts;
    pengvin_gui::ShaderTotals {
        reused: s(reused),
        recovered: s(recovered),
        compiled: s(compiled),
        left: s(left),
        ready: s(ready),
        total: s(total),
        failed: s(failed),
        clock: s(&state.clock),
    }
}

impl Preparation {
    pub fn reset(&mut self, app: &App<'_>, starting: bool) {
        *self = Self::default();
        app.set_shader_stage(s(if starting { en("Checking shader cache…") } else { "" }));
        app.set_shader_count(s(""));
        app.set_shader_totals(Default::default());
        app.set_shader_time(s(""));
        app.set_shader_percent(s(""));
    }

    /// The seconds left at the recent rate: of the shaders' estimated work where the run sends it,
    /// since the heavy shaders compile first, and of their count otherwise.
    fn remaining(&mut self, p: &Progress, done: u64) -> Option<u64> {
        let seconds = p.seconds;
        let work = p.work_done.min(p.work_total);
        if let Some(&(last, ..)) = self.samples.back() && seconds < last {
            self.samples.clear();
        }
        if self.samples.back().is_none_or(|&(last, ..)| seconds > last) {
            self.samples.push_back((seconds, done, work));
        }
        while self.samples.front().is_some_and(|&(at, ..)| seconds - at > 12) {
            self.samples.pop_front();
        }
        let &(start, first, first_work) = self.samples.front()?;
        let span = seconds - start;
        let advanced = done.saturating_sub(first);
        if span < 5 || advanced < 16 || self.samples.iter().any(|&(at, n, _)| seconds - at >= 3 && n == done) {
            return None;
        }
        let (left, advanced) = if p.work_total > 0 {
            (p.work_total - work, work.saturating_sub(first_work))
        } else {
            (self.total - done, advanced)
        };
        (advanced > 0).then(|| (left * span).div_ceil(advanced))
    }

    pub fn finish(&self, app: &App<'_>, incomplete: bool) {
        if incomplete {
            app.set_message(s(en("Shader preparation stopped early. See Diagnostics for details.")));
        } else if self.failed == 1 {
            app.set_message(s(en("1 shader unavailable. See Diagnostics for details.")));
        } else if self.failed > 1 {
            let failed = count(self.failed);
            app.set_message(s(super::said(en("{count} shaders unavailable. See Diagnostics for details."), &[("count", &failed)])));
        }
    }

    pub fn update(&mut self, p: Progress) -> Option<ShaderState> {
        if p.total == 0 {
            return None;
        }
        if self.total != p.total {
            *self = Self { total: p.total, ..Self::default() };
        }
        let done = p.done.min(self.total);
        let resuming = done < self.done;
        self.done = self.done.max(done);
        if !resuming {
            self.failed = p.failed.min(done);
            self.skipped = p.skipped.min(done - self.failed);
            self.compiled = p.compiled.min(done - self.failed - self.skipped);
            self.recovered = p.recovered.min(done - self.failed - self.skipped - self.compiled);
        }
        let total = self.total - self.skipped;
        let ready = self.done - self.failed - self.skipped;
        let stage = if resuming {
            self.samples.clear();
            en("Resuming shader compilation…")
        } else if done == self.total {
            en("Finishing shaders…")
        } else if p.compiled == 0 {
            en("Checking shader cache…")
        } else {
            en("Compiling shaders…")
        };
        let (time, clock) = if resuming || done == self.total {
            ("", String::new())
        } else {
            match self.remaining(&p, done) {
                Some(0..=9) => (en("Less than 10s left"), String::new()),
                Some(left @ 10..=59) => (en("About {count}s left"), (left.div_ceil(5) * 5).to_string()),
                Some(left) => (en("About {count} min left"), ((left + 30) / 60).max(1).to_string()),
                None => (en("{time} elapsed"), format!("{}:{:02}", p.seconds / 60, p.seconds % 60)),
            }
        };
        let reused = ready - self.compiled - self.recovered;
        let totals = [reused, self.recovered, self.compiled, self.total - self.done].map(count);
        let counts = [ready, total, self.failed].map(count);
        let count = if self.failed == 0 { en("{ready} of {total}") } else { en("{ready} ready, {failed} unavailable") };
        Some(ShaderState {
            stage,
            count,
            counts,
            totals,
            time,
            clock,
            percent: format!("{}%", (ready * 100).checked_div(total).unwrap_or(100)),
            fraction: if total == 0 { 1. } else { ready as f32 / total as f32 },
        })
    }

    pub fn show(&mut self, app: &App<'_>, p: Progress) {
        let Some(state) = self.update(p) else {
            return;
        };
        app.set_job(s(state.stage));
        app.set_shader_stage(s(state.stage));
        app.set_shader_count(s(state.count));
        app.set_shader_totals(totals(&state));
        app.set_shader_time(s(state.time));
        app.set_shader_percent(s(state.percent));
        app.set_job_progress(state.fraction);
    }
}

pub fn window() -> ExitCode {
    let ui = match ShaderWindow::new() {
        Ok(ui) => ui,
        Err(error) => {
            eprintln!("pengvin: the shader progress window cannot open: {error}");
            return ExitCode::FAILURE;
        }
    };
    super::dress(ui.global::<Ink>(), ui.global::<pengvin_gui::Locale>());
    let weak = ui.as_weak();
    if let Err(error) = std::thread::Builder::new()
        .name("shaders-progress".to_owned())
        .spawn(move || {
            let mut prep = Preparation::default();
            let stdin = std::io::stdin().lock();
            for line in stdin.lines() {
                let Ok(line) = line else { break };
                let Ok(progress) = serde_json::from_str::<Progress>(&line) else {
                    continue;
                };
                let Some(state) = prep.update(progress) else {
                    continue;
                };
                let weak = weak.clone();
                if pengvin_gui::slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_stage(s(state.stage));
                        ui.set_count(s(state.count));
                        ui.set_totals(totals(&state));
                        ui.set_time(s(state.time));
                        ui.set_percent(s(state.percent));
                        ui.set_fraction(state.fraction);
                    }
                })
                .is_err()
                {
                    break;
                }
            }
            let _ = pengvin_gui::slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    let _ = ui.hide();
                }
                let _ = pengvin_gui::slint::quit_event_loop();
            });
        })
    {
        eprintln!("pengvin: the shader progress reader cannot start: {error}");
        return ExitCode::FAILURE;
    }
    match ui.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pengvin: the shader progress window failed: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(done: u64, total: u64, failed: u64, seconds: u64) -> Progress {
        Progress {
            done,
            total,
            compiled: done.saturating_sub(failed),
            cached: 0,
            failed,
            seconds,
            work_done: 0,
            work_total: 0,
            recovered: 0,
            skipped: 0,
        }
    }

    #[test]
    fn the_shaders_left_out_are_counted_in_the_windows_language() {
        let _surface = pengvin_gui::Offscreen::new(400, 300).expect("offscreen window");
        let ui = pengvin_gui::AppWindow::new().unwrap();
        let mut prep = Preparation::default();
        prep.update(progress(10, 10, 3, 1));
        super::super::speaking("pt_BR", || prep.finish(&ui.global::<App>(), false));
        let translated = pengvin_gui::locale::lookup("pt_BR", "{count} shaders unavailable. See Diagnostics for details.");
        assert_eq!(ui.global::<App>().get_message(), pengvin_gui::locale::fill(&translated, "count", "3"));
    }

    #[test]
    fn the_time_left_follows_the_work_left_where_the_run_sends_it() {
        // Ten seconds in, the heavy shaders first: 20 of 10,000 shaders are done.
        let cases = [
            ("a quarter of the work is done", 250, 1000, Some(30)),
            ("a revision that sends no work", 0, 0, Some(4990)),
            ("no shader done had an estimate", 0, 1000, None),
        ];
        for (name, work_done, work_total, want) in cases {
            let mut prep = Preparation { total: 10_000, ..Preparation::default() };
            let start = Progress { work_total, ..progress(0, 10_000, 0, 0) };
            assert_eq!(prep.remaining(&start, 0), None, "case {name}, at the start");
            let later = Progress { work_done, work_total, ..progress(20, 10_000, 0, 10) };
            assert_eq!(prep.remaining(&later, 20), want, "case {name}");
        }
    }

    #[test]
    fn preparation_formats_progress_resume_and_finish() {
        let mut prep = Preparation::default();
        assert!(prep.update(progress(0, 0, 0, 0)).is_none());

        let first = prep.update(progress(500, 2000, 0, 4)).expect("non-zero total");
        assert_eq!(first.stage, "Compiling shaders…");
        assert_eq!((first.count, &first.counts[..2]), ("{ready} of {total}", &["500".to_owned(), "2,000".to_owned()][..]));
        assert_eq!(first.percent, "25%");
        assert_eq!((first.time, first.clock.as_str()), ("{time} elapsed", "0:04"));

        let resumed = prep.update(progress(400, 2000, 2, 10)).expect("resume");
        assert_eq!(resumed.stage, "Resuming shader compilation…");
        assert_eq!((resumed.count, &resumed.counts[..2]), ("{ready} of {total}", &["500".to_owned(), "2,000".to_owned()][..]));
        assert_eq!(resumed.time, "");

        let finished = prep.update(progress(2000, 2000, 3, 25)).expect("finish");
        assert_eq!(finished.stage, "Finishing shaders…");
        assert_eq!((finished.count, &finished.counts), ("{ready} ready, {failed} unavailable", &["1,997".to_owned(), "2,000".to_owned(), "3".to_owned()]));

        assert_eq!(finished.percent, "99%");
        assert_eq!(finished.time, "");
    }
}
