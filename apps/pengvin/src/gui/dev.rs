use pengvin_gui::PullItem;
use pengvin_gui::slint::{ModelRc, VecModel};

use super::view::s;
use super::{App, post};
use crate::dev_builds::{self, DevBuilds, Pull};
use std::path::PathBuf;

/// A search that finds more shows this many: the rest are a narrower search away.
const SHOWN: usize = 200;

#[derive(Default)]
pub struct Dev {
    pub builds: DevBuilds,
    pub plan: Option<dev_builds::Plan>,
    pub folder: Option<PathBuf>,
    /// The open pull requests, once fetched.
    pulls: Option<Vec<Pull>>,
    loading: bool,
    error: Option<String>,
    query: String,
}

impl Dev {
    pub fn load() -> (Self, Option<String>) {
        match dev_builds::load() {
            Ok(builds) => (
                Self {
                    builds,
                    ..Self::default()
                },
                None,
            ),
            Err(failure) => (Self::default(), Some(failure.message().to_owned())),
        }
    }
}

fn item(pull: &Pull, picked: bool) -> PullItem {
    PullItem {
        number: i32::try_from(pull.number).unwrap_or(0),
        title: s(&pull.title),
        meta: s(if pull.author.is_empty() {
            &pull.branch
        } else {
            &pull.author
        }),
        draft: pull.draft,
        picked,
    }
}

impl App {
    pub(super) fn fill_dev(&self) {
        let app = self.app();
        let state = self.state.borrow();
        let dev = &state.dev;
        let builds = &dev.builds;
        let known = |number: u32| {
            dev.pulls
                .as_deref()
                .and_then(|pulls| pulls.iter().find(|pull| pull.number == number))
        };
        let mut picked: Vec<PullItem> = builds
            .pulls
            .iter()
            .map(|&number| match known(number) {
                Some(pull) => item(pull, true),
                None => PullItem {
                    number: i32::try_from(number).unwrap_or(0),
                    title: s(format!("Pull request #{number}")),
                    meta: s(if dev.pulls.is_some() {
                        "Not among the open pull requests"
                    } else {
                        ""
                    }),
                    draft: false,
                    picked: true,
                },
            })
            .collect();
        let (found, status) = match &dev.pulls {
            Some(pulls) => {
                let found = dev_builds::matching(pulls, &dev.query);
                let status = match (found.len(), dev.query.trim().is_empty()) {
                    (0, true) => "No open pull requests".to_owned(),
                    (0, false) => "No open pull request matches".to_owned(),
                    (n, true) => format!("{n} open pull requests"),
                    (1, false) => "1 match".to_owned(),
                    (n, false) if n > SHOWN => format!("First {SHOWN} of {n} matches"),
                    (n, false) => format!("{n} matches"),
                };
                let items: Vec<PullItem> = found
                    .iter()
                    .take(SHOWN)
                    .map(|pull| item(pull, builds.pulls.contains(&pull.number)))
                    .collect();
                (items, status)
            }
            None => (Vec::new(), String::new()),
        };
        let status = match (&dev.error, dev.loading) {
            (_, true) => "Fetching the open pull requests from GitHub…".to_owned(),
            (Some(error), false) => error.clone(),
            (None, false) => status,
        };
        let other = dev_builds::number_in(&dev.query)
            .filter(|&number| !builds.pulls.contains(&number) && known(number).is_none())
            .filter(|_| dev.pulls.is_some() || dev.error.is_some());
        if let Some(plan) = &dev.plan {
            for (item, (_, rev)) in picked.iter_mut().zip(&plan.picks) {
                item.meta = s(&rev[..12]);
            }
        }
        app.set_dev_pinned(dev.plan.is_some());
        app.set_dev_summary(s(dev.plan.as_ref().map_or_else(
            || builds.summary(),
            |plan| format!("main  {}", &plan.main[..12]),
        )));
        app.set_dev_folder(s(dev
            .folder
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default()));
        app.set_dev_picked(ModelRc::new(VecModel::from(picked)));
        app.set_dev_pulls(ModelRc::new(VecModel::from(found)));
        app.set_dev_other(
            other
                .and_then(|number| i32::try_from(number).ok())
                .unwrap_or(0),
        );
        app.set_dev_loading(dev.loading);
        app.set_dev_status(s(status));
    }

    /// Fetches the open pull requests when the page first opens, or on Refresh.
    pub(super) fn list_pulls(&self, again: bool) {
        {
            let mut state = self.state.borrow_mut();
            let dev = &mut state.dev;
            if dev.loading || (dev.pulls.is_some() && !again) {
                return;
            }
            dev.loading = true;
            dev.error = None;
        }
        self.fill_dev();
        std::thread::spawn(move || {
            let listed = dev_builds::open_pulls();
            post(move |app| {
                {
                    let mut state = app.state.borrow_mut();
                    let dev = &mut state.dev;
                    dev.loading = false;
                    match listed {
                        Ok(pulls) => dev.pulls = Some(pulls),
                        Err(failure) => {
                            dev.error = Some(format!(
                                "Couldn’t list the pull requests: {}",
                                failure.message()
                            ))
                        }
                    }
                }
                app.fill_dev();
            });
        });
    }

    pub(super) fn search_pulls(&self, query: &str) {
        self.state.borrow_mut().dev.query = query.to_owned();
        self.fill_dev();
    }

    fn change_dev(&self, change: impl FnOnce(&mut DevBuilds) -> bool) {
        if !self.app().get_free() {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            let dev = &mut state.dev;
            let mut builds = dev.builds.clone();
            if !change(&mut builds) || builds == dev.builds {
                return;
            }
            if let Err(error) = dev_builds::save(&builds) {
                self.app().set_message(s(error.message()));
                return;
            }
            dev.builds = builds;
            dev.plan = None;
            dev.folder = None;
        }
        self.fill_dev();
    }

    pub(super) fn pick_pull(&self, number: i32) {
        let Ok(number) = u32::try_from(number) else {
            return;
        };
        let mut full = false;
        self.change_dev(|builds| {
            full = !builds.pulls.contains(&number) && builds.pulls.len() >= dev_builds::MAX_PULLS;
            builds.pick(number)
        });
        if full {
            self.app().set_message(s(format!(
                "A dev build takes {} pull requests at most.",
                dev_builds::MAX_PULLS
            )));
        }
    }

    pub(super) fn drop_pull(&self, number: i32) {
        let Ok(number) = u32::try_from(number) else {
            return;
        };
        self.change_dev(|builds| {
            builds.drop_pull(number);
            true
        });
    }

    /// Merges `number` one place earlier.
    pub(super) fn raise_pull(&self, number: i32) {
        let Ok(number) = u32::try_from(number) else {
            return;
        };
        self.change_dev(
            |builds| match builds.pulls.iter().position(|&picked| picked == number) {
                Some(at) if at > 0 => {
                    builds.pulls.swap(at - 1, at);
                    true
                }
                _ => false,
            },
        );
    }
}
