//! What the phone keeps from one run to the next: the order of its apps, so that one whose mod is
//! off gets its place back when it returns, the player's folders, and the phone's background.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::layout;
use super::penguins::Look;
use super::state::MAX_FOLDERS;

/// The most apps remembered; past them, the ones that are not there go, the oldest first.
const MOST: usize = 256;
/// What a folder is called when the player gave it no name.
pub(super) const USUAL_NAME: &str = "New Folder";

/// What is behind a folder's apps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum Background {
    Plain,
    /// What the phone's home screen has.
    #[default]
    Phone,
    /// The title's picture of this name.
    Title(String),
    /// The player's picture in the file of this name.
    File(String),
}

impl Background {
    fn text(&self) -> String {
        match self {
            Background::Plain => "plain".into(),
            Background::Phone => "phone".into(),
            Background::Title(name) => format!("title:{name}"),
            Background::File(name) => format!("file:{name}"),
        }
    }

    fn of(text: &str) -> Self {
        match text.split_once(':') {
            Some(("title", name)) => Background::Title(name.into()),
            Some(("file", name)) => Background::File(name.into()),
            _ if text == "plain" => Background::Plain,
            _ => Background::Phone,
        }
    }
}

/// The part of a picture that shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct View {
    /// Percent of the size at which the picture just fills the place; below 100 there is room round
    /// it.
    pub zoom: u16,
    /// Where the part is, or the picture in the room, in percent of the way from the left and from
    /// the top.
    pub x: u8,
    pub y: u8,
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 100,
            x: 50,
            y: 50,
        }
    }
}

impl View {
    pub(super) const LEAST: u16 = 20;
    const MOST: u16 = 400;

    pub(super) fn moved(self, x: i32, y: i32, zoom: i32) -> Self {
        let place = |now: u8, by: i32| (i32::from(now) + by).clamp(0, 100) as u8;
        let zoom = i32::from(self.zoom) + zoom;
        Self {
            zoom: zoom.clamp(Self::LEAST.into(), Self::MOST.into()) as u16,
            x: place(self.x, x),
            y: place(self.y, y),
        }
    }
}

/// How the player set up a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Setup {
    /// Its name, when it is not the usual one.
    pub name: Option<String>,
    pub icon: Look,
    pub background: Background,
    pub view: View,
}

impl Setup {
    pub(super) fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(USUAL_NAME)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Folder {
    /// Its own number, below [`MAX_FOLDERS`], while it is there.
    pub number: u32,
    pub setup: Setup,
    /// The keys of the apps the player put in it.
    pub apps: Vec<String>,
}

impl Folder {
    fn new(number: u32) -> Self {
        let icon = Look::numbered(number);
        Self {
            number,
            setup: Setup {
                icon,
                ..Setup::default()
            },
            apps: Vec::new(),
        }
    }

    pub(super) fn name(&self) -> &str {
        self.setup.name()
    }
}

/// Where the player can put an app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Home,
    Folder(u32),
    NewFolder,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Places {
    /// The apps' keys, in the order they first came.
    keys: Vec<String>,
    /// Those there in this run.
    here: Vec<String>,
    /// The player's folders as they were made, none of them empty.
    pub folders: Vec<Folder>,
    /// The player's picture behind the phone's home screen, by its file.
    pub phone: Option<(String, View)>,
}

/// The file.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    apps: Vec<String>,
    folders: Vec<KeptFolder>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<KeptPhone>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct KeptFolder {
    number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    icon_color: String,
    icon_penguin: String,
    background: String,
    view: View,
    apps: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct KeptPhone {
    file: String,
    view: View,
}

impl Places {
    /// Gives the app of `key` its place; true when it is a new one.
    pub(super) fn take(&mut self, key: &str) -> bool {
        if !self.here.iter().any(|k| k == key) {
            self.here.push(key.to_owned());
        }
        if self.keys.iter().any(|k| k == key) {
            return false;
        }
        self.keys.push(key.to_owned());
        if self.keys.len() > MOST
            && let Some(gone) = self.keys.iter().position(|k| !self.here.contains(k))
        {
            self.keys.remove(gone);
        }
        true
    }

    /// Where `key` comes among the apps.
    pub(super) fn rank(&self, key: &str) -> usize {
        let at = self.keys.iter().position(|k| k == key);
        at.unwrap_or(usize::MAX)
    }

    /// Whether the player changed the phone in a way that shows without PengVIn's apps.
    pub(super) fn changed(&self) -> bool {
        self.phone.is_some() || !self.folders.is_empty()
    }

    pub(super) fn folder(&self, number: u32) -> Option<&Folder> {
        self.folders.iter().find(|f| f.number == number)
    }

    pub(super) fn folder_mut(&mut self, number: u32) -> Option<&mut Folder> {
        self.folders.iter_mut().find(|f| f.number == number)
    }

    /// The number for one more folder: a free one, else that of the first with nothing to show, whose
    /// mods may never be back.
    fn next_folder(&self) -> Option<u32> {
        let shows = |key: &String| self.here.contains(key) || layout::is_title_key(key);
        let free = (0..MAX_FOLDERS).find(|&n| self.folder(n).is_none());
        let idle = || self.folders.iter().find(|f| !f.apps.iter().any(shows));
        free.or_else(|| idle().map(|f| f.number))
    }

    /// The icon one more folder has at first.
    pub(super) fn new_look(&self) -> Look {
        self.next_folder()
            .map_or_else(Look::default, Look::numbered)
    }

    /// These places with the app of `key` moved to `to`; none when there can be no more folders. A
    /// folder that is left empty goes.
    pub(super) fn moved(&self, key: &str, to: Place) -> Option<Self> {
        let mut new = self.clone();
        for folder in &mut new.folders {
            folder.apps.retain(|k| k != key);
        }
        let number = match to {
            Place::Home => None,
            Place::Folder(number) => Some(number),
            Place::NewFolder => {
                let number = new.next_folder()?;
                new.folders.retain(|f| f.number != number);
                new.folders.push(Folder::new(number));
                Some(number)
            }
        };
        if let Some(number) = number {
            new.folder_mut(number)?.apps.push(key.to_owned());
        }
        new.folders.retain(|f| !f.apps.is_empty());
        Some(new)
    }

    /// These places without folder `number`, its apps out of it.
    pub(super) fn without(&self, number: u32) -> Self {
        let mut new = self.clone();
        new.folders.retain(|f| f.number != number);
        new
    }

    /// Puts what an earlier run kept, as [`Places::text`] wrote it, before the new apps; true when
    /// there are new ones.
    pub(super) fn remember(&mut self, text: &str) -> Result<bool, toml::de::Error> {
        let kept: Kept = toml::from_str(text)?;
        let mut keys: Vec<String> = Vec::new();
        for key in kept.apps {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        self.keys = keys;
        self.folders.clear();
        for folder in kept.folders {
            let number = folder.number;
            if number >= MAX_FOLDERS || folder.apps.is_empty() {
                continue;
            }
            if self.folder(number).is_none() {
                self.folders.push(Folder::new(number));
            }
            if let Some(now) = self.folder_mut(number) {
                now.setup = Setup {
                    name: folder.name,
                    icon: Look::named(&folder.icon_color, &folder.icon_penguin),
                    background: Background::of(&folder.background),
                    view: folder.view.moved(0, 0, 0),
                };
                now.apps = folder.apps;
            }
        }
        let phone = kept.phone.filter(|p| !p.file.is_empty());
        self.phone = phone.map(|p| (p.file, p.view.moved(0, 0, 0)));
        let here = std::mem::take(&mut self.here);
        Ok(here.iter().fold(false, |new, key| self.take(key) | new))
    }

    pub(super) fn text(&self) -> Result<String, toml::ser::Error> {
        let folders = self.folders.iter().map(|folder| {
            let (color, penguin) = folder.setup.icon.names();
            KeptFolder {
                number: folder.number,
                name: folder.setup.name.clone(),
                icon_color: color.into(),
                icon_penguin: penguin.into(),
                background: folder.setup.background.text(),
                view: folder.setup.view,
                apps: folder.apps.clone(),
            }
        });
        let phone = self.phone.as_ref().map(|(file, view)| KeptPhone {
            file: file.clone(),
            view: *view,
        });
        toml::to_string(&Kept {
            apps: self.keys.clone(),
            folders: folders.collect(),
            phone,
        })
    }
}

/// Where a mods folder keeps them.
pub(super) fn path(mods: &Path) -> PathBuf {
    mods.join(".pengvin").join("phone.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(keys: &[&str]) -> Places {
        let mut places = Places::default();
        for key in keys {
            places.take(key);
        }
        places
    }

    fn order(places: &Places, mut keys: Vec<&'static str>) -> Vec<&'static str> {
        keys.sort_by_key(|k| places.rank(k));
        keys
    }

    #[test]
    fn an_app_keeps_its_place_from_run_to_run() {
        let first = places(&["tube", "mart", "notes"]).text().unwrap();
        // The mods load in another order, one is off and one is new.
        let cases: [(&str, &[&str], &[&str], bool); 4] = [
            (
                "another order",
                &["notes", "mart", "tube"],
                &["tube", "mart", "notes"],
                false,
            ),
            ("one is off", &["notes", "tube"], &["tube", "notes"], false),
            (
                "a new one goes last",
                &["bank", "notes", "tube"],
                &["tube", "notes", "bank"],
                true,
            ),
            ("none", &[], &[], false),
        ];
        for (name, here, want, new) in cases {
            let mut now = places(here);
            assert_eq!(now.remember(&first), Ok(new), "{name}");
            assert_eq!(order(&now, here.to_vec()), want, "{name}");
            let mut later = places(&["mart"]);
            later.remember(&now.text().unwrap()).unwrap();
            assert_eq!(
                later.rank("mart"),
                1,
                "{name}: one that was off has its place back"
            );
        }
    }

    #[test]
    fn the_phone_stays_as_the_player_set_it_up() {
        let view = View {
            zoom: 250,
            x: 0,
            y: 90,
        };
        let backgrounds = [
            Background::Plain,
            Background::Phone,
            Background::Title("a_picture_01".into()),
            Background::File("title: my \"cat\".png".into()),
        ];
        for background in backgrounds {
            let mut set = places(&["a", "b"]);
            set = set.moved("b", Place::NewFolder).unwrap();
            let folder = set.folder_mut(0).unwrap();
            folder.setup.name = Some("My \"apps\"".into());
            folder.setup.background = background.clone();
            folder.setup.view = view;
            folder.setup.icon = Look::named("teal", "santa");
            set.phone = Some(("sea.jpg".into(), view));
            let mut later = places(&["a", "b"]);
            assert_eq!(later.remember(&set.text().unwrap()), Ok(false));
            assert_eq!(later, set, "{background:?}");
        }
    }

    #[test]
    fn a_picture_zooms_both_ways_and_stops() {
        for (by, want) in [(-20, 80), (20, 120), (-500, 20), (500, 400)] {
            assert_eq!(View::default().moved(0, 0, by).zoom, want, "{by}");
        }
    }

    #[test]
    fn what_a_file_says_wrong_does_not_get_in() {
        let mut now = places(&["b", "a"]);
        for text in ["apps = [", "apps = 3"] {
            assert!(now.remember(text).is_err(), "{text}");
            assert_eq!(now, places(&["b", "a"]), "{text}");
        }
        let odd = "[[folders]]\nnumber = 99\napps = [\"a\"]\n[[folders]]\nnumber = 0\n\
                   [[folders]]\nnumber = 2\napps = [\"a\"]\nbackground = \"tiles\"\n\
                   view = { zoom = 9000, x = 200 }\n[phone]\nview = { zoom = 1 }";
        assert_eq!(now.remember(odd), Ok(true));
        let numbers: Vec<u32> = now.folders.iter().map(|f| f.number).collect();
        assert_eq!(numbers, [2], "one with no number or no apps is none");
        let setup = &now.folder(2).unwrap().setup;
        assert_eq!(setup.background, Background::Phone);
        assert_eq!(
            (setup.view.zoom, setup.view.x, setup.view.y),
            (400, 100, 50)
        );
        assert_eq!(now.phone, None);
    }

    #[test]
    fn past_the_most_the_oldest_that_is_not_there_is_forgotten() {
        let old: Vec<String> = (0..MOST).map(|i| format!("old{i}")).collect();
        let text = toml::Table::from_iter([("apps".to_owned(), old.into())]).to_string();
        let mut now = places(&["old0"]);
        assert_eq!(now.remember(&text), Ok(false));
        assert!(now.take("new"));
        assert_eq!(now.rank("old0"), 0, "it is there");
        assert_eq!(now.rank("old1"), usize::MAX);
        assert_eq!(now.rank("new"), MOST - 1);
    }

    #[test]
    fn a_new_folder_takes_the_place_of_one_whose_apps_are_all_gone() {
        let key = |n: u32| format!("app{n}");
        let mut full = Places::default();
        for n in 0..MAX_FOLDERS {
            full = full.moved(&key(n), Place::NewFolder).unwrap();
        }
        let text = full.text().unwrap();
        // The app whose mod is gone, and the folder it was in.
        for (gone, number) in [(None, None), (Some(3), Some(3))] {
            let mut now = places(&["new"]);
            for n in (0..MAX_FOLDERS).filter(|&n| Some(n) != gone) {
                now.take(&key(n));
            }
            now.remember(&text).unwrap();
            let moved = now.moved("new", Place::NewFolder);
            let at = moved.map(|m| m.folders.iter().find(|f| f.apps == ["new"]).unwrap().number);
            assert_eq!(at, number, "{gone:?}");
        }
        // One with an app of the title's always shows.
        let titles = full.moved("title:00000101", Place::Folder(0)).unwrap();
        assert_eq!(titles.next_folder(), Some(1));
    }

    #[test]
    fn moving_an_app_takes_it_from_where_it_was() {
        let all = |places: &Places| -> Vec<(u32, Vec<String>)> {
            let folders = places.folders.iter();
            folders.map(|f| (f.number, f.apps.clone())).collect()
        };
        let own = |keys: &[&str]| keys.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>();
        let start = places(&["a", "b", "c"]);
        let one = start.moved("a", Place::NewFolder).unwrap();
        assert_eq!(all(&one), [(0, own(&["a"]))]);
        let two = one.moved("b", Place::Folder(0)).unwrap();
        assert_eq!(all(&two), [(0, own(&["a", "b"]))]);
        let split = two.moved("b", Place::NewFolder).unwrap();
        assert_eq!(all(&split), [(0, own(&["a"])), (1, own(&["b"]))]);
        let empty = one.moved("a", Place::Home).unwrap();
        assert_eq!(all(&empty), [], "an empty folder goes");
        assert_eq!(all(&split.without(0)), [(1, own(&["b"]))]);
        assert_eq!(start.moved("a", Place::Folder(5)), None);
        let mut full = places(&["x"]);
        for n in 0..MAX_FOLDERS {
            full.take(&n.to_string());
            full = full.moved(&n.to_string(), Place::NewFolder).unwrap();
        }
        assert_eq!(full.moved("x", Place::NewFolder), None);
    }
}
