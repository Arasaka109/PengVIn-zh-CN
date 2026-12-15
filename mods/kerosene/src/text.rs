//! Text for PengVIn's HUD font, and locale-aware upper case.
use std::borrow::Cow;

/// PengVIn's HUD font has ASCII and ° µ · × – only; it draws any other character as '?'.
/// Keep Latin-script translations readable: drop diacritics, spell out ligatures, and
/// draw arrows, bullets, quotes and dashes with characters the font has. Scripts the font
/// cannot show at all (Cyrillic, CJK) pass through unchanged.
pub fn fold(t: &str) -> Cow<'_, str> {
    if t.is_ascii() {
        return t.into();
    }
    let mut out = String::with_capacity(t.len());
    for c in t.chars() {
        let s: &str = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "A",
            'æ' => "ae",
            'Æ' => "AE",
            'ç' | 'ć' | 'č' => "c",
            'Ç' | 'Ć' | 'Č' => "C",
            'ď' | 'đ' | 'ð' => "d",
            'Ď' | 'Đ' | 'Ð' => "D",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
            'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ė' | 'Ę' | 'Ě' => "E",
            'ğ' => "g",
            'Ğ' => "G",
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => "i",
            'Ì' | 'Í' | 'Î' | 'Ï' | 'Ī' | 'Į' | 'İ' => "I",
            'ł' => "l",
            'Ł' => "L",
            'ñ' | 'ń' | 'ň' => "n",
            'Ñ' | 'Ń' | 'Ň' => "N",
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o",
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ő' => "O",
            'œ' => "oe",
            'Œ' => "OE",
            'ř' => "r",
            'Ř' => "R",
            'ś' | 'ş' | 'š' => "s",
            'Ś' | 'Ş' | 'Š' => "S",
            'ß' => "ss",
            'ẞ' => "SS",
            'ť' | 'ţ' => "t",
            'Ť' | 'Ţ' => "T",
            'þ' => "th",
            'Þ' => "TH",
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => "u",
            'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ū' | 'Ů' | 'Ű' => "U",
            'ý' | 'ÿ' => "y",
            'Ý' | 'Ÿ' => "Y",
            'ź' | 'ż' | 'ž' => "z",
            'Ź' | 'Ż' | 'Ž' => "Z",
            '↑' => "^",
            '↓' => "v",
            '←' => "<",
            '→' => ">",
            '•' | '∙' => "·",
            '—' | '―' | '−' => "–",
            '‘' | '’' | '‚' | '′' => "'",
            '“' | '”' | '„' | '″' => "\"",
            '«' => "<<",
            '»' => ">>",
            '…' => "...",
            '\u{a0}' | '\u{202f}' | '\u{2009}' => " ",
            '¿' | '¡' | '\u{200b}' | '\u{feff}' => "",
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push_str(s);
    }
    out.into()
}

/// Upper case for a BCP 47 language tag, as ICU's `ucasemap_utf8ToUpper` gives it for the
/// languages Kerosene ships: full case mapping (ß -> SS), and the dotted capital I of
/// Turkish and Azerbaijani.
pub fn upper(language: &str, text: &str) -> String {
    let lang = language.split(['-', '_']).next().unwrap_or("");
    let dotted = lang.eq_ignore_ascii_case("tr") || lang.eq_ignore_ascii_case("az");
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if dotted && c == 'i' {
            out.push('İ');
        } else {
            out.extend(c.to_uppercase());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translations_fold_into_characters_the_hud_font_draws() {
        let cases = [
            ("es", "¿Conexión? ¡Sí! Año · Ñandú", "Conexion? Si! Ano · Nandu"),
            ("fr", "Œuvre « déjà » vu…", "OEuvre << deja >> vu..."),
            ("de", "Straße für Größe", "Strasse fur Grosse"),
            ("pt", "Ação São João", "Acao Sao Joao"),
            ("tr", "İstanbul ışık ğüşçö", "Istanbul isik gusco"),
            ("symbols", "↑↓ Select • “Go” — ‘ok’", "^v Select · \"Go\" – 'ok'"),
            ("spaces", "10\u{a0}km", "10 km"),
            ("ascii", "plain ascii", "plain ascii"),
            ("kept", "20° × 3 µs", "20° × 3 µs"),
            ("cyrillic", "Меню", "Меню"),
        ];
        for (name, raw, want) in cases {
            assert_eq!(fold(raw), want, "case {name}");
        }
    }

    #[test]
    fn upper_case_follows_the_language() {
        let cases = [
            ("tr-TR", "istanbul", "İSTANBUL"),
            ("az", "ilk", "İLK"),
            ("de-DE", "straße", "STRASSE"),
            ("en-US", "istanbul", "ISTANBUL"),
            ("fr-FR", "déjà", "DÉJÀ"),
            ("ru-RU", "меню", "МЕНЮ"),
        ];
        for (lang, raw, want) in cases {
            assert_eq!(upper(lang, raw), want, "case {lang}");
        }
    }
}
