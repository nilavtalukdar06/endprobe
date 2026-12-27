use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::prepare::plain;
use crate::compat::{dumps, quoted};
use crate::error::Result;
use crate::services::files;
use crate::{bail, tool_error};

pub const FILE: &str = "$file";
const MAX_BYTES: usize = 10 * 1024 * 1024;
const FILE_FIELDS: [&str; 5] = [
    "path",
    "content",
    "content_base64",
    "filename",
    "content_type",
];

pub struct Encoded {
    pub content_type: String,
    pub content: Vec<u8>,
}

pub fn is_multipart(content_type: &str) -> bool {
    content_type
        .trim()
        .to_lowercase()
        .starts_with("multipart/form-data")
}

pub fn file_of(value: &Value) -> Option<&Value> {
    let map = value.as_object().filter(|map| map.len() == 1)?;
    map.get(FILE)
}

fn type_for(filename: &str) -> &'static str {
    let extension = filename.rsplit_once('.').map(|(_, end)| end.to_lowercase());
    match extension.as_deref() {
        Some("txt" | "log") => "text/plain",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("mp3") => "audio/mpeg",
        Some("mp4") => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn escape(name: &str) -> String {
    name.replace('"', "%22")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

struct Part {
    filename: Option<String>,
    content_type: Option<String>,
    content: Vec<u8>,
}

fn file_part(field: &str, file: &Value) -> Result<Part> {
    let field = quoted(field);
    let Some(file) = file.as_object() else {
        bail!("The {FILE} of {field} must be an object with a path, content or content_base64");
    };
    if let Some(unknown) = file.keys().find(|key| !FILE_FIELDS.contains(&key.as_str())) {
        bail!(
            "The {FILE} of {field} has an unknown key {}",
            quoted(unknown)
        );
    }
    let given = |key: &str| match file.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str())),
        Some(_) => Err(tool_error!("The {key} of {field} must be a string")),
    };
    let (name, content) = match (given("path")?, given("content")?, given("content_base64")?) {
        (Some(path), None, None) => {
            let file = files::read(path, MAX_BYTES)?;
            (file.name, file.bytes)
        }
        (None, Some(text), None) => ("file.txt".to_string(), text.as_bytes().to_vec()),
        (None, None, Some(encoded)) => {
            let content = BASE64_STANDARD
                .decode(encoded)
                .map_err(|_| tool_error!("The content_base64 of {field} is not valid base64"))?;
            ("file.bin".to_string(), content)
        }
        _ => bail!("The {FILE} of {field} needs one of path, content and content_base64"),
    };
    let filename = given("filename")?.map_or(name, str::to_string);
    let content_type = given("content_type")?.unwrap_or_else(|| type_for(&filename));
    if content_type.chars().any(char::is_control) {
        bail!("The content_type of {field} is not valid");
    }
    Ok(Part {
        content_type: Some(content_type.to_string()),
        filename: Some(filename),
        content,
    })
}

fn part(field: &str, value: &Value) -> Result<Part> {
    if let Some(file) = file_of(value) {
        return file_part(field, file);
    }
    let is_json = value.is_object() || value.is_array();
    Ok(Part {
        filename: None,
        content_type: is_json.then(|| "application/json".to_string()),
        content: if is_json { dumps(value) } else { plain(value) }.into_bytes(),
    })
}

pub fn encode(fields: &Map<String, Value>) -> Result<Encoded> {
    let boundary = format!("endprobe-{}", Uuid::new_v4().simple());
    let mut content = Vec::new();
    for (name, value) in fields {
        let values = value
            .as_array()
            .map_or(std::slice::from_ref(value), Vec::as_slice);
        for value in values.iter().filter(|value| !value.is_null()) {
            let part = part(name, value)?;
            let mut head = format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"",
                escape(name)
            );
            if let Some(filename) = part.filename {
                head += &format!("; filename=\"{}\"", escape(&filename));
            }
            if let Some(kind) = part.content_type {
                head += &format!("\r\nContent-Type: {kind}");
            }
            content.extend_from_slice(head.as_bytes());
            content.extend_from_slice(b"\r\n\r\n");
            content.extend_from_slice(&part.content);
            content.extend_from_slice(b"\r\n");
            if content.len() > MAX_BYTES {
                bail!("The multipart body is larger than {MAX_BYTES} bytes");
            }
        }
    }
    content.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok(Encoded {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        content,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn encoded(body: Value) -> Result<Encoded> {
        encode(body.as_object().unwrap())
    }

    #[test]
    fn fields_and_files_become_parts() {
        let body = json!({
            "n": 1, "no": null, "tags": ["a", true], "o": {"x": 1},
            "a\"b": {"$file": {"filename": "x\"\r\n.png", "content_base64": "AP8="}},
        });
        let done = encoded(body).unwrap();
        let boundary = done.content_type.split_once("boundary=").unwrap().1;
        let mut expected = Vec::new();
        for (head, content) in [
            ("name=\"n\"", &b"1"[..]),
            ("name=\"tags\"", b"a"),
            ("name=\"tags\"", b"true"),
            (
                "name=\"o\"\r\nContent-Type: application/json",
                br#"{"x": 1}"#,
            ),
            (
                "name=\"a%22b\"; filename=\"x%22%0D%0A.png\"\r\nContent-Type: image/png",
                b"\x00\xff",
            ),
        ] {
            let head = format!("--{boundary}\r\nContent-Disposition: form-data; {head}\r\n\r\n");
            expected.extend_from_slice(head.as_bytes());
            expected.extend_from_slice(content);
            expected.extend_from_slice(b"\r\n");
        }
        expected.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        assert_eq!(
            String::from_utf8_lossy(&done.content),
            String::from_utf8_lossy(&expected)
        );
        assert_eq!(done.content, expected);
    }

    #[test]
    fn wrong_files_are_refused() {
        for (file, problem) in [
            (json!("a.txt"), "must be an object"),
            (json!({}), "needs one of"),
            (json!({"path": "a", "content": "b"}), "needs one of"),
            (json!({"content": 5}), "must be a string"),
            (json!({"content_base64": "?"}), "not valid base64"),
            (json!({"content": "a", "name": "b"}), "unknown key"),
            (
                json!({"content": "a", "content_type": "a\r\nX: b"}),
                "not valid",
            ),
        ] {
            let error = encoded(json!({"f": {"$file": file}})).err().unwrap();
            assert!(error.to_string().contains(problem), "{error}");
        }
        let large = "a".repeat(MAX_BYTES);
        assert!(encoded(json!({"f": large})).is_err());
    }
}
