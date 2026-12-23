//! Server-sent events: reading a `text/event-stream` body as it arrives.

use reqwest::Response;
use reqwest::header::CONTENT_TYPE;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::engine::map_body_error;
use crate::{HttpError, HttpResponse};

/// The largest event taken; a larger one ends the connection.
const MAX_EVENT: usize = 64 << 20;

/// How much of a stream is kept as the response's body: its start.
pub const MAX_STREAM_BODY: usize = 50 << 20;

/// An event, by the rules of the HTML standard.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SseEvent {
    /// Empty unless the event names its type.
    pub event: String,
    pub data: String,
    /// The `id` sent with this very event.
    pub id: Option<String>,
}

/// What [`crate::HttpEngine::send_live`] and a gRPC call tell while they
/// run.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveEvent {
    /// The response is an event stream: its status and headers, with an
    /// empty body. Or a gRPC call that streams has begun: status 0, and
    /// nothing else yet.
    Opened(Box<HttpResponse>),
    Event(SseEvent),
    /// The headers of a gRPC call, which opens before the server answers.
    Headers(Vec<(String, String)>),
    /// A gRPC message, as JSON.
    Message(String),
    /// The stream is over, without an error. `by_server` is false when
    /// [`Live::stop`] ended it.
    Ended {
        by_server: bool,
    },
}

/// Follows an event stream or a gRPC call while it is read.
pub struct Live {
    /// The stream is held back while this is full, and read on without
    /// telling once the receiver is gone.
    pub events: mpsc::Sender<LiveEvent>,
    /// Ends the stream early, keeping what arrived as the response.
    pub stop: CancellationToken,
}

/// Whether `resp` is an event stream to follow, not an error.
pub(crate) fn is_event_stream(resp: &Response) -> bool {
    resp.status().is_success()
        && resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"))
}

/// Read the stream to its end, or until it is stopped.
pub(crate) async fn read_stream(mut resp: Response, live: &Live) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    let read = async {
        let mut parser = Parser::default();
        let mut events = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| map_body_error(&e))? {
            let room = MAX_STREAM_BODY - body.len();
            body.extend_from_slice(&chunk[..chunk.len().min(room)]);
            parser.feed(&chunk, &mut events);
            if parser.pending() > MAX_EVENT {
                return Err(HttpError::Io("an event is over 64 MB".into()));
            }
            for event in events.drain(..) {
                let _ = live.events.send(LiveEvent::Event(event)).await;
            }
        }
        Ok(())
    };
    let by_server = tokio::select! {
        () = live.stop.cancelled() => false,
        done = read => {
            done?;
            true
        }
    };
    let _ = live.events.send(LiveEvent::Ended { by_server }).await;
    Ok(body)
}

/// Splits a stream into events, whatever chunks it comes in.
#[derive(Default)]
struct Parser {
    /// The bytes of a line not ended yet.
    line: Vec<u8>,
    /// A line just ended in CR: an LF now belongs to that end.
    after_cr: bool,
    /// The first line, which may start with a byte order mark, has passed.
    begun: bool,
    event: SseEvent,
    has_data: bool,
}

impl Parser {
    fn feed(&mut self, mut bytes: &[u8], out: &mut Vec<SseEvent>) {
        while let Some(&first) = bytes.first() {
            if std::mem::take(&mut self.after_cr) && first == b'\n' {
                bytes = &bytes[1..];
                continue;
            }
            let Some(end) = bytes.iter().position(|b| matches!(b, b'\n' | b'\r')) else {
                self.line.extend_from_slice(bytes);
                return;
            };
            self.line.extend_from_slice(&bytes[..end]);
            self.after_cr = bytes[end] == b'\r';
            bytes = &bytes[end + 1..];
            let line = std::mem::take(&mut self.line);
            out.extend(self.end_line(&line));
        }
    }

    /// How many bytes of an unfinished event are held.
    fn pending(&self) -> usize {
        self.line.len() + self.event.data.len()
    }

    fn end_line(&mut self, line: &[u8]) -> Option<SseEvent> {
        let line = String::from_utf8_lossy(line);
        let mut line = &*line;
        if !std::mem::replace(&mut self.begun, true) {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        if line.is_empty() {
            let mut event = std::mem::take(&mut self.event);
            // One without data is none, whatever else it has.
            return std::mem::take(&mut self.has_data).then(|| {
                event.data.pop();
                event
            });
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => {
                self.has_data = true;
                self.event.data.push_str(value);
                self.event.data.push('\n');
            }
            "event" => self.event.event = value.into(),
            "id" if !value.contains('\0') => self.event.id = Some(value.into()),
            // A comment, `retry`, or something unknown.
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(event: &str, data: &str, id: Option<&str>) -> SseEvent {
        SseEvent {
            event: event.into(),
            data: data.into(),
            id: id.map(Into::into),
        }
    }

    #[test]
    fn events_in_any_chunks() {
        let text = "\u{feff}: hello\n\ndata: one\n\nevent: add\nid: 7\ndata:two\ndata:  lines\n\n\
                    event: nothing\n\nretry: 5\r\ndata\r\n\r\ndata: é\r\rid: a\0b\nother: x\ndata: {\"a\": 1}\n\n\
                    data: cut off";
        let want = [
            event("", "one", None),
            event("add", "two\n lines", Some("7")),
            event("", "", None),
            event("", "é", None),
            event("", "{\"a\": 1}", None),
        ];
        for size in 1..=text.len() {
            let mut parser = Parser::default();
            let mut got = Vec::new();
            for chunk in text.as_bytes().chunks(size) {
                parser.feed(chunk, &mut got);
            }
            assert_eq!(got, want, "chunks of {size}");
        }
    }
}
