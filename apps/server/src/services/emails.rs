use std::sync::{Arc, LazyLock};
use std::time::Duration;

use mail_parser::{MessageParser, MimeHeaders, PartType};
use regex::Regex;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use super::received::{self, Owner, Payload};
use crate::db;
use crate::error::Result;

const MAX_CONNECTIONS: usize = 50;
const MAX_EMAIL_BYTES: usize = 10 * 1024 * 1024;
const MAX_LINE_BYTES: u64 = 4096;
const MAX_TEXT: usize = 200_000;
const MAX_RECIPIENTS: usize = 100;
const SILENCE: Duration = Duration::from_secs(60);
const ACCEPTED: u16 = 250;

static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https?://[^\s"'<>\\)\]]+"#).unwrap());

pub async fn listen(listener: TcpListener) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let Ok(slot) = slots.clone().acquire_owned().await else {
            return;
        };
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(async move {
                    let _ = talk(stream).await;
                    drop(slot);
                });
            }
            Err(error) => {
                eprintln!("An SMTP connection could not be accepted: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn line(reader: &mut (impl AsyncBufRead + Unpin)) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let read = reader
        .take(MAX_LINE_BYTES)
        .read_until(b'\n', &mut line)
        .await?;
    if read == 0 {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(&line).trim_end().to_string()))
}

async fn message(reader: &mut (impl AsyncBufRead + Unpin)) -> std::io::Result<Option<Vec<u8>>> {
    let mut whole = Vec::new();
    let mut is_too_long = false;
    loop {
        let mut line = Vec::new();
        let limit = MAX_EMAIL_BYTES as u64;
        if reader.take(limit).read_until(b'\n', &mut line).await? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        if line == b".\r\n" || line == b".\n" {
            return Ok((!is_too_long).then_some(whole));
        }
        let line = line.strip_prefix(b".").unwrap_or(&line);
        is_too_long |= whole.len() + line.len() > MAX_EMAIL_BYTES;
        if !is_too_long {
            whole.extend_from_slice(line);
        }
    }
}

fn address(argument: &str) -> Option<String> {
    let (_, rest) = argument.split_once(':')?;
    let rest = rest.trim();
    let address = match rest.strip_prefix('<') {
        Some(rest) => rest.split_once('>')?.0,
        None => rest.split_whitespace().next()?,
    };
    Some(address.to_string())
}

async fn talk(stream: TcpStream) -> std::io::Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let mut sender: Option<String> = None;
    let mut recipients: Vec<String> = Vec::new();
    writer.write_all(b"220 endprobe ESMTP\r\n").await?;
    while let Some(command) = tokio::time::timeout(SILENCE, line(&mut reader)).await?? {
        let (verb, argument) = command.split_once(' ').unwrap_or((&command, ""));
        let reply = match verb.to_uppercase().as_str() {
            "HELO" => "250 endprobe".to_string(),
            "EHLO" => format!(
                "250-endprobe\r\n250-SIZE {MAX_EMAIL_BYTES}\r\n250-8BITMIME\r\n250-SMTPUTF8\r\n\
                 250 AUTH PLAIN LOGIN"
            ),
            "AUTH" => {
                let mut parts = argument.split_whitespace();
                let kind = parts.next().unwrap_or_default().to_uppercase();
                let prompts: &[&str] = match (kind.as_str(), parts.next()) {
                    ("PLAIN", None) => &["334 "],
                    ("LOGIN", None) => &["334 VXNlcm5hbWU6", "334 UGFzc3dvcmQ6"],
                    ("LOGIN", Some(_)) => &["334 UGFzc3dvcmQ6"],
                    _ => &[],
                };
                for prompt in prompts {
                    writer.write_all(format!("{prompt}\r\n").as_bytes()).await?;
                    tokio::time::timeout(SILENCE, line(&mut reader)).await??;
                }
                "235 Any login is accepted".into()
            }
            "MAIL" => match address(argument) {
                Some(from) => {
                    sender = Some(from);
                    recipients.clear();
                    "250 OK".into()
                }
                None => "501 Use MAIL FROM:<address>".into(),
            },
            "RCPT" => match address(argument) {
                _ if sender.is_none() => "503 Send MAIL first".into(),
                Some(_) if recipients.len() >= MAX_RECIPIENTS => "452 Too many recipients".into(),
                Some(to) => {
                    recipients.push(to);
                    "250 OK".into()
                }
                None => "501 Use RCPT TO:<address>".into(),
            },
            "DATA" if recipients.is_empty() => "503 Send MAIL and RCPT first".into(),
            "DATA" => {
                writer.write_all(b"354 End with a single dot\r\n").await?;
                let content = tokio::time::timeout(SILENCE, message(&mut reader)).await??;
                let from = sender.take().unwrap_or_default();
                let to = std::mem::take(&mut recipients);
                match content {
                    None => format!("552 Emails can have up to {MAX_EMAIL_BYTES} bytes"),
                    Some(content) => {
                        let kept = move || store(&from, &to, &content);
                        match tokio::task::spawn_blocking(kept).await {
                            Ok(Ok(())) => "250 Kept".into(),
                            Ok(Err(error)) => {
                                eprintln!("An email could not be kept: {error}");
                                "451 The email could not be kept".into()
                            }
                            Err(_) => "451 Endprobe failed unexpectedly".into(),
                        }
                    }
                }
            }
            "RSET" => {
                sender = None;
                recipients.clear();
                "250 OK".into()
            }
            "NOOP" => "250 OK".into(),
            "QUIT" => {
                writer.write_all(b"221 Bye\r\n").await?;
                return Ok(());
            }
            _ => "502 Not supported".into(),
        };
        writer.write_all(format!("{reply}\r\n").as_bytes()).await?;
    }
    Ok(())
}

fn cut(text: &str) -> String {
    crate::compat::head(text, MAX_TEXT).to_string()
}

fn links(texts: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for text in texts {
        for link in LINK.find_iter(text) {
            let link = link.as_str().replace("&amp;", "&");
            let link = link.trim_end_matches(['.', ',', ';', ':', '!', '?']);
            if !found.iter().any(|known| known == link) {
                found.push(link.to_string());
            }
        }
    }
    found
}

fn describe(from: &str, to: &[String], content: &[u8]) -> (Vec<(String, String)>, Value) {
    let parsed = MessageParser::default().parse(content);
    let headers = parsed.iter().flat_map(|message| message.headers_raw());
    let headers = headers.map(|(name, value)| (name.to_lowercase(), value.trim().to_string()));
    let part = |body: Option<std::borrow::Cow<'_, str>>| body.map(|body| cut(&body));
    let text = parsed
        .as_ref()
        .and_then(|message| part(message.body_text(0)));
    let html = parsed
        .as_ref()
        .filter(|message| {
            let part = message.html_part(0);
            part.is_some_and(|part| matches!(part.body, PartType::Html(_)))
        })
        .and_then(|message| part(message.body_html(0)));
    let attachments: Vec<_> = parsed
        .iter()
        .flat_map(|message| message.attachments())
        .map(|part| {
            let kind = part.content_type();
            let kind = kind.map(|kind| match kind.subtype() {
                Some(subtype) => format!("{}/{subtype}", kind.ctype()),
                None => kind.ctype().to_string(),
            });
            json!({"name": part.attachment_name(), "content_type": kind, "bytes": part.len()})
        })
        .collect();
    let texts = [text.as_deref(), html.as_deref()];
    let links = links(&texts.into_iter().flatten().collect::<Vec<_>>());
    let subject = parsed.as_ref().and_then(|message| message.subject());
    let body = json!({
        "from": from,
        "to": to,
        "subject": subject,
        "text": text,
        "html": html,
        "links": links,
        "attachments": attachments,
    });
    (headers.collect(), body)
}

fn store(from: &str, to: &[String], content: &[u8]) -> Result<()> {
    let (headers, body) = describe(from, to, content);
    let payload = Payload::new(String::new(), headers, body.to_string().as_bytes());
    db::write(|db| {
        received::keep(
            db,
            Owner::Emails,
            "EMAIL",
            &to.join(", "),
            ACCEPTED,
            &payload,
        )
    })
}

pub fn is_to(payload: &Payload, wanted: &str) -> bool {
    let body = payload.parsed_body();
    let mut to = body["to"].as_array().into_iter().flatten();
    to.any(|to| {
        to.as_str()
            .is_some_and(|to| to.eq_ignore_ascii_case(wanted.trim()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_an_email() {
        let content = "From: Shop <shop@a.test>\r\nTo: ann@a.test\r\nSubject: =?utf-8?Q?Best=C3=A4tigen?=\r\n\
            MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n\
            --b\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
            Your code is 482913. Open https://a.test/v?t=3Dx&u=3D1.\r\n\
            --b\r\nContent-Type: text/html\r\n\r\n<a href=\"https://a.test/v?t=x&amp;u=1\">Go</a>\r\n--b--\r\n";
        let (headers, body) = describe("shop@a.test", &["ann@a.test".into()], content.as_bytes());
        assert_eq!(body["subject"], "Bestätigen");
        assert!(body["text"].as_str().unwrap().contains("482913"));
        assert!(body["html"].as_str().unwrap().contains("<a href"));
        assert_eq!(body["links"], json!(["https://a.test/v?t=x&u=1"]));
        assert!(headers.iter().any(|(name, _)| name == "subject"));
        let (_, plain) = describe("", &[], b"Subject: Hi\r\n\r\nHello\r\n");
        assert_eq!(
            (&plain["text"], &plain["html"]),
            (&json!("Hello\r\n"), &Value::Null)
        );
    }

    #[test]
    fn addresses() {
        assert_eq!(address("FROM:<a@b.c> SIZE=5").as_deref(), Some("a@b.c"));
        assert_eq!(address("TO: a@b.c").as_deref(), Some("a@b.c"));
        assert_eq!(address("FROM:<>").as_deref(), Some(""));
        assert!(address("nothing").is_none());
    }
}
