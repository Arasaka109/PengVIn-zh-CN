use std::borrow::Cow;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::LazyLock;

/// The home folder by each of its paths, and the names it and the user have. Longest first.
struct Home {
    paths: Vec<Vec<u8>>,
    users: Vec<Vec<u8>>,
}

static HOME: LazyLock<Home> = LazyLock::new(|| {
    let home = crate::paths::home();
    let homes = [home.canonicalize().unwrap_or_else(|_| home.clone()), home];
    let names = homes.iter().filter_map(|home| home.file_name().map(OsStr::to_owned)).chain(std::env::var_os("USER"));
    let longest_first = |mut all: Vec<Vec<u8>>| {
        all.sort_by_key(|one| std::cmp::Reverse(one.len()));
        all
    };
    Home {
        users: longest_first(names.map(OsStringExt::into_vec).filter(|name| !name.is_empty()).collect()),
        paths: longest_first(
            homes
                .iter()
                .map(|home| home.components().collect::<PathBuf>().into_os_string().into_vec())
                .filter(|home| home.len() > 1)
                .collect(),
        ),
    }
});

/// Folders with one of each user's name in them. `@home` is the usual Btrfs subvolume.
const OF_USERS: [&[u8]; 5] = [b"home", b"@home", b"media", b"mnt", b"users"];

fn is_slash(byte: u8) -> bool {
    matches!(byte, b'/' | b'\\')
}

/// Whether a word goes on with this text.
fn word_goes_on(text: &[u8]) -> bool {
    match text {
        [] => false,
        [byte, ..] if byte.is_ascii() => byte.is_ascii_alphanumeric(),
        _ => (2..=4)
            .find_map(|length| std::str::from_utf8(text.get(..length)?).ok()?.chars().next())
            .is_none_or(char::is_alphanumeric),
    }
}

/// Whether a file's name goes on with this text.
fn goes_on(text: &[u8]) -> bool {
    match text {
        [b'.', rest @ ..] => rest.first() != Some(&b'.') && goes_on(rest),
        [b'_' | b'-', ..] => true,
        _ => word_goes_on(text),
    }
}

/// The length of `path` at the start of the text, also as a Windows or an escaped path. Its last name can have an
/// ending, as in `robin.bak`.
fn path_length(text: &[u8], path: &[u8]) -> Option<usize> {
    let mut at = 0;
    for &byte in path {
        at += match byte {
            b'/' => text[at..].iter().take_while(|&&byte| is_slash(byte)).count(),
            _ => usize::from(text.get(at)?.eq_ignore_ascii_case(&byte)),
        }
        .checked_sub(1)? + 1;
    }
    (!word_goes_on(&text[at..])).then_some(at)
}

/// The text with the home folder as `~`, and with the user's name left out of other paths. The name alone stays: it can
/// be any word.
pub fn without_home(text: &[u8]) -> Cow<'_, [u8]> {
    let mut kept = Vec::new();
    let mut from = 0;
    for at in memchr::memchr2_iter(b'/', b'\\', text) {
        // A run of slashes is looked at once, from its first.
        if at < from || at > 0 && is_slash(text[at - 1]) {
            continue;
        }
        let begins = text[at] == b'/' && (at == 0 || !(goes_on(&text[at - 1..at]) || text[at - 1] == b'.'));
        let home = HOME.paths.iter().find_map(|home| path_length(&text[at..], home)).map(|length| at + length);
        let (name, end, instead): (_, _, &[u8]) = if let Some(end) = home.filter(|&end| begins && !goes_on(&text[end..])) {
            (at, end, b"~")
        } else if let Some(end) = home {
            let last = text[..end].iter().rposition(|&byte| is_slash(byte)).map_or(at, |slash| slash + 1);
            // The user can have a longer name than the folder.
            let user = HOME.users.iter().find_map(|user| path_length(&text[last..], user)).map_or(end, |length| last + length);
            (last, user.max(end), b"[user]")
        } else {
            let folder = text[..at].iter().rposition(|&byte| is_slash(byte)).map_or(at, |slash| slash + 1);
            if !OF_USERS.iter().any(|known| text[folder..at].eq_ignore_ascii_case(known)) {
                continue;
            }
            let name = at + text[at..].iter().take_while(|&&byte| is_slash(byte)).count();
            let Some(length) = HOME.users.iter().find_map(|user| path_length(&text[name..], user)) else {
                continue;
            };
            (name, name + length, b"[user]")
        };
        kept.extend_from_slice(&text[from..name]);
        kept.extend_from_slice(instead);
        from = end;
    }
    if from == 0 {
        return Cow::Borrowed(text);
    }
    kept.extend_from_slice(&text[from..]);
    Cow::Owned(kept)
}
