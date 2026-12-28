use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::Value;
use uuid::Uuid;

use super::Variables;
use crate::compat::{self, length};
use crate::error::Result;
use crate::{bail, tool_error};

const MAX_REPEATED: usize = 100_000;
pub const UNIQUE: &str = "$unique";
pub const EMAIL: &str = "$email";
pub const UUID: &str = "$uuid";

pub static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\{\s*([A-Za-z_][A-Za-z0-9_.-]*)\s*(\|\s*json\s*)?\}\}").unwrap()
});

pub static BUILT_IN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\{\{\s*(?:(?P<name>\$(?:unique|email|uuid))|\$unique:(?P<size>\d+)|\$repeat:(?P<char>[^{}]):(?P<times>\d+))\s*\}\}",
    )
    .unwrap()
});
static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("{}|{}", PLACEHOLDER.as_str(), BUILT_IN.as_str())).unwrap()
});

pub fn set_built_ins(variables: &mut Variables) {
    let digits = Uuid::new_v4().as_u128();
    let unique: String = std::iter::once('t')
        .chain((0..11).map(|place| {
            let digit = digits / 36u128.pow(place) % 36;
            char::from_digit(digit as u32, 36).unwrap_or('0')
        }))
        .collect();
    variables.insert(EMAIL.into(), format!("{unique}@example.com"));
    variables.insert(UUID.into(), Uuid::new_v4().to_string());
    variables.insert(UNIQUE.into(), unique);
}

pub fn repeated(count: u64) -> String {
    match count {
        ..=40 => "a".repeat(count as usize),
        _ => format!("{{{{$repeat:a:{count}}}}}"),
    }
}

pub fn unique_of_length(unique: &str, size: usize) -> String {
    let known = length(unique);
    match size > known {
        true => format!("{unique}{}", "a".repeat(size - known)),
        false => unique.chars().skip(known - size).collect(),
    }
}

fn built_in(found: &Captures<'_>, variables: &Variables) -> Result<String> {
    if let Some(name) = found.name("name") {
        return lookup(name.as_str(), variables).map(str::to_string);
    }
    let times = found.name("size").or(found.name("times"));
    let times = times.and_then(|times| times.as_str().parse::<usize>().ok());
    let Some(times) = times.filter(|times| *times <= MAX_REPEATED) else {
        bail!(
            "{} is too long: at most {MAX_REPEATED} characters",
            &found[0]
        );
    };
    Ok(match found.name("char") {
        Some(char) => char.as_str().repeat(times),
        None => unique_of_length(lookup(UNIQUE, variables)?, times),
    })
}

pub fn substitute(value: &Value, variables: &Variables) -> Result<Value> {
    Ok(match value {
        Value::String(text) => {
            if let Some(whole) = PLACEHOLDER.captures(text)
                && whole[0].len() == text.len()
                && whole.get(2).is_some()
            {
                let text = lookup(&whole[1], variables)?;
                return Ok(serde_json::from_str(text).unwrap_or_else(|_| text.into()));
            }
            substitute_text(text, variables)?.into()
        }
        Value::Object(map) => {
            let mut result = serde_json::Map::new();
            for (key, item) in map {
                let key = substitute(&key.as_str().into(), variables)?;
                result.insert(compat::text(&key), substitute(item, variables)?);
            }
            result.into()
        }
        Value::Array(items) => items
            .iter()
            .map(|item| substitute(item, variables))
            .collect::<Result<_>>()?,
        other => other.clone(),
    })
}

pub fn substitute_text(text: &str, variables: &Variables) -> Result<String> {
    let mut result = String::new();
    let mut end = 0;
    for found in TOKEN.captures_iter(text) {
        let whole = found.get(0).expect("group 0 always matches");
        result.push_str(&text[end..whole.start()]);
        match found.get(1) {
            Some(name) => result.push_str(lookup(name.as_str(), variables)?),
            None => result.push_str(&built_in(&found, variables)?),
        }
        end = whole.end();
    }
    result.push_str(&text[end..]);
    Ok(result)
}

fn lookup<'a>(name: &str, variables: &'a Variables) -> Result<&'a str> {
    let value = variables.get(name).map(String::as_str);
    value.ok_or_else(|| tool_error!("Unknown variable {{{{{name}}}}}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn built_in_values() {
        let mut variables = Variables::new();
        set_built_ins(&mut variables);
        let text = |text: &str| substitute_text(text, &variables).unwrap();
        assert_eq!(text("{{$repeat:a:5}}-{{ $repeat:é:2 }}"), "aaaaa-éé");
        assert_eq!(text(&repeated(5001)).len(), 5001);
        let unique = text("{{$unique}}");
        assert_eq!(unique.len(), 12);
        assert_eq!(text("{{$email}}"), format!("{unique}@example.com"));
        assert_eq!(text("{{$unique:3}}"), unique[9..]);
        assert_eq!(text("{{$unique:15}}"), format!("{unique}aaa"));
        assert_eq!(text("{{$uuid}}").len(), 36);
        assert_eq!(text("{{$nope}}"), "{{$nope}}");
        let before = unique;
        set_built_ins(&mut variables);
        assert_ne!(variables[UNIQUE], before);
        assert!(substitute_text("{{$repeat:a:100001}}", &variables).is_err());
        assert!(substitute_text("{{$unique}}", &Variables::new()).is_err());
    }

    #[test]
    fn placeholders_are_replaced_everywhere() {
        let variables = [("id", "7"), ("name", "a\"b"), ("x.y-z", "true")];
        let variables = variables
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        let given = json!({
            "a": ["{{id}}", "{{ id | json }}", "n={{id|json}}", 5, null],
            "{{id}}": {"b": "{{name}}-{{x.y-z}}", "c": "{{name|json}}", "d": "{{x.y-z|json}}"},
            "e": "{{ not a name }} {{1}}",
        });
        let expected = json!({
            "a": ["7", 7, "n=7", 5, null],
            "7": {"b": "a\"b-true", "c": "a\"b", "d": true},
            "e": "{{ not a name }} {{1}}",
        });
        assert_eq!(substitute(&given, &variables).unwrap(), expected);
        let error = substitute(&json!("{{nope}}"), &variables).unwrap_err();
        assert_eq!(error.to_string(), "Unknown variable {{nope}}");
    }
}
