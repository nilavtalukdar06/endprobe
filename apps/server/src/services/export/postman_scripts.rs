use serde_json::{Map, Value, json};

use crate::compat::{dumps, head, text};
use crate::error::Result;
use crate::models::{Assertion, Operator};
use crate::services::execution::extraction::{Segment, path_segments, split_root};
use crate::services::execution::templating::PLACEHOLDER;

const HELPERS: &str = "\
let body;
try { body = pm.response.json(); } catch (e) { body = pm.response.text(); }
const get = (node, path) => path.reduce((value, key) =>
    value !== null && typeof value === 'object' &&
    Object.prototype.hasOwnProperty.call(value, key) ? value[key] : undefined, node);
const header = (name) => pm.response.headers.has(name) ? pm.response.headers.get(name) : undefined;
const typeOf = (value) => value === null ? 'null' : Array.isArray(value) ? 'array' : typeof value;
const asText = (value) => typeof value === 'string' ? value : JSON.stringify(value);
const pattern = (text) => text.startsWith('(?i)') ? new RegExp(text.slice(4), 'i') : new RegExp(text);";

const FILL: &str = "\
const typed = (text) => { try { return JSON.parse(text); } catch (e) { return text; } };
const fill = (node, actual) => {
    if (Array.isArray(node)) return node.map((item) => fill(item, actual));
    if (node !== null && typeof node === 'object') return Object.fromEntries(
        Object.entries(node).map(([key, item]) => [key, fill(item, actual)]));
    if (typeof node !== 'string') return node;
    const whole = /^\\{\\{\\s*([\\w.-]+)\\s*(\\|\\s*json\\s*)?\\}\\}$/.exec(node);
    if (!whole) return pm.variables.replaceIn(node);
    const value = String(pm.variables.get(whole[1]));
    const holdsText = Array.isArray(actual) ? actual.some((item) => typeof item === 'string')
        : actual === null || actual === undefined || typeof actual === 'string';
    return whole[2] || !holdsText ? typed(value) : value;
};";

const SENT: &str = "\
let sent;
try { sent = JSON.parse(pm.variables.replaceIn(pm.request.body.raw)); } catch (e) { sent = null; }";

fn js(text: &str) -> String {
    dumps(&text.into())
}

fn value(source: &str, path: &str) -> Result<String> {
    match source {
        "status" => return Ok("pm.response.code".to_string()),
        "duration_ms" => return Ok("pm.response.responseTime".to_string()),
        _ => {}
    }
    let segments: Vec<Value> = path_segments(path)?
        .into_iter()
        .map(|segment| match segment {
            Segment::Name(name) => name.into(),
            Segment::Index(index) => index.into(),
        })
        .collect();
    let name = || js(&segments.iter().map(text).collect::<Vec<_>>().join("."));
    Ok(match source {
        "headers" => format!("header({})", name()),
        "cookies" => format!("pm.cookies.get({})", name()),
        "sent" => format!("get(sent, {})", dumps(&json!(segments))),
        _ => format!("get(body, {})", dumps(&json!(segments))),
    })
}

fn check(operator: Operator, expected: &Value) -> String {
    let want = match PLACEHOLDER.is_match(&dumps(expected)) {
        true => format!("fill({}, actual)", dumps(expected)),
        false => dumps(expected),
    };
    match operator {
        Operator::Equals => format!("pm.expect(actual).to.eql({want});"),
        Operator::NotEquals => {
            format!("if (actual !== undefined) pm.expect(actual).to.not.eql({want});")
        }
        Operator::In => format!("pm.expect({want}).to.deep.include(actual);"),
        Operator::NotIn => {
            format!("if (actual !== undefined) pm.expect({want}).to.not.deep.include(actual);")
        }
        Operator::Exists => {
            let negation = if *expected == Value::Bool(false) {
                ""
            } else {
                "not."
            };
            format!("pm.expect(actual).to.{negation}be.undefined;")
        }
        Operator::Type if expected == "integer" => {
            "pm.expect(Number.isInteger(actual)).to.be.true;".to_string()
        }
        Operator::Type => format!("pm.expect(typeOf(actual)).to.eql({want});"),
        Operator::Contains => format!(
            "if (typeOf(actual) === 'object') pm.expect(actual).to.have.property({want});\n    \
             else pm.expect(actual).to.include({want});"
        ),
        Operator::LessThan => format!("pm.expect(actual).to.be.below({want});"),
        Operator::GreaterThan => format!("pm.expect(actual).to.be.above({want});"),
        Operator::Length => format!(
            "pm.expect(typeOf(actual) === 'object' ? Object.keys(actual) : \
             [...actual]).to.have.lengthOf({want});"
        ),
        Operator::Matches | Operator::NotMatches => {
            let negation = if operator == Operator::Matches {
                ""
            } else {
                "not."
            };
            let guard = if negation.is_empty() {
                ""
            } else {
                "if (actual !== undefined) "
            };
            format!("{guard}pm.expect(asText(actual)).to.{negation}match(pattern({want}));")
        }
    }
}

pub fn test_script(assertions: &[Assertion], extract: &Map<String, Value>) -> Result<Vec<String>> {
    let mut parts = vec![HELPERS.to_string()];
    let uses_variables = |check: &Assertion| PLACEHOLDER.is_match(&dumps(&check.expected_value));
    if assertions.iter().any(uses_variables) {
        parts.push(FILL.to_string());
    }
    if assertions.is_empty() {
        parts.push(
            "pm.test('status is below 400', () => \
             pm.expect(pm.response.code).to.be.below(400));"
                .to_string(),
        );
    }
    for Assertion {
        field,
        operator,
        expected_value,
        ..
    } in assertions
    {
        let title = format!("{field} {operator} {}", dumps(expected_value));
        let Some((source, path)) = split_root(
            field,
            &["status", "headers", "cookies", "body", "duration_ms"],
        ) else {
            let title = js(&title);
            parts.push(format!(
                "pm.test({title}, () => pm.expect.fail('unknown field'));"
            ));
            continue;
        };
        parts.push(format!(
            "pm.test({}, () => {{\n    const actual = {};\n    {}\n}});",
            js(head(&title, 200)),
            value(source, path)?,
            check(*operator, expected_value)
        ));
    }
    for (name, expression) in extract {
        let expression = text(expression);
        let roots = ["status", "headers", "cookies", "body", "$"];
        let mut values = Vec::new();
        for alternative in expression.split("||") {
            let alternative = alternative.trim();
            if let Some(path) = alternative.strip_prefix("request.body") {
                if !parts.iter().any(|part| part == SENT) {
                    parts.push(SENT.to_string());
                }
                values.push(value("sent", path)?);
            } else if let Some((source, path)) = split_root(alternative, &roots) {
                let source = if source == "$" { "body" } else { source };
                values.push(value(source, path)?);
            }
        }
        if values.is_empty() {
            continue;
        }
        parts.push(format!(
            "{{\n    const value = {};\n    if (value !== undefined && value !== null) \
             pm.collectionVariables.set({}, typeof value === 'string' ? value : \
             JSON.stringify(value));\n}}",
            values.join(" ?? "),
            js(name)
        ));
    }
    Ok(parts.join("\n").split('\n').map(str::to_string).collect())
}
