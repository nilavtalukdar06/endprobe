use std::sync::LazyLock;

use rmcp::model::{
    ErrorData, GetPromptRequestParams, GetPromptResult, Prompt, PromptArgument, PromptMessage, Role,
};
use serde_json::Value;

use crate::compat::{quoted, text};
use crate::settings::setting;

const REQUEST: &str = "request";
const PLACE: &str = "$ARGUMENTS";

struct Skill {
    name: &'static str,
    description: &'static str,
    body: &'static str,
}

macro_rules! skills {
    ($($name:literal),+ $(,)?) => {
        [$(parse($name, include_str!(concat!(
            "../../../plugins/endprobe/skills/", $name, "/SKILL.md"
        )))),+]
    };
}

static SKILLS: LazyLock<[Skill; 10]> = LazyLock::new(|| {
    skills![
        "endprobe",
        "setup",
        "test",
        "security",
        "load",
        "websocket",
        "mock",
        "webhooks",
        "debug",
        "regressions",
    ]
});

fn parse(name: &'static str, file: &'static str) -> Skill {
    let parts = file
        .strip_prefix("---\n")
        .and_then(|f| f.split_once("\n---\n"));
    let (head, body) = parts.unwrap_or(("", file));
    let description = head
        .lines()
        .find_map(|line| line.strip_prefix("description: "));
    Skill {
        name,
        description: description.unwrap_or_default(),
        body: body.trim(),
    }
}

pub fn enabled() -> bool {
    setting("ENDPROBE_PROMPTS").is_none_or(|value| value != "off")
}

pub fn list() -> Vec<Prompt> {
    let argument = || {
        PromptArgument::new(REQUEST)
            .with_description("What to do, in your own words")
            .with_required(false)
    };
    SKILLS
        .iter()
        .map(|skill| Prompt::new(skill.name, Some(skill.description), Some(vec![argument()])))
        .collect()
}

pub fn get(request: &GetPromptRequestParams) -> Result<GetPromptResult, ErrorData> {
    let skill = SKILLS.iter().find(|skill| skill.name == request.name);
    let Some(skill) = skill else {
        let message = format!("Unknown prompt: {}", quoted(&request.name));
        return Err(ErrorData::invalid_params(message, None));
    };
    let given = request.arguments.as_ref().and_then(|a| a.get(REQUEST));
    let given = given.filter(|value| **value != Value::Null).map(text);
    let given = given.filter(|text| !text.trim().is_empty());
    let filled = skill
        .body
        .replace(PLACE, given.as_deref().unwrap_or("none"));
    let messages = vec![PromptMessage::new_text(Role::User, filled)];
    Ok(GetPromptResult::new(messages).with_description(skill.description))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_skill_is_a_prompt() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/endprobe/skills");
        let mut found: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.starts_with('.'))
            .collect();
        let mut known: Vec<_> = SKILLS.iter().map(|skill| skill.name.to_string()).collect();
        found.sort();
        known.sort();
        assert_eq!(found, known);
        for skill in SKILLS.iter() {
            assert!(!skill.description.is_empty(), "{}", skill.name);
            assert!(skill.body.starts_with("# "), "{}", skill.name);
            assert_eq!(skill.body.matches(PLACE).count(), 1, "{}", skill.name);
        }
    }
}
