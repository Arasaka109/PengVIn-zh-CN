//! The language of the in-game PengVIn page: the launcher's, as its preferences keep it, else the desktop's.
//!
//! A text is looked up in the launcher's catalog first, then in `translations/<code>.po` here, which holds the
//! page's own text that the launcher does not show. A text found in neither shows in English, as written. A build
//! without the launcher shows the page in English.

#[cfg(feature = "launcher")]
mod shown {
    use std::collections::HashMap;
    use std::sync::OnceLock;

    use pengvin_gui::locale::{self, Language};

    /// The page's own text, per language code.
    const PAGE: &[(&str, &str)] = &[("zh_CN", include_str!("translations/zh_CN.po"))];

    pub struct Shown {
        language: &'static Language,
        page: HashMap<String, String>,
    }

    impl Shown {
        pub fn line(&self, text: &str) -> Option<String> {
            let found = self.language.translate(text);
            if found != text {
                return Some(found);
            }
            self.page.get(text).cloned()
        }
    }

    pub fn get() -> Option<&'static Shown> {
        static SHOWN: OnceLock<Option<Shown>> = OnceLock::new();
        SHOWN
            .get_or_init(|| {
                if cfg!(test) {
                    return None;
                }
                let code = crate::gui::preferences::Preferences::load().map(|p| p.language().to_owned()).unwrap_or_default();
                let language = locale::chosen(&code);
                if language.code == "en" {
                    return None;
                }
                let page = PAGE
                    .iter()
                    .filter(|(code, _)| *code == language.code)
                    .flat_map(|(_, text)| locale::entries(text))
                    .filter(|entry| !entry.text.is_empty() && !entry.fuzzy && entry.context.is_none())
                    .map(|entry| (entry.source, entry.text))
                    .collect();
                Some(Shown { language, page })
            })
            .as_ref()
    }
}

#[cfg(not(feature = "launcher"))]
mod shown {
    pub struct Shown;

    impl Shown {
        pub fn line(&self, _text: &str) -> Option<String> {
            None
        }
    }

    pub fn get() -> Option<&'static Shown> {
        None
    }
}

/// Whether the page shows another language than English.
pub(super) fn translating() -> bool {
    shown::get().is_some()
}

/// `text` in the page's language, line by line for help with notes; `None` when nothing in it changes.
pub(super) fn translate(text: &str) -> Option<String> {
    let shown = shown::get()?;
    if let Some(whole) = shown.line(text) {
        return Some(whole);
    }
    if !text.contains('\n') {
        return None;
    }
    let mut changed = false;
    let lines: Vec<String> = text
        .split('\n')
        .map(|part| match shown.line(part) {
            Some(found) => {
                changed = true;
                found
            }
            None => part.to_owned(),
        })
        .collect();
    changed.then(|| lines.join("\n"))
}
