//! The messages of the client and to it. Unlike that of `lsp_server`, the reader goes on after a message it cannot
//! understand inside correct framing (a response without an id, an id of another type). A broken frame (a header that
//! is none, no or an unreadable `Content-Length`) ends the reader, and so the server.

use std::collections::BTreeSet;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender};
use lsp_server::{Connection, ErrorCode, Message, RequestId, Response};
use tracing::{error, warn};

/// The content of the next message, `None` at the end of the input before its first byte. An empty line before the first
/// header is skipped, the one after a header ends the block. A header is `name:value` with a name of ASCII letters, digits
/// and `-`; only `Content-Length` is read. A block that is none (a line without `:`, a bad name, an unreadable size, no
/// `Content-Length`) is `InvalidData`: the stream cannot be read on.
fn read_content(input: &mut dyn BufRead) -> io::Result<Option<Vec<u8>>> {
    let invalid = |what: &str, line: &str| {
        let shown: String = line.chars().take(200).collect();
        io::Error::new(io::ErrorKind::InvalidData, format!("{what}: {shown}"))
    };
    let mut size = None;
    let mut headers = 0;
    let mut line = vec![];
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            return match headers {
                0 => Ok(None),
                _ => Err(io::ErrorKind::UnexpectedEof.into()),
            };
        }
        let header = String::from_utf8_lossy(&line);
        let header = header.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            match headers {
                0 => continue,
                _ => break,
            }
        }
        headers += 1;
        let Some((name, value)) = header.split_once(':') else { return Err(invalid("Not a header", header)) };
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return Err(invalid("Not a header name", header));
        }
        if name.eq_ignore_ascii_case("Content-Length") {
            size = Some(value.trim().parse::<usize>().map_err(|_| invalid("Unreadable Content-Length", header))?);
        }
    }
    let Some(size) = size else { return Err(io::Error::new(io::ErrorKind::InvalidData, "No Content-Length in the headers")) };
    // read as it comes: a size may be anything
    let mut content = vec![];
    input.take(size as u64).read_to_end(&mut content)?;
    if content.len() < size {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some(content))
}

/// `text` without the halves of surrogate pairs that stand alone (`\ud800`), which no string of Rust holds.
fn without_lone_surrogates(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let unit = |text: &str| text.strip_prefix("\\u").and_then(|rest| rest.get(..4)).and_then(|hex| u16::from_str_radix(hex, 16).ok());
    let mut rest = text;
    while let Some(index) = rest.find('\\') {
        result.push_str(&rest[..index]);
        rest = &rest[index..];
        let length = match unit(rest) {
            Some(0xD800..=0xDBFF) if rest.get(6..).and_then(unit).is_some_and(|low| (0xDC00..=0xDFFF).contains(&low)) => 12,
            Some(0xD800..=0xDFFF) => {
                result.push_str("\\ufffd");
                rest = &rest[6..];
                continue;
            },
            Some(_) => 6,
            // an escape of one character
            None => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
        };
        result.push_str(&rest[..length]);
        rest = &rest[length..];
    }
    result.push_str(rest);
    result
}

/// The JSON of `content`.
fn json(content: &[u8]) -> Result<serde_json::Value, String> {
    serde_json::from_slice(content).or_else(|e| {
        // text that is not Unicode: the rest of it can be read
        serde_json::from_str(&without_lone_surrogates(&String::from_utf8_lossy(content))).map_err(|_| e.to_string())
    })
}

/// The message that `value` is. `Err` with what is wrong with it.
fn parse(mut value: serde_json::Value) -> Result<Message, String> {
    let Some(message) = value.as_object_mut() else { return Err("not an object".to_string()) };
    if message.get("method").is_some_and(|method| method.is_string()) {
        match message.get("id") {
            None => {},
            // none, as JSON-RPC 1.0 writes it
            Some(id) if id.is_null() => {
                message.remove("id");
            },
            Some(id) if id.is_string() || id.as_i64().is_some_and(|id| i32::try_from(id).is_ok()) => {},
            Some(_) => return Err("a request whose id is no string nor a 32-bit integer".to_string()),
        }
        return serde_json::from_value(value).map_err(|e| e.to_string());
    }
    // the ids of the requests of the server are numbers, whatever the client makes of them
    let id = match message.get("id") {
        Some(serde_json::Value::String(id)) => id.parse::<i32>().ok(),
        Some(id) => id.as_i64().and_then(|id| i32::try_from(id).ok())
            .or_else(|| id.as_f64().filter(|id| id.fract() == 0.0 && id.abs() < f64::from(i32::MAX)).map(|id| id as i32)),
        None => None,
    };
    let Some(id) = id else { return Err("a response to no request of the server".to_string()) };
    message.insert("id".to_string(), id.into());
    // what waits for it is told that it cannot be read
    Ok(serde_json::from_value(value).unwrap_or_else(|e| {
        warn!("Response {id} that cannot be read: {e}");
        Message::Response(Response::new_err(id.into(), ErrorCode::ParseError as i32, e.to_string()))
    }))
}

/// The requests of the server that the client has not answered.
#[derive(Clone, Default)]
struct Pending(Arc<Mutex<BTreeSet<i32>>>);

impl Pending {
    fn sent(&self, message: &Message) {
        if let Message::Request(request) = message && let Some(id) = Self::number(&request.id) {
            self.0.lock().unwrap().insert(id);
        }
    }

    fn received(&self, message: &Message) {
        if let Message::Response(response) = message && let Some(id) = Self::number(&response.id) {
            self.0.lock().unwrap().remove(&id);
        }
    }

    fn number(id: &RequestId) -> Option<i32> {
        id.to_string().parse().ok()
    }

    /// The response that a message of the client that cannot be read may be: what waits for it is told that it cannot be
    /// read. `value` is the JSON when there is one: it counts only when it is an object with `result` or `error` and
    /// without `method`; content that is no JSON always counts. It fails the pending request that the message names
    /// (`id` as an integer or a numeric string, for no JSON the number after `"id"`), else, only if it names no id, the
    /// oldest one. A named id that is not pending fails nothing. No pending request gives `None`.
    fn unreadable(&self, value: Option<&serde_json::Value>, content: &[u8], error: &str) -> Option<Message> {
        let ids: Vec<i32> = match value {
            Some(value) => {
                let message = value.as_object()?;
                if message.get("method").is_some() || !(message.contains_key("result") || message.contains_key("error")) {
                    return None;
                }
                match message.get("id") {
                    Some(serde_json::Value::String(id)) => id.parse().ok(),
                    Some(id) => id.as_i64().and_then(|id| i32::try_from(id).ok()),
                    None => None,
                }.into_iter().collect()
            },
            None => {
                let text = String::from_utf8_lossy(content);
                text.match_indices("\"id\"").filter_map(|(index, key)| {
                    let value = text[index + key.len()..].trim_start().strip_prefix(':')?.trim_start().trim_start_matches('"');
                    value[..value.find(|c: char| !c.is_ascii_digit()).unwrap_or(value.len())].parse().ok()
                }).collect()
            },
        };
        let pending = self.0.lock().unwrap();
        let id = match ids.iter().find(|id| pending.contains(id)) {
            Some(&id) => id,
            None if ids.is_empty() => pending.first().copied()?,
            None => return None,
        };
        warn!("Response {id} that cannot be read: {error}");
        Some(Message::Response(Response::new_err(id.into(), ErrorCode::ParseError as i32, error.to_string())))
    }
}

/// What `unreadable` looks at of `value`: its `id`, and whether it has `method`, `result` and `error`, without their values.
fn outline(value: &serde_json::Value) -> serde_json::Value {
    let Some(message) = value.as_object() else { return serde_json::Value::Null };
    message.iter().filter(|(key, _)| matches!(key.as_str(), "id" | "method" | "result" | "error"))
        .map(|(key, value)| (key.clone(), if key == "id" { value.clone() } else { serde_json::Value::Null })).collect()
}

/// Reads the messages up to `exit`, the end of the input or a stream that is broken (`Err`). A message that cannot be
/// read inside correct framing is logged and skipped, and fails the request of the server that it may answer.
fn read_messages(input: &mut dyn BufRead, sender: &Sender<Message>, pending: &Pending) -> io::Result<()> {
    while let Some(content) = read_content(input)? {
        let read = match json(&content) {
            Ok(value) => {
                let outline = outline(&value);
                // a value that is no message: a response that fails what waits for it, else skipped
                parse(value).or_else(|e| pending.unreadable(Some(&outline), &[], &e).ok_or(e))
            },
            Err(e) => pending.unreadable(None, &content, &e).ok_or(e),
        };
        let message = match read {
            Ok(message) => message,
            Err(e) => {
                let shown: String = String::from_utf8_lossy(&content).chars().take(200).collect();
                error!("Message of the client ignored ({e}): {shown}");
                continue;
            },
        };
        pending.received(&message);
        let is_exit = matches!(&message, Message::Notification(n) if n.method == "exit");
        if sender.send(message).is_err() || is_exit {
            break;
        }
    }
    Ok(())
}

/// The thread that writes to the client.
static WRITER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Waits for the last messages to be written, once the connection is dropped and before the process ends.
pub fn wait_for_writer() {
    if let Some(writer) = WRITER.lock().unwrap().take() {
        // not for a client that does not read
        let limit = Instant::now() + Duration::from_secs(2);
        while !writer.is_finished() && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn connection(mut input: impl BufRead + Send + 'static, mut output: impl Write + Send + 'static) -> Connection {
    let (sender, to_write): (Sender<Message>, Receiver<Message>) = bounded(0);
    let (read, receiver): (Sender<Message>, Receiver<Message>) = bounded(0);
    let pending = Pending::default();
    let written = pending.clone();
    let writer = std::thread::Builder::new().name("LspServerWriter".to_string()).spawn(move || {
        for message in to_write {
            written.sent(&message);
            if let Err(e) = message.write(&mut output) {
                warn!("Cannot write to the client: {e}");
                break;
            }
        }
    }).expect("Unable to start the writer thread");
    *WRITER.lock().unwrap() = Some(writer);
    std::thread::Builder::new().name("LspServerReader".to_string()).spawn(move || {
        if let Err(e) = read_messages(&mut input, &read, &pending) {
            error!("Cannot read from the client: {e}");
        }
    }).expect("Unable to start the reader thread");
    Connection { sender, receiver }
}

pub fn stdio() -> Connection {
    connection(BufReader::new(io::stdin()), io::stdout())
}

pub fn listen(address: &str) -> io::Result<Connection> {
    let (stream, _) = TcpListener::bind(address)?.accept()?;
    Ok(connection(BufReader::new(stream.try_clone()?), stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A response so short that what it holds is cut before its result is an error for the request it answers.
    #[test]
    fn a_response_cut_before_its_result_is_an_error() {
        let response = r#"{"jsonrpc":"2.0","id":7,"result":null}"#;
        let next = r#"{"jsonrpc":"2.0","id":3,"method":"hover"}"#;
        for size in [10, 22, 26] {
            let input = format!("Content-Length: {size}\r\n\r\n{response}Content-Length: {}\r\n\r\n{next}", next.len());
            let (sender, receiver) = crossbeam_channel::unbounded();
            let pending = Pending::default();
            pending.sent(&Message::Request(lsp_server::Request { id: 7.into(), method: "x".to_string(), params: serde_json::Value::Null }));
            let _ = read_messages(&mut input.as_bytes(), &sender, &pending);
            drop(sender);
            let errors = receiver.into_iter().filter(|message| matches!(message, Message::Response(r) if r.id == 7.into() && r.error.is_some())).count();
            assert_eq!(errors, 1, "cut at {size}");
        }
    }

    /// What the client sends while the request 7 of the server waits: the messages it reads, as (id, is an error).
    fn read_while_7_waits(input: &[u8]) -> Vec<(String, bool)> {
        let (sender, receiver) = crossbeam_channel::unbounded();
        let pending = Pending::default();
        pending.sent(&Message::Request(lsp_server::Request { id: 7.into(), method: "x".to_string(), params: serde_json::Value::Null }));
        let _ = read_messages(&mut &input[..], &sender, &pending);
        drop(sender);
        receiver.into_iter().map(|message| match message {
            Message::Response(r) => (r.id.to_string(), r.error.is_some()),
            Message::Request(r) => (format!("request {}", r.id), false),
            Message::Notification(n) => (n.method, false),
        }).collect()
    }

    /// A response behind what is no JSON (a byte order mark, a NUL, the `[` of a batch), or of no size, is an error for
    /// the request that waits for it: the server does not wait forever.
    #[test]
    fn a_response_that_is_no_json_is_an_error() {
        let response = r#"{"jsonrpc":"2.0","id":7,"result":NaN}"#;
        for (name, body) in [("bom", format!("\u{feff}{response}")), ("nul", format!("\0{response}")), ("batch", format!("[{response}]")), ("empty", String::new())] {
            let input = format!("Content-Length: {}\r\n\r\n{body}", body.len());
            assert_eq!(read_while_7_waits(input.as_bytes()), [("7".to_string(), true)], "{name}");
        }
    }

    /// A message with the right size.
    fn framed(text: &str) -> String {
        format!("Content-Length: {}\r\n\r\n{text}", text.len())
    }

    /// What the client gets of a message, in a word.
    fn label(message: Message) -> String {
        match message {
            Message::Request(r) => format!("request {}", r.method),
            Message::Response(r) => format!("response {}{}", r.id, if r.error.is_some() { " error" } else { "" }),
            Message::Notification(n) => format!("notification {}", n.method),
        }
    }

    /// What `read_messages` gives the server, and what it returns, while the requests `waiting` of the server wait.
    fn read_with(input: &str, waiting: &[i32]) -> (Vec<String>, io::Result<()>) {
        let (sender, receiver) = crossbeam_channel::unbounded();
        let pending = Pending::default();
        for id in waiting {
            pending.sent(&Message::Request(lsp_server::Request { id: (*id).into(), method: "x".to_string(), params: serde_json::Value::Null }));
        }
        let result = read_messages(&mut input.as_bytes(), &sender, &pending);
        drop(sender);
        (receiver.into_iter().map(label).collect(), result)
    }

    /// The answers of the client to requests of the server come through by their numbers, in order, out of order, and the one of
    /// a request that nobody waits for (an id from `ORPHAN_FROM` up)
    #[test]
    fn answers_come_through_by_their_numbers() {
        let orphan = crate::threads::ORPHAN_FROM + 1;
        let answer = |id: i64| framed(&format!(r#"{{"jsonrpc":"2.0","id":{id},"result":null}}"#));
        let (found, result) = read_with(&[answer(1), answer(2)].concat(), &[1, 2]);
        assert!(result.is_ok() && found == ["response 1", "response 2"], "{found:?}");
        let (found, result) = read_with(&[answer(2), answer(i64::from(orphan)), answer(1)].concat(), &[1, 2, orphan]);
        assert!(result.is_ok() && found == ["response 2", format!("response {orphan}").as_str(), "response 1"], "{found:?}");
        // a client that writes the number as a string
        let text = framed(&format!(r#"{{"jsonrpc":"2.0","id":"{orphan}","result":null}}"#));
        let (found, _) = read_with(&text, &[orphan]);
        assert_eq!(found, [format!("response {orphan}")]);
    }

    /// The size of a response is longer than it, by exactly the frame after it: that frame is part of the content, which
    /// is no JSON. The request that waits fails, the content is not read again, and the frame after it is read.
    #[test]
    fn an_oversized_length_ending_on_a_frame_boundary_fails_the_response() {
        let response = r#"{"jsonrpc":"2.0","id":7,"result":[1]}"#;
        let second = framed(r#"{"jsonrpc":"2.0","method":"two"}"#);
        let third = framed(r#"{"jsonrpc":"2.0","method":"three"}"#);
        let input = format!("Content-Length: {}\r\n\r\n{response}{second}{third}", response.len() + second.len());
        let (found, result) = read_with(&input, &[7]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(found, ["response 7 error", "notification three"]);
    }

    /// `method` in the `data` of an error is no reason to take the response for a message of the client.
    #[test]
    fn an_error_with_method_in_data_is_a_response() {
        // (i) cut, so that it is no JSON
        let cut = r#"{"jsonrpc":"2.0","id":7,"error":{"code":1,"message":"m","data":{"method":"x"}}"#;
        assert_eq!(read_with(&framed(cut), &[7]).0, ["response 7 error"]);
        // (ii) JSON that is no message (id null): an object with `error` and no `method` fails the oldest pending request
        let null_id = r#"{"jsonrpc":"2.0","id":null,"error":{"code":1,"message":"m","data":{"method":"x"}}}"#;
        assert_eq!(read_with(&framed(null_id), &[7]).0, ["response 7 error"]);
    }

    /// `[]`, `{}` and `1` are JSON that is no response: no request that waits fails, the response that follows is read.
    #[test]
    fn what_is_no_response_fails_nothing() {
        let response = framed(r#"{"jsonrpc":"2.0","id":7,"result":null}"#);
        for junk in ["[]", "{}", "1"] {
            let (found, result) = read_with(&format!("{}{response}", framed(junk)), &[7]);
            assert!(result.is_ok(), "{junk}: {result:?}");
            assert_eq!(found, ["response 7"], "{junk}");
        }
        // the three in a row, then the response
        let (found, _) = read_with(&format!("{}{}{}{response}", framed("[]"), framed("{}"), framed("1")), &[7]);
        assert_eq!(found, ["response 7"]);
    }

    /// An empty line before the first header, and headers other than `Content-Length` with a valid name, are skipped.
    #[test]
    fn an_empty_line_and_other_headers_are_skipped() {
        let first = r#"{"jsonrpc":"2.0","method":"a"}"#;
        let second = r#"{"jsonrpc":"2.0","method":"b"}"#;
        let input = format!(
            "\r\nContent-Type: application/vscode-jsonrpc; charset=utf-8\r\nX-Foo-1: y\r\nContent-Length: {}\r\n\r\n{first}\
             \nx-bar:z\ncontent-length: {}\n\n{second}",
            first.len(), second.len());
        let (found, result) = read_with(&input, &[]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(found, ["notification a", "notification b"]);
        // the same through `read_content`
        let mut bytes = input.as_bytes();
        assert_eq!(read_content(&mut bytes).unwrap().unwrap(), first.as_bytes());
        assert_eq!(read_content(&mut bytes).unwrap().unwrap(), second.as_bytes());
        assert!(read_content(&mut bytes).unwrap().is_none());
    }

    /// A header block that is none (a name with another character, a line without `:`, an unreadable size, no
    /// `Content-Length`) and a size that is shorter than its message (the rest is such a block) end the reader: it
    /// returns `Err`, and the message after it is not delivered. What it read before is.
    #[test]
    fn a_broken_stream_ends_the_reader() {
        let before = framed(r#"{"jsonrpc":"2.0","method":"before"}"#);
        let after = framed(r#"{"jsonrpc":"2.0","method":"after"}"#);
        let body = r#"{"jsonrpc":"2.0","method":"odd/short","params":{}}"#;
        let short = format!("Content-Length: 20\r\n\r\n{body}\r\n");
        let broken = [
            ("a name with a space", format!("Foo Bar: x\r\nContent-Length: {}\r\n\r\n{body}", body.len())),
            ("a line without a colon", format!("garbage\r\nContent-Length: {}\r\n\r\n{body}", body.len())),
            ("an unreadable size", format!("Content-Length: x\r\n\r\n{body}")),
            ("an empty size", format!("Content-Length:\r\n\r\n{body}")),
            ("a negative size", format!("Content-Length: -1\r\n\r\n{body}")),
            ("no Content-Length", "Content-Type: x\r\n\r\n".to_string()),
            ("a message glued to a header", format!("{body}Content-Length: {}\r\n\r\n{body}", body.len())),
            ("a short size, the rest of the message", short),
        ];
        for (name, input) in broken {
            let (found, result) = read_with(&format!("{before}{input}{after}"), &[]);
            assert_eq!(result.expect_err(name).kind(), io::ErrorKind::InvalidData, "{name}");
            assert_eq!(found, ["notification before"], "{name}");
        }
    }

    /// A message of the client that cannot be read, in correct framing: it fails the request it names, else the oldest
    /// one that waits (accepted risk, SPEC condition 2); it names a request that does not wait: nothing fails. The
    /// reader goes on.
    #[test]
    fn an_unreadable_message_of_the_client_fails_the_request_that_waits() {
        let response = framed(r#"{"jsonrpc":"2.0","id":7,"result":null}"#);
        let request = r#"{"jsonrpc":"2.0","id":50,"method":"workspace/symbol","params":{"query":"x"}}"#;
        let notification = r#"{"jsonrpc":"2.0","params":{"textDocument":{"uri":"file:///a.py"}},"method":"textDocument/didClose"}"#;
        let cases = [
            // names 50, which does not wait
            ("request cut after its id", framed(&request[..25]), vec!["response 7"]),
            // names no id
            ("notification cut before its method", framed(&notification[..40]), vec!["response 7 error", "response 7"]),
            ("a response to no request", framed(r#"{"jsonrpc":"2.0","id":"abc","result":null}"#), vec!["response 7 error", "response 7"]),
            ("a response to a request that does not wait", framed(r#"{"jsonrpc":"2.0","id":8,"result":null}"#), vec!["response 8", "response 7"]),
            ("no message", framed("{}"), vec!["response 7"]),
            ("a message with a method", framed(request), vec!["request workspace/symbol", "response 7"]),
        ];
        for (name, frame, expected) in cases {
            let (found, result) = read_with(&format!("{frame}{response}"), &[7]);
            assert!(result.is_ok(), "{name}: {result:?}");
            assert_eq!(found, expected, "{name}");
        }
    }

    #[test]
    fn bad_messages_are_skipped() {
        let mut input = vec![];
        for content in [
            // no id: fails the oldest pending request (7)
            r#"{"jsonrpc":"2.0","id":null,"result":1}"#,
            r#"{"jsonrpc":"2.0","method":"a"}"#,
            // no JSON: the oldest pending request (8)
            "not json",
            r#"{"jsonrpc":"2.0","id":99999999999,"method":"b"}"#,
            r#"{"jsonrpc":"2.0","id":"x","method":"c"}"#,
            r#"[]"#,
            r#"{"jsonrpc":"2.0","id":3,"result":null}"#,
            r#"{"jsonrpc":"2.0","id":4,"error":{"code":"x"}}"#,
            r#"{"jsonrpc":"2.0","id":"5","result":null}"#,
            r#"{"jsonrpc":"2.0","id":6.0,"result":"\ud800 😀 \\ud800"}"#,
            // an id that is no number names none: the oldest pending request (9)
            r#"{"jsonrpc":"2.0","id":"no","result":null}"#,
            r#"{"jsonrpc":"2.0","id":null,"method":"d"}"#,
            // cut, and it names 9, which no longer waits: nothing fails (H2)
            r#"{"jsonrpc":"2.0","method":"cut","params":{"id":9"#,
            // it names 8, which no longer waits: nothing fails (H2)
            r#"{"jsonrpc":"2.0","id":8,"result":NaN}"#,
            // cut, names no id: the oldest pending request (10)
            r#"{"jsonrpc":"2.0","result":[{"a":1"#,
            r#"{"jsonrpc":"2.0","id":9,"result":null}"#,
            // nothing waits any more
            "not json",
            r#"{"jsonrpc":"2.0","method":"exit"}"#,
            r#"{"jsonrpc":"2.0","method":"after"}"#,
        ] {
            input.extend(framed(content).into_bytes());
        }
        let (sender, receiver) = crossbeam_channel::unbounded();
        let pending = Pending::default();
        for id in [7, 8, 9, 10] {
            pending.sent(&Message::Request(lsp_server::Request { id: id.into(), method: "x".to_string(), params: serde_json::Value::Null }));
        }
        read_messages(&mut input.as_slice(), &sender, &pending).unwrap();
        drop(sender);
        let found: Vec<String> = receiver.into_iter().map(label).collect();
        assert_eq!(found, ["response 7 error", "notification a", "response 8 error", "request c", "response 3", "response 4 error", "response 5",
            "response 6", "response 9 error", "notification d", "response 10 error", "response 9", "notification exit"]);
    }

    #[test]
    fn headers() {
        let read = |text: &str| read_content(&mut text.as_bytes());
        let kind = |text: &str| read(text).unwrap_err().kind();
        assert_eq!(read("content-length:2\r\nContent-Type: x\r\n\r\nabc").unwrap().unwrap(), b"ab");
        assert_eq!(read("CONTENT-LENGTH:  3 \r\nX-1: y\r\n\r\nabcd").unwrap().unwrap(), b"abc");
        assert_eq!(read("\r\nContent-Length: 1\n\nabc").unwrap().unwrap(), b"a");
        assert_eq!(read("Content-Length: 0\r\n\r\nabc").unwrap().unwrap(), b"");
        // the end of the input before a message
        assert!(read("").unwrap().is_none());
        assert!(read("\r\n").unwrap().is_none());
        // a broken stream
        assert_eq!(kind("Content-Length: x\r\n\r\n"), io::ErrorKind::InvalidData);
        assert_eq!(kind("Content-Length: 1x\r\n\r\na"), io::ErrorKind::InvalidData);
        assert_eq!(kind("Content-Length:\r\n\r\na"), io::ErrorKind::InvalidData);
        assert_eq!(kind("Content-Type: x\r\n\r\nabc"), io::ErrorKind::InvalidData);
        assert_eq!(kind("garbage\r\nContent-Length: 1\r\n\r\na"), io::ErrorKind::InvalidData);
        assert_eq!(kind("Foo Bar: x\r\nContent-Length: 1\r\n\r\na"), io::ErrorKind::InvalidData);
        assert_eq!(kind(": x\r\nContent-Length: 1\r\n\r\na"), io::ErrorKind::InvalidData);
        assert_eq!(kind("{\"a\":1}Content-Length: 1\r\n\r\na"), io::ErrorKind::InvalidData);
        // the line is in the message, its first 200 characters
        let message = read(&format!("{}\r\n\r\n", "y".repeat(300))).unwrap_err().to_string();
        assert!(message.contains(&"y".repeat(200)) && !message.contains(&"y".repeat(201)), "{message}");
        // a size longer than the input
        assert_eq!(kind("Content-Length: 10\r\n\r\nabc"), io::ErrorKind::UnexpectedEof);
        assert_eq!(kind("Content-Length: 99999999999\r\n\r\nabc"), io::ErrorKind::UnexpectedEof);
    }
}
