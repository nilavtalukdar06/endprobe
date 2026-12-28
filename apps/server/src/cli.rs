use serde_json::{Value, json};

use crate::tools::register_tools;

const HELP: &str = "\
Endprobe lets AI coding agents test backend APIs.

Usage:
  endprobe                   Start the MCP server on standard input and output
  endprobe serve             Run the mock servers, and receive webhooks and emails
  endprobe config <client>   Show how to connect a client to this program
  endprobe --version         Show the version
  endprobe --help            Show this help

Clients:
  claude, claude-desktop, codex, cursor, gemini, opencode, vscode, json

Settings (environment variables):
  ENDPROBE_DATA_DIR     Folder for the database, encryption key and reports
  ENDPROBE_FILES_DIR    Folder that documents and uploads may be read from
  ENDPROBE_SECRET_KEY   Key that encrypts stored secrets
  ENDPROBE_PROMPTS      Set to off to hide the server's prompts
  ENDPROBE_LISTEN       Address for serve. Default: 127.0.0.1:4010
  ENDPROBE_SMTP_LISTEN  Address to receive emails at, or off. Default: 127.0.0.1:1025
  ENDPROBE_PUBLIC_URL   URL that others reach serve at, if it is a different one

Documentation: https://github.com/nilavtalukdar06/endprobe";

pub enum Action {
    Connect,
    Listen,
    Print(String),
    Refuse(String),
}

pub fn action(arguments: &[String], program: &str) -> Action {
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    match arguments[..] {
        [] => Action::Connect,
        ["serve"] => Action::Listen,
        ["tools"] => Action::Print(pretty(&json!(register_tools().definitions()))),
        ["--version" | "-V"] => Action::Print(format!("endprobe {}", env!("CARGO_PKG_VERSION"))),
        ["--help" | "-h" | "help"] => Action::Print(HELP.into()),
        ["config", client] => match config(client, program) {
            Some(shown) => Action::Print(shown),
            None => Action::Refuse(format!("Unknown client '{client}'.\n\n{HELP}")),
        },
        _ => Action::Refuse(format!(
            "Unknown arguments: {}\n\n{HELP}",
            arguments.join(" ")
        )),
    }
}

fn shell(program: &str) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "/._-+@:".contains(c);
    if program.chars().all(is_plain) {
        return program.to_string();
    }
    if cfg!(windows) {
        return format!("\"{program}\"");
    }
    format!("'{}'", program.replace('\'', r"'\''"))
}

fn config(client: &str, program: &str) -> Option<String> {
    let quoted = shell(program);
    let servers = |entry: Value| pretty(&json!({"mcpServers": {"endprobe": entry}}));
    let plain = || servers(json!({"command": program}));
    let file = |path: &str, content: String| format!("Add this to {path}:\n\n{content}");
    Some(match client {
        "claude" => format!("claude mcp add --scope user endprobe -- {quoted}"),
        "codex" => format!("codex mcp add endprobe -- {quoted}"),
        "gemini" => format!("gemini mcp add --scope user endprobe {quoted}"),
        "cursor" => file("~/.cursor/mcp.json", plain()),
        "claude-desktop" => {
            let home = "/path/to/your/project";
            let entry = json!({"command": program, "env": {"ENDPROBE_FILES_DIR": home}});
            file(
                "claude_desktop_config.json, which Settings > Developer opens",
                servers(entry),
            )
        }
        "vscode" => file(
            "~/.copilot/mcp-config.json, or .mcp.json in one workspace",
            servers(json!({"type": "stdio", "command": program})),
        ),
        "opencode" => {
            let entry = json!({"type": "local", "command": [program]});
            let first = json!({"mcp": {"endprobe": entry}});
            let second = json!({"mcp": {"servers": {"endprobe": entry}}});
            format!(
                "Add this to ~/.config/opencode/opencode.json.\n\nOpenCode 1:\n\n{}\n\nOpenCode \
                 2:\n\n{}",
                pretty(&first),
                pretty(&second)
            )
        }
        "json" => plain(),
        _ => return None,
    })
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_client_in_the_help_has_a_configuration() {
        let line = HELP.lines().skip_while(|line| *line != "Clients:").nth(1);
        for client in line.unwrap().split(',').map(str::trim) {
            let shown = config(client, "/opt/bin/endprobe").unwrap();
            assert!(shown.contains("/opt/bin/endprobe"), "{client}: {shown}");
        }
        assert!(config("nope", "x").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn paths_with_spaces_are_quoted() {
        let shown = config("claude", "/My Tools/it's").unwrap();
        assert!(shown.ends_with(r"-- '/My Tools/it'\''s'"), "{shown}");
    }
}
