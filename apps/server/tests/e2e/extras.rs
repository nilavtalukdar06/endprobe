use serde_json::{Value, json};

use crate::mock::{Mock, Response};
use crate::support::{Client, DataDir, NOWHERE, case, each, get, list, random_id, server, text};

#[test]
fn prompts_come_from_the_skills() {
    let root = DataDir::new();
    let c = Client::start(&root);
    let prompts = c.request("prompts/list", json!({}))["prompts"].take();
    assert_eq!(
        each(&prompts, "name"),
        [
            "endprobe",
            "setup",
            "test",
            "security",
            "load",
            "websocket",
            "mock",
            "webhooks",
            "debug",
            "regressions"
        ]
    );
    assert!(text(&prompts[2]["description"]).contains("Generate, save and run"));
    let shown = |arguments: Value| {
        let got = c.request(
            "prompts/get",
            json!({"name": "test", "arguments": arguments}),
        );
        text(&got["messages"][0]["content"]["text"]).to_string()
    };
    let filled = shown(json!({"request": "the $1 orders"}));
    assert!(filled.starts_with("# Test an API"), "{filled}");
    assert!(filled.contains("What to test, if given: the $1 orders\n"));
    assert!(shown(json!({})).contains("What to test, if given: none\n"));
    let error = c
        .try_request("prompts/get", json!({"name": "nope"}))
        .unwrap_err();
    assert!(text(&error["message"]).contains("nope"));
    drop(c);

    let c = Client::with_settings(&root, &[("ENDPROBE_PROMPTS", "off")]);
    assert_eq!(c.request("prompts/list", json!({}))["prompts"], json!([]));
}

#[test]
fn resources_show_saved_data() {
    let (root, mock) = (
        DataDir::new(),
        Mock::start(|_| Response::json(500, json!({"token": "tok-SECRET-1"}))),
    );
    let c = Client::start(&root);
    let api = c.register("shop", &mock.url);
    c.register("other", NOWHERE);
    c.ok(
        "set_request_variables",
        json!({"api_id": api, "variables": {"key": "hidden-value-1"}}),
    );
    let suite = c.ok(
        "save_test_suite",
        json!({"name": "s", "test_cases": [case(&api, "a", &[get("/", &[])])]}),
    );
    let run = c.ok("run_test_suite", json!({"suite_id": suite["suite_id"]}));

    let resources = c.request("resources/list", json!({}))["resources"].take();
    assert_eq!(each(&resources, "name"), ["apis", "other", "shop"]);
    let templates = c.request("resources/templates/list", json!({}))["resourceTemplates"].take();
    assert_eq!(
        each(&templates, "uriTemplate"),
        [
            "endprobe://apis/{id}",
            "endprobe://suites/{id}",
            "endprobe://runs/{id}"
        ]
    );
    let read = |uri: String| {
        let got = c.request("resources/read", json!({"uri": uri}));
        assert_eq!(got["contents"][0]["mimeType"], "application/json");
        serde_json::from_str::<Value>(text(&got["contents"][0]["text"])).unwrap()
    };
    assert_eq!(list(&read("endprobe://apis".into())).len(), 2);
    let details = read(text(&resources[2]["uri"]).into());
    assert_eq!(details, c.ok("get_api_details", json!({"api_id": api})));
    assert!(!details.to_string().contains("hidden-value-1"));
    let shown = read(format!("endprobe://suites/{}", text(&suite["suite_id"])));
    assert_eq!(shown["name"], "s");
    let shown = read(format!("endprobe://runs/{}", text(&run["execution_id"])));
    assert_eq!(shown, run);
    assert!(!shown.to_string().contains("tok-SECRET-1"));

    for uri in [
        "endprobe://nope".into(),
        "endprobe://apis/7".into(),
        "file:///etc/hosts".into(),
        format!("endprobe://runs/{}", text(&random_id())),
    ] {
        assert!(
            c.try_request("resources/read", json!({"uri": uri}))
                .is_err(),
            "{uri}"
        );
    }
}

#[test]
fn command_line() {
    let root = DataDir::new();
    let run = |arguments: &[&str]| {
        let done = server(&root).args(arguments).output().unwrap();
        let show = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
        (done.status.code(), show(done.stdout), show(done.stderr))
    };
    let version = format!("endprobe {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(run(&["--version"]), (Some(0), version, String::new()));
    assert!(run(&["--help"]).1.contains("endprobe config <client>"));
    let (code, shown, _) = run(&["config", "cursor"]);
    assert_eq!(code, Some(0));
    let settings: Value = serde_json::from_str(shown.split_once("\n\n").unwrap().1).unwrap();
    let program = text(&settings["mcpServers"]["endprobe"]["command"]);
    assert!(std::path::Path::new(program).is_file(), "{program}");
    for wrong in [&["config", "nope"][..], &["config"], &["--what"]] {
        let (code, shown, problem) = run(wrong);
        assert_eq!((code, shown.as_str()), (Some(2), ""));
        assert!(problem.contains("Unknown"), "{problem}");
    }
    assert!(!root.join("app.db").exists());
}
