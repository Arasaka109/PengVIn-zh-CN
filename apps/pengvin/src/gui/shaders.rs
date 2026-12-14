use std::collections::VecDeque;
use std::io::BufRead;
use std::process::ExitCode;

use pengvin_gui::slint::ComponentHandle;
use pengvin_gui::{App, Ink, ShaderWindow};

use super::view::s;
use crate::run::channel::Progress;

pub(super) struct ShaderState {
    pub stage: &'static str,
    pub count: String,
    pub time: String,
    pub percent: String,
    pub fraction: f32,
}

#[derive(Default)]
pub(super) struct Preparation {
    total: u64,
    done: u64,
    failed: u64,
    samples: VecDeque<(u64, u64)>,
}

fn count(value: u64) -> String {
    if value < 1000 {
        value.to_string()
    } else {
        format!("{},{:03}", count(value / 1000), value % 1000)
    }
}

impl Preparation {
    pub fn reset(&mut self, app: &App<'_>, starting: bool) {
        *self = Self::default();
        app.set_shader_stage(s(if starting { "Checking shader cache…" } else { "" }));
        app.set_shader_count(s(""));
        app.set_shader_time(s(""));
        app.set_shader_percent(s(""));
    }

    fn remaining(&mut self, seconds: u64, done: u64) -> Option<u64> {
        if let Some(&(last, _)) = self.samples.back() && seconds < last {
            self.samples.clear();
        }
        if self.samples.back().is_none_or(|&(last, _)| seconds > last) {
            self.samples.push_back((seconds, done));
        }
        while self.samples.front().is_some_and(|&(at, _)| seconds - at > 12) {
            self.samples.pop_front();
        }
        let &(start, first) = self.samples.front()?;
        let span = seconds - start;
        let advanced = done.saturating_sub(first);
        if span < 5 || advanced < 16 || self.samples.iter().any(|&(at, n)| seconds - at >= 3 && n == done) {
            return None;
        }
        Some(((self.total - done) * span).div_ceil(advanced))
    }

    pub fn finish(&self, app: &App<'_>, incomplete: bool) {
        if incomplete {
            app.set_message(s("Shader preparation stopped early. See Diagnostics for details."));
        } else if self.failed > 0 {
            let what = if self.failed == 1 { "shader" } else { "shaders" };
            app.set_message(s(format!("{} {what} unavailable. See Diagnostics for details.", count(self.failed))));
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
        if !resuming { self.failed = p.failed; }
        let ready = self.done.saturating_sub(self.failed);
        let stage = if resuming {
            self.samples.clear();
            "Resuming shader compilation…"
        } else if done == self.total {
            "Finishing shaders…"
        } else {
            "Compiling shaders…"
        };
        let time = if resuming || done == self.total {
            String::new()
        } else {
            match self.remaining(p.seconds, done) {
                Some(1..=9) => "Less than 10s left".to_owned(),
                Some(left @ 10..=59) => format!("About {}s left", left.div_ceil(5) * 5),
                Some(left) => format!("About {} min left", ((left + 30) / 60).max(1)),
                None => format!("{}:{:02} elapsed", p.seconds / 60, p.seconds % 60),
            }
        };
        let count = if self.failed == 0 {
            format!("{} of {}", count(ready), count(self.total))
        } else {
            format!("{} ready, {} unavailable", count(ready), count(self.failed))
        };
        Some(ShaderState {
            stage,
            count,
            time,
            percent: format!("{}%", ready * 100 / self.total),
            fraction: ready as f32 / self.total as f32,
        })
    }

    pub fn show(&mut self, app: &App<'_>, p: Progress) {
        let Some(state) = self.update(p) else {
            return;
        };
        app.set_job(s(state.stage));
        app.set_shader_stage(s(state.stage));
        app.set_shader_count(s(state.count));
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
    if let Ok(preferences) = super::preferences::Preferences::load() {
        ui.global::<Ink>().set_theme(preferences.theme());
    }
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
        }
    }

    #[test]
    fn preparation_formats_progress_resume_and_finish() {
        let mut prep = Preparation::default();
        assert!(prep.update(progress(0, 0, 0, 0)).is_none());

        let first = prep.update(progress(500, 2000, 0, 4)).expect("non-zero total");
        assert_eq!(first.stage, "Compiling shaders…");
        assert_eq!(first.count, "500 of 2,000");
        assert_eq!(first.percent, "25%");
        assert_eq!(first.time, "0:04 elapsed");

        let resumed = prep.update(progress(400, 2000, 2, 10)).expect("resume");
        assert_eq!(resumed.stage, "Resuming shader compilation…");
        assert_eq!(resumed.count, "500 of 2,000");
        assert_eq!(resumed.time, "");

        let finished = prep.update(progress(2000, 2000, 3, 25)).expect("finish");
        assert_eq!(finished.stage, "Finishing shaders…");
        assert_eq!(finished.count, "1,997 ready, 3 unavailable");
        assert_eq!(finished.percent, "99%");
        assert_eq!(finished.time, "");
    }
}
