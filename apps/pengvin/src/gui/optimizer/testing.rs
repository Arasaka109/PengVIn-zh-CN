use std::path::PathBuf;

use super::{App, Candidate, Machine, Reading, Review, s};
use super::super::said;
use pengvin_gui::locale::en;
use crate::{
    benchmark::{self, Report},
    run::{Reporter, child},
    settings::{FrameGeneration, Settings},
};
use anyhow::{Result, ensure};

pub(in crate::gui) struct Job {
    config: PathBuf,
    original: String,
    profile: Option<String>,
    source: Settings,
    current: super::model::Current,
    machine: Machine,
    review: Review,
    limit: usize,
    full: bool,
}

pub(in crate::gui) struct Outcome {
    review: Review,
    note: String,
}

impl Candidate {
    fn reading(
        self,
        source: &Settings,
        report: &Report,
        card_peak_mib: Option<u64>,
    ) -> Result<Reading> {
        let p = &report.evidence.provenance;
        let mut display = source.display.clone();
        display.upscaler = self.upscaler;
        display.upscaler_quality = self.quality;
        let provider =
            benchmark::provenance::upscaler_name(&display, display.fidelityfx().preset());
        ensure!(
            p.output_extent_px == Some(self.size.into())
                && p.render_extent_px == Some(self.render.into())
                && p.upscaler.as_deref() == Some(&provider)
                && p.frame_generation == Some(self.generation != FrameGeneration::Off)
                && (self.generation == FrameGeneration::Off
                    || report
                        .evidence
                        .launch_snapshot
                        .as_ref()
                        .is_some_and(|snapshot| {
                            snapshot.requested_generation(
                                self.generation,
                                source.display.frame_generation_frames.get(),
                            )
                        })),
            en("The resolution, upscaler or frame generation changed during testing.")
        );
        let shown = benchmark::stats::summarize_shown(&report.evidence);
        let displayed = shown.as_ref().map(|stats| stats.mean_fps);
        let stats = report
            .statistics
            .as_ref()
            .ok_or_else(|| benchmark::tuning::missing_rendered(displayed))?;
        ensure!(
            stats.mean_fps.is_finite() && stats.mean_fps > 0.,
            en("Missing rendered FPS.")
        );
        let measured = benchmark::stats::diagnose(&report.evidence)
            .segments
            .into_iter()
            .find(|s| s.segment == benchmark::Segment::Measured)
            .ok_or_else(|| anyhow::anyhow!("Missing measured frame times."))?;
        let hitches = measured.stutter_count.unwrap_or_default();
        let shader_hitch = hitches == 1
            && measured
                .worst_frames
                .first()
                .and_then(|f| f.work)
                .is_some_and(|w| w.urgent_compiles > 0 || w.urgent_links > 0);
        Ok(Reading {
            average: stats.mean_fps,
            low: stats.low_1_percent_fps,
            displayed,
            pacing_ms: shown
                .filter(|s| self.generation != FrameGeneration::Off && s.interval_count >= 100)
                .map(|s| s.pacing_p95_delta_ms),
            hitches,
            worst_ms: stats.max_frame_ms,
            shader_hitch,
            peak_vram_mib: stats.sampled_peak_vram_bytes.map(|bytes| bytes >> 20),
            card_peak_mib,
        })
    }
}

impl Job {
    pub(in crate::gui) fn run(mut self, reporter: &Reporter) -> Outcome {
        let result = self.test(
            |job, candidate, pass| {
                // Said on the window's thread, which knows the window's language.
                let (full, original, limit) = (job.full, candidate.original, job.limit);
                super::super::post(move |app| {
                    let (pass, limit) = (pass.to_string(), limit.to_string());
                    let label = match (full, original) {
                        (true, true) => said(en("Current settings in Rush hour"), &[]),
                        (true, false) => said(en("Verifying with Rush hour"), &[]),
                        (false, true) => said(en("Current settings · {pass} of {limit}"), &[("pass", &pass), ("limit", &limit)]),
                        (false, false) => said(en("City test {pass} of {limit}"), &[("pass", &pass), ("limit", &limit)]),
                    };
                    app.optimizer_ui().set_progress(s(label));
                });
                let gpu = &job.machine.gpu;
                let edits = candidate.edits(&job.source, &job.machine, &job.current);
                let (report, card_peak_mib) = benchmark::tuning::measure(
                    &job.original,
                    job.profile.as_deref(),
                    (gpu.vendor, gpu.device),
                    &edits,
                    job.full,
                    reporter,
                )?;
                candidate.reading(&job.source, &report, card_peak_mib)
            },
            child::stopped,
        );
        let note = match result {
            Ok(()) => String::new(),
            Err(error) => error.to_string(),
        };
        Outcome {
            review: self.review,
            note,
        }
    }

    fn test(
        &mut self,
        measure: impl Fn(&Self, Candidate, usize) -> Result<Reading>,
        stopped: impl Fn() -> bool,
    ) -> Result<()> {
        let compare_full = self.full && self.review.compare_full();
        let mut candidate = if compare_full {
            self.review.search.original.expect("tested current profile")
        } else {
            self.review.shown
        };
        for pass in 1..=self.limit {
            if stopped() {
                break;
            }
            let current = match std::fs::read_to_string(&self.config) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                other => other?,
            };
            ensure!(
                self.original == current,
                en("Settings changed. Reopen the optimizer.")
            );
            let reading = measure(self, candidate, pass)?;
            if stopped() {
                break;
            }
            ensure!(
                reading.metric(self.review.search.goal).is_some(),
                en("Too few rendered frames for a 1% low. Try average FPS.")
            );
            if self.full {
                if compare_full {
                    self.review.verified_current = Some(reading);
                } else {
                    self.review.verified = Some(reading);
                    self.review.verified_current = None;
                }
                break;
            }
            // Test the proposal first. A comparison uses one slot of the same
            // batch and must never launch a profile with known crash settings.
            let compare = pass == 1
                && self.limit > 1
                && !candidate.original
                && self.review.search.comparison().is_none()
                && !candidate
                    .edits(&self.source, &self.machine, &self.current)
                    .is_empty()
                && !(self.source.display.full_reflections && self.source.display.ray_regeneration)
                && !self
                    .current
                    .iter()
                    .any(|(key, value)| crate::graphics_ui::warning(key, Some(value)).is_some());
            self.review.clear_verification();
            let search = &mut self.review.search;
            search.results.retain(|(c, _)| *c != candidate);
            search.results.push((candidate, reading));
            self.review.shown = search.best().expect("a valid measurement");
            if compare && let Some(original) = search.original {
                candidate = original;
                continue;
            }
            let Some(next) = search.next() else { break };
            candidate = next;
        }
        Ok(())
    }
}

impl App {
    pub(in crate::gui) fn tuning_job(&self, full: bool, automatic: bool) -> Job {
        let borrow = self.optimizer.borrow();
        let dialog = borrow.as_ref().expect("optimizer open");
        let ui = self.optimizer_ui();
        ui.set_note(s(""));
        ui.set_progress(s(en("Preparing test…")));
        Job {
            config: dialog.source.file.clone(),
            original: dialog.original.clone(),
            profile: dialog.source.profile.clone(),
            source: dialog.source.settings.clone(),
            current: dialog.current.clone(),
            machine: dialog.machine.clone(),
            review: dialog.review.clone().expect("recommendation shown"),
            limit: if full || !automatic {
                1
            } else {
                ui.get_limit().clamp(1, 10) as usize
            },
            full,
        }
    }

    pub(in crate::gui) fn finish_tuning(&self, outcome: Outcome, stopped: bool) {
        let mut borrow = self.optimizer.borrow_mut();
        let Some(dialog) = borrow.as_mut() else {
            return;
        };
        let ui = self.optimizer_ui();
        dialog.review = Some(outcome.review);
        dialog.show(&ui);
        if stopped {
            ui.set_note(s(en("Test stopped. Your profile is unchanged.")));
        } else if !outcome.note.is_empty() {
            ui.set_note(s(outcome.note));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Fsr4Preset, Goal, Output, Search, Setup, Upscaler};
    use super::*;
    use crate::{graphics_ui, settings::Flag};
    use pengvin_gpu::vk::context::Adapter;

    fn machine() -> Machine {
        Machine {
            gpu: Adapter {
                vendor: 0x1002,
                device: 0x7550,
                name: "Radeon".into(),
                integrated: false,
                local_vram_mib: 16384,
                preference: 0,
            },
            driver: "radv",
            monitor: (3840, 2160),
            threads: 16,
            upscalers: vec![Upscaler::Title, Upscaler::Off, Upscaler::Fsr4],
            generators: vec![FrameGeneration::Off, FrameGeneration::Fsr],
            regeneration: true,
        }
    }

    fn source() -> Settings {
        let mut s = Settings::default();
        s.display.output = Some(Output::Size(3840, 2160));
        s.display.upscaler = Upscaler::Fsr4;
        s.display.upscaler_quality = Fsr4Preset::Balanced;
        s
    }

    fn reading(average: f64, low: f64) -> Reading {
        Reading {
            average,
            low: Some(low),
            displayed: Some(average * 2.),
            pacing_ms: None,
            hitches: 0,
            worst_ms: 1000. / low,
            shader_hitch: false,
            peak_vram_mib: None,
            card_peak_mib: None,
        }
    }

    fn job(folder: &std::path::Path) -> Job {
        let source = source();
        let machine = machine();
        let setup = Setup {
            generation: None,
            ..Setup::from_settings(&source)
        };
        let search = Search::new(
            &source,
            &machine,
            setup,
            Goal {
                priority: 4,
                ..Goal::default()
            },
        )
        .unwrap();
        let shown = search.next().unwrap();
        Job {
            config: folder.join("config.toml"),
            original: String::new(),
            current: Default::default(),
            profile: None,
            source,
            machine,
            review: Review {
                search,
                shown,
                verified: None,
                verified_current: None,
            },
            limit: 3,
            full: false,
        }
    }

    #[test]
    fn changing_the_rendered_target_metric_changes_the_most_detailed_qualifying_choice() {
        let temp = tempfile::tempdir().unwrap();
        let mut job = job(temp.path());
        let search = &mut job.review.search;
        for (level, average, low) in [(10, 56., 43.), (7, 65., 53.), (4, 78., 62.)] {
            let mut candidate = job.review.shown;
            candidate.level = level;
            candidate.detail = f64::from(level);
            search.results.push((candidate, reading(average, low)));
        }
        for (target, lows, level) in [
            (60., false, 7),
            (60., true, 4),
            (90., false, 4),
            (40., true, 10),
        ] {
            search.goal.fps = Some(target);
            search.goal.lows = lows;
            assert_eq!(
                search.best().unwrap().level,
                level,
                "target {target}, lows {lows}"
            );
        }
    }

    #[test]
    fn balanced_keeps_near_tied_detail_only_if_slow_frames_and_the_target_hold_up() {
        let temp = tempfile::tempdir().unwrap();
        let mut job = job(temp.path());
        let search = &mut job.review.search;
        search.goal.priority = 2;
        let first = search.next().unwrap();
        search.results.push((first, reading(34.15, 28.02)));
        let mut detailed = first;
        detailed.detail += 1.;
        detailed.level += 1;
        let close = reading(33.40, 27.74);
        for (result, target, expected) in [
            (close, None, detailed),
            (close, Some(34.), first),
            (reading(33.40, 26.), None, first),
            (
                Reading {
                    hitches: 1,
                    ..close
                },
                None,
                first,
            ),
        ] {
            search.goal.fps = target;
            search.results.push((detailed, result));
            assert_eq!(search.best(), Some(expected), "{result:?} {target:?}");
            search.results.pop();
        }
        search.goal.priority = 0;
        search.results.push((detailed, close));
        assert_eq!(search.best(), Some(first));
    }

    #[test]
    fn tuning_keeps_locked_fields_and_the_best_valid_result_and_separates_verification() {
        let temp = tempfile::tempdir().unwrap();
        let mut job = job(temp.path());
        let first = job.review.shown;
        job.review.search.goal.fps = Some(60.);
        job.limit = 2;
        job.test(
            |_, c, pass| {
                assert_eq!(
                    (c.size, c.upscaler, c.quality),
                    ((3840, 2160), Upscaler::Fsr4, Fsr4Preset::Balanced)
                );
                Ok(match pass {
                    1 => reading(40., 30.),
                    2 => reading(38., 32.),
                    _ => panic!("exceeded the limit"),
                })
            },
            || false,
        )
        .unwrap();
        assert_eq!(job.review.search.results.len(), 2);
        assert_ne!(job.review.search.results[1].0, first);
        assert_eq!(job.review.shown, first);
        job.full = true;
        assert!(!job.review.compare_full());
        job.test(
            |_, c, _| {
                assert_eq!(c, first);
                Ok(Reading {
                    hitches: 2,
                    worst_ms: 118.,
                    ..reading(55., 42.)
                })
            },
            || false,
        )
        .unwrap();
        assert_eq!(job.review.search.results.len(), 2);
        assert_eq!(job.review.verified.unwrap().average, 55.);
        assert!(job.review.compare_full());
        assert!(!job.review.prefer_current());
        job.test(
            |_, c, pass| {
                assert!(c.original);
                assert_eq!(pass, 1);
                Ok(reading(50., 40.))
            },
            || false,
        )
        .unwrap();
        assert!(job.review.prefer_current());
        assert!(!job.review.compare_full());
        assert_eq!(job.review.search.best(), Some(first));
        assert_eq!(job.review.search.results.len(), 2);
        job.full = false;
        job.limit = 1;
        job.test(|_, _, _| Ok(reading(41., 31.)), || false).unwrap();
        assert!(job.review.verified.is_none() && job.review.verified_current.is_none());
        assert!(!job.config.exists());
    }

    #[test]
    fn auto_tuning_compares_current_graphics_inside_the_limit_and_avoids_a_stutter_regression() {
        let temp = tempfile::tempdir().unwrap();
        let mut job = job(temp.path());
        let proposed = job.review.shown;
        job.test(
            |job, candidate, pass| {
                assert_eq!(candidate.size, (3840, 2160));
                assert_eq!(candidate.quality, Fsr4Preset::Balanced);
                Ok(match pass {
                    1 => {
                        assert_eq!(candidate, proposed);
                        Reading {
                            hitches: 4,
                            ..reading(48., 22.)
                        }
                    }
                    2 => {
                        assert!(candidate.original);
                        assert!(
                            candidate
                                .edits(&job.source, &job.machine, &job.current)
                                .is_empty()
                        );
                        reading(36., 28.)
                    }
                    3 => {
                        assert!(job.review.shown.original);
                        assert!(!candidate.original && candidate.predicted > proposed.predicted);
                        reading(40., 31.)
                    }
                    _ => panic!("test limit exceeded"),
                })
            },
            || false,
        )
        .unwrap();
        let results = &job.review.search.results;
        assert_eq!(results.len(), 3);
        assert_eq!(job.review.shown, results[2].0);
    }

    #[test]
    fn the_current_profile_never_bypasses_a_display_lock_or_a_crash_warning() {
        let temp = tempfile::tempdir().unwrap();
        let mut job = job(temp.path());
        let setup = Setup {
            quality: Some(Fsr4Preset::NativeAA),
            ..Setup::from_settings(&job.source)
        };
        let search = Search::new(&job.source, &job.machine, setup, job.review.search.goal).unwrap();
        assert!(search.original.is_none());
        job.current
            .insert("graphics.rt_local_shadows".into(), "high".into());
        job.test(
            |_, candidate, _| {
                assert!(!candidate.original);
                Ok(reading(35., 28.))
            },
            || false,
        )
        .unwrap();
    }

    #[test]
    fn current_settings_win_when_a_higher_mean_hides_worse_frame_times() {
        let temp = tempfile::tempdir().unwrap();
        for proposal in [
            reading(41., 20.),
            Reading {
                hitches: 3,
                ..reading(41., 29.)
            },
            Reading {
                hitches: 1,
                worst_ms: 147.,
                ..reading(41., 29.)
            },
            Reading {
                pacing_ms: Some(8.),
                ..reading(41., 29.)
            },
        ] {
            let mut job = job(temp.path());
            job.limit = 2;
            job.test(
                |_, c, _| {
                    Ok(if c.original {
                        Reading {
                            pacing_ms: Some(1.),
                            ..reading(35., 28.)
                        }
                    } else {
                        proposal
                    })
                },
                || false,
            )
            .unwrap();
            assert!(job.review.shown.original);
        }
    }

    #[test]
    fn a_shader_compile_on_the_only_hitch_does_not_trigger_a_texture_downgrade() {
        let temp = tempfile::tempdir().unwrap();
        let job = job(temp.path());
        let c = job.review.shown;
        let mut durations = [20; 120];
        durations[10] = 147;
        for (compile_on, expect_adjustment) in [(13, false), (14, true)] {
            let mut evidence = benchmark::stats::test_fixture::complete_run(&durations);
            evidence.provenance.record_display(
                c.size.into(),
                c.render.into(),
                "fsr4:balanced".into(),
                false,
            );
            for event in &mut evidence.events {
                if let benchmark::EventKind::Present {
                    present_id,
                    work: Some(work),
                    ..
                } = &mut event.kind
                    && present_id.0 == compile_on
                {
                    work.urgent_compiles = 2;
                }
            }
            let result = c
                .reading(
                    &job.source,
                    &benchmark::cli::report(evidence),
                    Some(15 * 1024),
                )
                .unwrap();
            let mut search = job.review.search.clone();
            search.results.push((c, result));
            assert_eq!(search.next().is_some(), expect_adjustment, "{result:?}");
        }
    }

    #[test]
    fn memory_pressure_trials_limit_streaming_before_sacrificing_nearby_detail() {
        let temp = tempfile::tempdir().unwrap();
        let mut job = job(temp.path());
        let search = &mut job.review.search;
        search.goal.fps = Some(60.);
        let first = job.review.shown;
        search.results.push((
            first,
            Reading {
                hitches: 6,
                peak_vram_mib: Some(15 * 1024),
                ..reading(40., 12.)
            },
        ));
        let next = search.next().unwrap();
        let changes = |candidate: Candidate| {
            candidate
                .edits(&job.source, &job.machine, &job.current)
                .into_iter()
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let before = changes(first);
        let after = changes(next);
        assert_eq!(
            before["graphics.texture_quality"],
            after["graphics.texture_quality"]
        );
        assert!(
            after["graphics.max_tex_upgrades_per_frame"]
                .as_integer()
                .unwrap()
                < before["graphics.max_tex_upgrades_per_frame"]
                    .as_integer()
                    .unwrap()
        );
        assert_eq!(first.size, next.size);
        assert_eq!(first.render, next.render);
        search.results.push((next, reading(39., 31.)));
        assert_eq!(search.best(), Some(next), "neither run reaches the target");
    }

    #[test]
    fn an_estimated_peak_alone_can_offer_a_streaming_trial() {
        use crate::benchmark::{EventKind, cli, stats::test_fixture::complete_run};

        let temp = tempfile::tempdir().unwrap();
        let job = job(temp.path());
        let c = job.review.shown;
        let mut display = job.source.display.clone();
        (display.upscaler, display.upscaler_quality) = (c.upscaler, c.quality);
        let intervals: Vec<u32> = (0..600).map(|n| if n % 100 == 50 { 200 } else { 17 }).collect();
        for (gib, offers) in [(12, false), (15, true)] {
            let mut evidence = complete_run(&intervals);
            for event in &mut evidence.events {
                if let EventKind::Resources { vram_bytes, vram_estimated, .. } = &mut event.kind {
                    (*vram_bytes, *vram_estimated) = (Some(gib << 30), true);
                }
            }
            let p = &mut evidence.provenance;
            p.output_extent_px = Some(c.size.into());
            p.render_extent_px = Some(c.render.into());
            p.upscaler = Some(benchmark::provenance::upscaler_name(&display, display.fidelityfx().preset()));
            p.frame_generation = Some(c.generation != FrameGeneration::Off);
            let report = cli::report(evidence);
            assert!(report.statistics.as_ref().unwrap().sampled_peak_vram_estimated);
            let reading = c.reading(&job.source, &report, None).unwrap();
            assert_eq!(reading.peak_vram_mib, Some(gib * 1024));
            assert_eq!(job.review.search.lighter_trial(c, reading).is_some(), offers, "{gib} GiB");
        }
    }

    #[test]
    fn full_route_pressure_can_offer_a_streaming_trial_without_rescoring_the_city() {
        let temp = tempfile::tempdir().unwrap();
        let mut job = job(temp.path());
        let review = &mut job.review;
        let city = review.shown;
        review.search.results.push((city, reading(40., 35.)));
        assert!(review.adjustment().is_none());
        review.verified = Some(Reading {
            hitches: 7,
            peak_vram_mib: Some(12 * 1024),
            card_peak_mib: Some(13 * 1024),
            ..reading(38., 20.)
        });
        assert!(review.adjustment().is_none());
        review.verified.as_mut().unwrap().card_peak_mib = Some(15 * 1024);
        let lighter = review.adjustment().unwrap();
        let edits = lighter.edits(&job.source, &job.machine, &job.current);
        assert!(
            edits
                .iter()
                .any(|(key, value)| *key == "graphics.texture_streaming_quality"
                    && value.as_str() == Some("low"))
        );
        assert_eq!(review.search.best(), Some(city));
        assert_eq!(review.search.results.len(), 1);
    }

    #[test]
    fn one_test_stops_with_an_untried_adjustment_when_the_target_is_missed() {
        let temp = tempfile::tempdir().unwrap();
        let mut job = job(temp.path());
        job.review.search.goal.fps = Some(60.);
        job.limit = 1;
        job.test(
            |_, _, pass| {
                assert_eq!(pass, 1);
                Ok(reading(40., 30.))
            },
            || false,
        )
        .unwrap();
        let suggestion = job.review.search.next().unwrap();
        assert_ne!(suggestion, job.review.shown);
        assert!(suggestion.predicted > job.review.shown.predicted);
    }

    #[test]
    fn cancelled_failed_or_unscorable_tests_stop_before_any_adjustment() {
        let temp = tempfile::tempdir().unwrap();
        let mut job = job(temp.path());
        let first = job.review.shown;
        job.review.search.goal.lows = true;
        let cancel = std::cell::Cell::new(false);
        job.test(
            |_, _, _| {
                cancel.set(true);
                Ok(reading(65., 42.))
            },
            || cancel.get(),
        )
        .unwrap();
        assert!(
            job.test(|_, _, _| anyhow::bail!("launch failed"), || false)
                .is_err()
        );
        assert!(
            job.test(
                |_, _, _| Ok(Reading {
                    low: None,
                    ..reading(60., 42.)
                }),
                || false
            )
            .is_err()
        );
        assert!(job.review.search.results.is_empty());
        assert_eq!(job.review.shown, first);
        assert!(!job.config.exists());
    }

    #[test]
    fn display_fallbacks_and_missing_rendered_frames_cannot_score() {
        let temp = tempfile::tempdir().unwrap();
        let job = job(temp.path());
        let c = job.review.shown;
        let mut evidence = benchmark::stats::test_fixture::complete_run(&[20; 120]);
        evidence.provenance.record_display(
            c.size.into(),
            c.render.into(),
            "fsr4:balanced".into(),
            c.generation != FrameGeneration::Off,
        );
        let mut report = benchmark::cli::report(evidence);
        assert!(c.reading(&job.source, &report, None).is_ok());
        let actual = report.evidence.provenance.clone();
        for change in ["output", "render", "upscaler", "generation"] {
            let p = &mut report.evidence.provenance;
            *p = actual.clone();
            match change {
                "output" => p.output_extent_px = Some([2560, 1440]),
                "render" => p.render_extent_px = None,
                "upscaler" => p.upscaler = Some("fsr3:balanced".into()),
                _ => p.frame_generation = actual.frame_generation.map(|v| !v),
            }
            assert!(c.reading(&job.source, &report, None).is_err(), "{change}");
        }
        report.evidence.provenance = actual;
        report.statistics = None;
        assert!(c.reading(&job.source, &report, None).is_err());
    }

    #[test]
    fn a_running_generator_cannot_stand_in_for_a_different_backend_or_multiplier() {
        let temp = tempfile::tempdir().unwrap();
        let mut job = job(temp.path());
        std::fs::write(&job.config, "").unwrap();
        job.source.display.frame_generation = FrameGeneration::Xefg;
        let mut c = job.review.shown;
        c.generation = FrameGeneration::Xefg;
        let mut evidence = benchmark::stats::test_fixture::complete_run(&[20; 120]);
        evidence.provenance.record_display(
            c.size.into(),
            c.render.into(),
            "fsr4:balanced".into(),
            true,
        );
        for (backend, multiplier, valid) in
            [("xefg", 2, true), ("xefg", 3, false), ("lite", 2, false)]
        {
            let flags = [
                Flag::set(&format!("display.frame_generation={backend}")).unwrap(),
                Flag::set(&format!("display.frame_generation_frames={multiplier}")).unwrap(),
            ];
            let resolved = crate::settings::resolve(Some(&job.config), None, &flags).unwrap();
            evidence.launch_snapshot = Some(benchmark::provenance::sanitize_snapshot(
                evidence.run_id.clone(),
                [],
                resolved.entries(),
            ));
            let report = benchmark::cli::report(evidence.clone());
            assert_eq!(
                c.reading(&job.source, &report, None).is_ok(),
                valid,
                "{backend} {multiplier}×"
            );
        }
    }

    #[test]
    fn hardware_and_render_size_change_the_recommendation_without_relaxing_the_target() {
        let mut source = source();
        let mut machine = machine();
        let goal = Goal {
            priority: 4,
            fps: Some(50.),
            lows: false,
        };
        let recommend = |source: &Settings, machine: &Machine| {
            Search::new(source, machine, Setup::from_settings(source), goal)
                .unwrap()
                .next()
                .unwrap()
        };
        let balanced = recommend(&source, &machine);
        source.display.upscaler_quality = Fsr4Preset::NativeAA;
        let native = recommend(&source, &machine);
        assert!(native.level < balanced.level);
        source.display.upscaler_quality = Fsr4Preset::Balanced;
        machine.gpu.integrated = true;
        machine.gpu.local_vram_mib = 1024;
        let limited = recommend(&source, &machine);
        assert!(limited.level < balanced.level);
        assert_eq!(limited.render, balanced.render);
        let edits = limited.edits(&source, &machine, &Default::default());
        assert!(
            edits
                .iter()
                .any(|(k, v)| *k == "graphics.texture_quality" && v.as_str() == Some("medium"))
        );
    }

    /// The estimated frame time with settings close to the Series X preset: medium quality with ray-traced
    /// lighting and reflections.
    fn series_x_ms(driver: &'static str, device: u32, output: (u32, u32), upscaler: Upscaler) -> f64 {
        let mut s = source();
        s.display.output = Some(Output::Size(output.0, output.1));
        s.display.upscaler = upscaler;
        s.display.upscaler_quality = Fsr4Preset::Quality;
        s.display.frame_generation = FrameGeneration::Off;
        let mut machine = machine();
        machine.gpu = Adapter { vendor: 0x10de, device, name: "GeForce RTX".into(), ..machine.gpu };
        machine.driver = driver;
        machine.upscalers = vec![Upscaler::Off, Upscaler::Dlss];
        let search = Search::new(&s, &machine, Setup::from_settings(&s), Goal::default()).unwrap();
        1000. / search.candidates.iter().find(|c| c.level == 6).unwrap().predicted
    }

    #[test]
    fn nvidia_estimates_stay_near_the_posted_results() {
        // Single runs, and the scene, the resolution and the build all move them: 25 % either way.
        for (driver, device, output, upscaler, posted) in [
            ("nvidia", 0x2c05, (1920, 1080), Upscaler::Dlss, 44.2), // RTX 5070 Ti, four stops (`main` in #74)
            ("nvidia", 0x2805, (1920, 1080), Upscaler::Off, 70.0),  // RTX 4060 Ti 16 GB, seven stops (`main` in #74)
            ("nvk", 0x2c05, (1920, 1080), Upscaler::Off, 70.6),     // RTX 5070 Ti, busy downtown (#98)
            ("nvk", 0x2709, (1920, 1080), Upscaler::Off, 84.1),     // RTX 4070, seven stops (#98)
        ] {
            let ms = series_x_ms(driver, device, output, upscaler);
            assert!((0.75..=1.25).contains(&(ms / posted)), "{driver} {device:04x}: {ms:.1} for {posted}");
        }
    }

    #[test]
    fn an_nvidia_card_without_a_result_is_not_taken_for_a_fast_one() {
        let ms = |driver, device| series_x_ms(driver, device, (1920, 1080), Upscaler::Off);
        assert!(ms("nvk", 0x2c05) > 1.1 * ms("nvidia", 0x2c05), "the driver counts");
        for (driver, known) in [("nvidia", [0x2c05, 0x2805]), ("nvk", [0x2c05, 0x2786])] {
            // An RTX 4090 with 24 GB: more memory than any card with a result, and no result.
            assert!(known.iter().all(|&card| ms(driver, 0x2684) > ms(driver, card)), "{driver}");
        }
    }

    #[test]
    fn the_first_suggestion_for_an_rx_9070_xt_stays() {
        let s = source();
        let goal = Goal { priority: 2, ..Goal::default() };
        let c = Search::new(&s, &machine(), Setup::from_settings(&s), goal).unwrap().next().unwrap();
        assert_eq!((c.level, c.render, format!("{:.2}", c.predicted)), (6, (2256, 1264), "51.05".into()));
    }

    #[test]
    fn texture_detail_and_streaming_share_memory_with_the_locked_display_settings() {
        let mut s = source();
        s.display.frame_generation = FrameGeneration::Xefg;
        s.display.ray_regeneration = true;
        s.display.full_reflections = true;
        let mut machine = machine();
        for (gib, mode, priority, texture, streaming, detail) in [
            (8, Fsr4Preset::Balanced, 2, "medium", "low", "half"),
            (12, Fsr4Preset::Balanced, 2, "high", "medium", "full"),
            (16, Fsr4Preset::Balanced, 0, "ultra", "medium", "full"),
            (16, Fsr4Preset::Balanced, 4, "ultra", "medium", "full"),
            (16, Fsr4Preset::NativeAA, 4, "high", "medium", "full"),
            (24, Fsr4Preset::NativeAA, 4, "ultra", "high", "full"),
        ] {
            s.display.upscaler_quality = mode;
            machine.gpu.local_vram_mib = gib * 1024;
            let goal = Goal {
                priority,
                ..Goal::default()
            };
            let c = Search::new(&s, &machine, Setup::from_settings(&s), goal)
                .unwrap()
                .next()
                .unwrap();
            let edits: std::collections::BTreeMap<_, _> = c
                .edits(&s, &machine, &Default::default())
                .into_iter()
                .collect();
            assert_eq!(edits["graphics.texture_quality"].as_str(), Some(texture));
            assert_eq!(
                edits["graphics.texture_streaming_quality"].as_str(),
                Some(streaming)
            );
            assert_eq!(edits["display.texture_detail"].as_str(), Some(detail));
            assert_eq!(edits["display.full_reflections"].as_bool(), Some(false));
            assert!(!edits.contains_key("display.frame_generation"));
            assert!(!edits.contains_key("display.upscaler_quality"));
        }
    }

    #[test]
    fn monitor_defaults_and_explicit_sizes_match_the_title_in_the_trial() {
        let mut source = source();
        let mut machine = machine();
        for (physical, matched) in [
            ((1600, 900), (1280, 720)),
            ((1366, 768), (1280, 720)),
            ((1920, 1200), (1920, 1200)),
            ((3440, 1440), (3440, 1440)),
            ((3840, 2160), (3840, 2160)),
        ] {
            machine.monitor = physical;
            let explicit = Output::Size(physical.0, physical.1);
            for (output, expected) in [
                (None, matched),
                (Some(Output::Monitor), matched),
                (Some(explicit), physical),
            ] {
                source.display.output = output;
                let candidate = Search::new(
                    &source,
                    &machine,
                    Setup::from_settings(&source),
                    Goal::default(),
                )
                .unwrap()
                .next()
                .unwrap();
                assert_eq!(candidate.size, expected);
                assert!(
                    !candidate
                        .edits(&source, &machine, &Default::default())
                        .iter()
                        .any(|(key, _)| *key == "display.output")
                );
            }
        }
    }

    #[test]
    fn unpaced_fsr_is_never_chosen_by_auto_but_a_fixed_choice_survives() {
        let mut source = source();
        source.display.frame_generation = FrameGeneration::Fsr;
        let machine = machine();
        let goal = Goal {
            priority: 4,
            ..Goal::default()
        };
        let choose = |s: &Settings, generation| {
            let setup = Setup {
                generation,
                ..Setup::from_settings(s)
            };
            Search::new(s, &machine, setup, goal)
                .unwrap()
                .next()
                .unwrap()
                .generation
        };
        assert_eq!(choose(&source, None), FrameGeneration::Off);
        assert_eq!(
            choose(&source, Some(FrameGeneration::Fsr)),
            FrameGeneration::Fsr
        );
        source.display.fsr_paced = true;
        assert_eq!(choose(&source, None), FrameGeneration::Fsr);

        // Auto visits Off before FSR. Motion reduction only enables pacing on the FSR candidate.
        source.display.fsr_paced = false;
        source.display.frame_generation = FrameGeneration::Off;
        source.display.fsr_motion = pengvin_gpu::settings::FsrMotion::Standard;
        assert_eq!(choose(&source, None), FrameGeneration::Fsr);
        source.display.hdr = true;
        assert_eq!(choose(&source, None), FrameGeneration::Off);
    }

    #[test]
    fn auto_respects_a_fixed_mode_and_every_suggested_override_is_safe_to_launch() {
        let source = source();
        let machine = machine();
        let setup = Setup {
            output: None,
            upscaler: None,
            generation: None,
            ..Setup::from_settings(&source)
        };
        for priority in 0..=4 {
            let search = Search::new(
                &source,
                &machine,
                setup,
                Goal {
                    priority,
                    ..Goal::default()
                },
            )
            .unwrap();
            let c = search.next().unwrap();
            assert_eq!(c.quality, Fsr4Preset::Balanced);
            assert_ne!(c.upscaler, Upscaler::Off);
            for (key, value) in c.edits(&source, &machine, &Default::default()) {
                assert!(graphics_ui::warning(key, Some(&value)).is_none(), "{key}");
                Flag::set(&format!("{key}={value}")).unwrap();
            }
        }
        let incompatible = Setup {
            upscaler: Some(Upscaler::Off),
            generation: Some(FrameGeneration::Fsr),
            ..setup
        };
        assert!(Search::new(&source, &machine, incompatible, Goal::default()).is_err());
    }
}
