use std::borrow::Cow;

use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

pub fn init() {
    let _ = tracing_subscriber::registry()
        .with(LevelFilter::INFO)
        .with(
            tracing_subscriber::fmt::layer()
                .with_target(true)
                .with_writer(std::io::stderr),
        )
        .try_init();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub level: Option<Level>,
    pub text: String,
}

/// The bytes without their colour codes (`ESC [ ... final byte`, or `ESC` and the next character).
/// A code cut off by the end of the input or of a line is dropped; the line end is always kept.
/// Every other byte is kept as it is.
pub fn without_codes(raw: &[u8]) -> Cow<'_, [u8]> {
    let Some(first) = raw.iter().position(|&byte| byte == 0x1b) else {
        return Cow::Borrowed(raw);
    };
    let mut kept = Vec::with_capacity(raw.len());
    kept.extend_from_slice(&raw[..first]);
    let mut bytes = raw[first..].iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte != 0x1b {
            kept.push(byte);
        } else if bytes.next_if_eq(&b'[').is_some() {
            while let Some(byte) = bytes.next_if(|byte| !matches!(byte, b'\n' | b'\r')) {
                if (0x40..=0x7e).contains(&byte) {
                    break;
                }
            }
        } else if bytes.next_if(|byte| !matches!(byte, b'\n' | b'\r')).is_some() {
            while bytes.next_if(|byte| byte & 0xc0 == 0x80).is_some() {}
        }
    }
    Cow::Owned(kept)
}

fn plain(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    for c in String::from_utf8_lossy(&without_codes(raw.as_bytes())).chars() {
        match c {
            '\t' => text.push_str("    "),
            c if c.is_control() => {}
            c => text.push(c),
        }
    }
    text
}

pub fn line(raw: &str) -> Line {
    let text = plain(raw);
    let mut words = text.split_whitespace();
    let stamped = words.next().is_some_and(|stamp| {
        stamp.len() >= 20 && stamp.ends_with('Z') && stamp.as_bytes()[10] == b'T' && stamp.is_char_boundary(10)
    });
    let level = stamped
        .then(|| match words.next()? {
            "ERROR" => Some(Level::Error),
            "WARN" => Some(Level::Warn),
            "INFO" => Some(Level::Info),
            "DEBUG" => Some(Level::Debug),
            "TRACE" => Some(Level::Trace),
            _ => None,
        })
        .flatten();
    Line { level, text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_codes_leaves_the_text_and_drops_every_code() {
        // How the fmt layer writes a field: name, "=" and value each in their own code.
        let field = b"\x1b[2m2026-12-10T19:09:12.000000Z\x1b[0m \x1b[32m INFO\x1b[0m \
            \x1b[2mpengvin_core\x1b[0m\x1b[2m:\x1b[0m census \
            \x1b[3mcensus_ms\x1b[0m\x1b[2m=\x1b[0m0";
        let cases: [(&str, &[u8], &[u8]); 10] = [
            (
                "field style",
                field,
                b"2026-12-10T19:09:12.000000Z  INFO pengvin_core: census census_ms=0",
            ),
            ("plain", b"INFO a\tb \xc3\xa9 \xff\n", b"INFO a\tb \xc3\xa9 \xff\n"),
            ("several parameters", b"a\x1b[1;38;5;208mb\x1b[0mc", b"abc"),
            ("ends inside a code", b"text\x1b[38;5", b"text"),
            ("ends on the escape byte", b"text\x1b", b"text"),
            ("empty", b"", b""),
            ("escape before a line end", b"a\x1b\nb\n", b"a\nb\n"),
            ("code cut by a line end", b"a\x1b[38;5\nb\n", b"a\nb\n"),
            ("code cut by a carriage return", b"a\x1b[38;5\r\nb\n", b"a\r\nb\n"),
            ("escape before a carriage return", b"a\x1b\r\nb\n", b"a\r\nb\n"),
        ];
        for (name, raw, want) in cases {
            let got = without_codes(raw);
            assert!(!got.contains(&0x1b), "case {name}: an escape byte is left");
            assert_eq!(&*got, want, "case {name}");
        }
    }

    #[test]
    fn plain_text_of_a_line_still_loses_codes_tabs_and_control_bytes() {
        let line = line("\x1b[31mred\x1b[0m\tone\x07 \x1bXtwo \x1b[7é");
        assert_eq!(line.text, "red    one two ");
    }
}
