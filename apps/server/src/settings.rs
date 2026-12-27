use std::ffi::{OsStr, OsString};

const PREFIX: &str = "ENDPROBE_";
const FORMER_PREFIX: &str = "API_TESTING_MCP_";

pub fn setting(name: &str) -> Option<OsString> {
    choose(name, |name| std::env::var_os(name))
}

fn choose(name: &str, read: impl Fn(&str) -> Option<OsString>) -> Option<OsString> {
    let former = name.replacen(PREFIX, FORMER_PREFIX, 1);
    [name, &former]
        .into_iter()
        .filter_map(read)
        .find(|value| !value.is_empty() && !is_unfilled(value))
}

fn is_unfilled(value: &OsStr) -> bool {
    value
        .to_str()
        .is_some_and(|text| text.starts_with("${") && text.ends_with('}'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn former_names_still_work() {
        let with = |set: &'static [(&str, &str)]| {
            choose("ENDPROBE_DATA_DIR", move |name| {
                let found = set.iter().find(|(known, _)| *known == name);
                found.map(|(_, value)| value.into())
            })
        };
        let (new, old) = ("ENDPROBE_DATA_DIR", "API_TESTING_MCP_DATA_DIR");
        assert_eq!(with(&[]), None);
        assert_eq!(
            with(&[("ENDPROBE_DATA_DIR", "${user_config.folder}")]),
            None
        );
        assert_eq!(old.replace(FORMER_PREFIX, PREFIX), new);
        assert_eq!(
            with(&[("API_TESTING_MCP_DATA_DIR", "/old")]),
            Some("/old".into())
        );
        assert_eq!(
            with(&[
                ("API_TESTING_MCP_DATA_DIR", "/old"),
                ("ENDPROBE_DATA_DIR", "/new")
            ]),
            Some("/new".into())
        );
        assert_eq!(
            with(&[
                ("API_TESTING_MCP_DATA_DIR", "/old"),
                ("ENDPROBE_DATA_DIR", "")
            ]),
            Some("/old".into())
        );
    }
}
