use regex::Regex;
use regex_syntax::hir::{Class, Hir, HirKind};

use crate::compat::length;
use crate::services::execution::Variables;
use crate::services::execution::templating::{set_built_ins, substitute_text};

const REPEATS: [u32; 6] = [6, 0, 12, 1, 24, 3];
const MAX_REPEATS: u32 = 1000;
const LEAST_VARIED: u32 = 4;
const PREFERRED: &str = "a1A-_ ";

fn contains(class: &Class, wanted: char) -> bool {
    match class {
        Class::Unicode(class) => class
            .iter()
            .any(|range| (range.start()..=range.end()).contains(&wanted)),
        Class::Bytes(class) => class
            .iter()
            .any(|range| (range.start()..=range.end()).contains(&(wanted as u8))),
    }
}

fn one_of(class: &Class) -> Option<char> {
    let mut printable = PREFERRED.chars().chain('!'..='~');
    let found = printable.find(|char| contains(class, *char));
    found.or_else(|| match class {
        Class::Unicode(class) => class.iter().next().map(|range| range.start()),
        Class::Bytes(_) => None,
    })
}

fn varied(class: &Class, count: u32) -> Option<String> {
    let holds = |mut chars: std::ops::RangeInclusive<char>| chars.all(|c| contains(class, c));
    match (holds('0'..='9'), holds('a'..='z')) {
        _ if count < LEAST_VARIED => None,
        (true, true) => Some(format!("{{{{$unique:{count}}}}}")),
        (true, false) => Some(format!("{{{{$digits:{count}}}}}")),
        _ => None,
    }
}

fn write(hir: &Hir, repeats: u32, is_varied: bool, text: &mut String) -> Option<()> {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => {}
        HirKind::Literal(literal) => text.push_str(std::str::from_utf8(&literal.0).ok()?),
        HirKind::Class(class) => text.push(one_of(class)?),
        HirKind::Repetition(repetition) => {
            let most = repetition.max.unwrap_or(MAX_REPEATS).min(MAX_REPEATS);
            let count = repeats.clamp(repetition.min.min(most), most);
            if let (true, HirKind::Class(class)) = (is_varied, repetition.sub.kind())
                && let Some(value) = varied(class, count)
            {
                text.push_str(&value);
                return Some(());
            }
            for _ in 0..count {
                write(&repetition.sub, repeats, is_varied, text)?;
            }
        }
        HirKind::Capture(capture) => write(&capture.sub, repeats, is_varied, text)?,
        HirKind::Concat(parts) => {
            for part in parts {
                write(part, repeats, is_varied, text)?;
            }
        }
        HirKind::Alternation(options) => write(options.first()?, repeats, is_varied, text)?,
    }
    Some(())
}

pub fn matching(pattern: &str, least: u64, most: u64, is_varied: bool) -> Option<String> {
    let regex = Regex::new(pattern).ok()?;
    let hir = regex_syntax::parse(pattern).ok()?;
    let mut variables = Variables::new();
    set_built_ins(&mut variables);
    REPEATS.into_iter().find_map(|repeats| {
        let mut text = String::new();
        write(&hir, repeats, is_varied, &mut text)?;
        let sent = substitute_text(&text, &variables).ok()?;
        let fits = (least..=most).contains(&(length(&sent) as u64)) && regex.is_match(&sent);
        (fits && (!is_varied || text.contains("{{$"))).then_some(text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_match_their_pattern() {
        for (pattern, expected) in [
            ("^[0-9]{13}$", "1111111111111"),
            ("^[A-Z]{2}-\\d{4}$", "AA-1111"),
            ("^#(?:[0-9a-f]{3}){1,2}$", "#aaaaaa"),
            ("^(draft|live)$", "draft"),
            ("^\\+?[1-9]\\d{1,14}$", "+1111111"),
            ("^a*$", "aaaaaa"),
        ] {
            assert_eq!(matching(pattern, 0, 100, false).unwrap(), expected);
        }
        assert_eq!(matching("^[a-z]+$", 0, 3, false).unwrap(), "a");
        assert_eq!(matching("^[a-z]+$", 20, 30, false).unwrap().len(), 24);
        assert!(matching("^(?=a)b$", 0, 9, false).is_none());
    }

    #[test]
    fn varied_values() {
        let varied = |pattern| matching(pattern, 0, 100, true);
        assert_eq!(varied("^[0-9]{13}$").unwrap(), "{{$digits:13}}");
        assert_eq!(varied("^BK-[a-z0-9]{8}$").unwrap(), "BK-{{$unique:8}}");
        assert!(varied("^[A-Z]{2}$").is_none());
    }
}
