//! The messages of the client and to it. Unlike that of `lsp_server`, the reader goes on after a message it cannot
//! understand: one bad message of a client (a response without an id, an id of another type) does not stop the server.

use std::collections::BTreeSet;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender};
use lsp_server::{Connection, ErrorCode, Message, RequestId, Response};
use tracing::{error, warn};

/// The size that a header line gives, also one glued to the rest of a message whose own size was wrong or missing
/// (`...}Content-Length: 52`, `ngth: 52`): the messages after it are read again.
fn content_length(line: &str) -> Option<usize> {
    let name = "content-length:";
    let lower = line.to_ascii_lowercase();
    let start = lower.rfind(name).map(|index| index + name.len())
        // the first bytes of the name were read as those of the message before
        .or_else(|| (1..name.len()).map(|skipped| &name[skipped..]).find_map(|rest| lower.strip_prefix(rest).map(|_| rest.len())))?;
    line[start..].trim().parse().ok()
}

/// The content of the next message, `None` at the end of the input. What is no header is passed over.
fn read_content(input: &mut dyn BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut size = None;
    let mut line = vec![];
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        let header = String::from_utf8_lossy(&line);
        let header = header.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            match size {
                Some(_) => break,
                // a blank line before the headers, or after what is none
                None => continue,
            }
        }
        match content_length(header) {
            Some(length) => size = Some(length),
            None if header.split_once(':').is_none_or(|(name, _)| !name.trim().eq_ignore_ascii_case("Content-Type")) => {
                let shown: String = header.chars().take(200).collect();
                warn!("Not a header, ignored: {shown}");
            },
            None => {},
        }
    }
    // as it comes: a size may be anything
    let size = size.unwrap_or_default();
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

    /// The response that `content`, which is no JSON (a wrong size, `NaN`, too many brackets), may be: what waits for it is
    /// told that it cannot be read. That of the request it names, else of the oldest one.
    fn unreadable(&self, content: &[u8], error: &str) -> Option<Message> {
        let text = String::from_utf8_lossy(content);
        // a request or a notification of the client: a response has no method and no params
        if text.contains("\"method\"") || text.contains("\"params\"") {
            return None;
        }
        // a JSON object, cut anywhere (before its `result` too, or to nothing), behind what is no JSON (a byte order
        // mark, a NUL, the `[` of a batch), or text that names its result
        let start = text.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '\u{feff}' | '\0' | '['));
        if !start.is_empty() && !start.starts_with('{') && !text.contains("\"result\"") && !text.contains("\"error\"") {
            return None;
        }
        let pending = self.0.lock().unwrap();
        // the numbers it gives as ids: one of a request that waits, or none (a message of the client cut after its id)
        let ids: Vec<i32> = text.match_indices("\"id\"").filter_map(|(index, key)| {
            let value = text[index + key.len()..].trim_start().strip_prefix(':')?.trim_start().trim_start_matches('"');
            value[..value.find(|c: char| !c.is_ascii_digit()).unwrap_or(value.len())].parse().ok()
        }).collect();
        let id = match ids.iter().find(|id| pending.contains(id)) {
            Some(&id) => id,
            None if ids.is_empty() => pending.first().copied()?,
            None => return None,
        };
        warn!("Response {id} that cannot be read: {error}");
        Some(Message::Response(Response::new_err(id.into(), ErrorCode::ParseError as i32, error.to_string())))
    }
}

/// The input, after what was read too far and is given back.
struct Rewound<'a> {
    back: Vec<u8>,
    at: usize,
    input: &'a mut dyn BufRead,
}

impl Rewound<'_> {
    fn give_back(&mut self, read: &[u8]) {
        self.back = [read, &self.back[self.at..]].concat();
        self.at = 0;
    }
}

impl Read for Rewound<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.fill_buf()?.read(buf)?;
        self.consume(read);
        Ok(read)
    }
}

impl BufRead for Rewound<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        match self.at < self.back.len() {
            true => Ok(&self.back[self.at..]),
            false => self.input.fill_buf(),
        }
    }

    fn consume(&mut self, amount: usize) {
        match self.at < self.back.len() {
            true => self.at += amount,
            false => self.input.consume(amount),
        }
    }
}

/// Where the JSON value the content starts with ends, when something that is not blank follows it.
fn whole_value(content: &[u8]) -> Option<usize> {
    let mut values = serde_json::Deserializer::from_slice(content).into_iter::<serde::de::IgnoredAny>();
    values.next()?.ok()?;
    let end = values.byte_offset();
    (end < content.len() && !content[end..].iter().all(u8::is_ascii_whitespace)).then_some(end)
}

/// Where the content that cannot be read holds the header of the next message: its size was too long.
fn next_header(content: &[u8]) -> Option<usize> {
    let name = b"content-length:";
    (1..content.len()).find(|&index| content[index..].len() >= name.len() && content[index..index + name.len()].eq_ignore_ascii_case(name))
}

fn read_messages(input: &mut dyn BufRead, sender: &Sender<Message>, pending: &Pending) -> io::Result<()> {
    let mut input = Rewound { back: vec![], at: 0, input };
    while let Some(mut content) = read_content(&mut input)? {
        let read = match json(&content) {
            Ok(value) => parse(value),
            // a size too long: the content holds the start of the next messages, read again
            Err(e) => match whole_value(&content) {
                Some(end) => {
                    input.give_back(&content[end..]);
                    // a value that serde does not read (`1e999`, deeper than it reads): as one that is no JSON; a value
                    // that is no message, as with the right size
                    match json(&content[..end]) {
                        Ok(value) => parse(value),
                        Err(e) => pending.unreadable(&content[..end], &e).ok_or(e),
                    }
                },
                None => {
                    if let Some(index) = next_header(&content) {
                        input.give_back(&content[index..]);
                        content.truncate(index);
                    }
                    pending.unreadable(&content, &e).ok_or(e)
                },
            },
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
