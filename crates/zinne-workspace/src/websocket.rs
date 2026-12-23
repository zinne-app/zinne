//! A tab's live connection: its WebSocket, event stream or streaming gRPC
//! call, the messages that went over it, and sending the draft's messages.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::SystemTime;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zinne_core::model::{Message, MessageKind, Method, Request};
use zinne_core::vars::VarContext;
use zinne_http::{
    HttpError, HttpResponse, Live, LiveEvent, WsClose, WsCommand, WsEvent, WsPayload,
    close_code_name,
};
use zinne_runner::{
    CallKind, GrpcOutbox, MessageError, OpenSocket, RunError, RunResult, message_payload,
    status_text, subscribes,
};

pub use zinne_runner::is_ws_url;

use crate::history::collection_secrets;
use crate::sent_mask::{MASK, SentMask};
use crate::workspace::{TabId, Workspace};

/// A log keeps at most this many entries, dropping the oldest.
pub const MAX_ENTRIES: usize = 10_000;

/// And at most this many bytes of messages, though always the newest one.
pub const MAX_BYTES: usize = 50 << 20;

/// How many events wait for the app before the server is held back.
const EVENT_BUFFER: usize = 256;

/// Whether sending `request` opens a connection that stays: a WebSocket, or
/// a GraphQL subscription over one.
pub fn stays_open(request: &Request) -> bool {
    request.method == Method::WebSocket || subscribes(request)
}

/// The app's end of an open connection. Dropping it closes the connection.
pub struct WsLink {
    commands: mpsc::UnboundedSender<WsCommand>,
    events: mpsc::Receiver<WsEvent>,
    subscription: bool,
}

/// Run `socket` on the current tokio runtime.
pub(crate) fn link(socket: OpenSocket) -> WsLink {
    let subscription = socket.is_subscription();
    let (commands, rx) = mpsc::unbounded_channel();
    let (tx, events) = mpsc::channel(EVENT_BUFFER);
    tokio::spawn(socket.run(rx, tx));
    WsLink {
        commands,
        events,
        subscription,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogKind {
    Connected,
    /// The server answered the handshake with something else: its status.
    Refused(String),
    /// A message as sent, secrets masked, and the variables in it that had no
    /// value.
    Sent {
        payload: WsPayload,
        unresolved: Vec<String>,
    },
    Received(WsPayload),
    /// A server-sent event, its data always text.
    Event {
        /// Empty unless the event names its type.
        name: String,
        id: Option<String>,
        data: WsPayload,
    },
    /// The caller has no more messages for a gRPC call; the server may.
    Finished,
    /// The server ended the GraphQL operation, the event stream or the call.
    Completed,
    Closed(WsClose),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    /// Counts up within a tab, also across a clear.
    pub id: u64,
    pub at: SystemTime,
    pub kind: LogKind,
}

impl LogEntry {
    /// The message, for an entry that is one.
    pub fn payload(&self) -> Option<&WsPayload> {
        match &self.kind {
            LogKind::Sent { payload, .. }
            | LogKind::Received(payload)
            | LogKind::Event { data: payload, .. } => Some(payload),
            _ => None,
        }
    }

    fn size(&self) -> usize {
        self.payload().map_or(0, WsPayload::len)
    }
}

/// What a close reads as, e.g. `Closed by the server · 1001 Going away`.
pub fn close_text(close: &WsClose) -> String {
    let mut text = String::from(if close.by_server {
        "Closed by the server"
    } else {
        "Disconnected"
    });
    if let Some(code) = close.code {
        text.push_str(&format!(" · {code}"));
        if let Some(name) = close_code_name(code) {
            text.push_str(&format!(" {name}"));
        }
    }
    if !close.reason.is_empty() {
        text.push_str(&format!(" · {}", close.reason));
    }
    text
}

/// The newest entries of a tab, oldest first.
#[derive(Debug, Default)]
pub struct MessageLog {
    entries: VecDeque<Arc<LogEntry>>,
    bytes: usize,
    next_id: u64,
}

impl MessageLog {
    fn push(&mut self, kind: LogKind, at: SystemTime) {
        let entry = LogEntry {
            id: self.next_id,
            at,
            kind,
        };
        self.next_id += 1;
        self.bytes += entry.size();
        self.entries.push_back(Arc::new(entry));
        while self.entries.len() > MAX_ENTRIES || (self.bytes > MAX_BYTES && self.entries.len() > 1)
        {
            let oldest = self.entries.pop_front().expect("more than one entry");
            self.bytes -= oldest.size();
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    pub fn entries(&self) -> &VecDeque<Arc<LogEntry>> {
        &self.entries
    }

    /// The entries added since the one numbered `id` was the next.
    pub fn since(&self, id: u64) -> impl Iterator<Item = &Arc<LogEntry>> {
        let from = self.entries.partition_point(|e| e.id < id);
        self.entries.range(from..)
    }

    /// The id the next entry gets.
    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    /// How many entries are messages.
    pub fn messages(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.payload().is_some())
            .count()
    }
}

#[derive(Debug)]
struct Conn {
    /// The run that opened it.
    id: u64,
    commands: mpsc::UnboundedSender<WsCommand>,
    /// Taken by whoever pumps them into the workspace.
    events: Option<mpsc::Receiver<WsEvent>>,
    since: SystemTime,
    closing: bool,
    /// Runs a GraphQL operation; there is nothing else to send.
    subscription: bool,
}

/// The event stream or streaming gRPC call a run may turn out to be.
#[derive(Debug)]
struct Stream {
    run_id: u64,
    stop: CancellationToken,
    /// Takes the messages of a gRPC call whose caller streams.
    outbox: Arc<GrpcOutbox>,
    /// Taken by whoever pumps them into the workspace.
    events: Option<mpsc::Receiver<LiveEvent>>,
    phase: StreamPhase,
}

#[derive(Debug)]
enum StreamPhase {
    /// No response yet, or it is an ordinary one.
    Unknown,
    Open {
        since: SystemTime,
        head: Box<HttpResponse>,
        closing: bool,
    },
    Ended,
}

const NOT_BY_SERVER: WsClose = WsClose {
    code: None,
    reason: String::new(),
    by_server: false,
};

/// Where a tab's connection stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsStatus {
    /// Never opened, or closed; the log's last entry says how.
    Closed,
    Open {
        since: SystemTime,
    },
    Closing,
}

/// A tab's connection. Dropping it closes a WebSocket; an event stream ends
/// with its run.
#[derive(Debug, Default)]
pub struct WsState {
    conn: Option<Conn>,
    /// Of the tab's latest run.
    stream: Option<Stream>,
    pub log: MessageLog,
    /// The index of the draft message the editor shows and Send sends.
    pub selected: usize,
    /// What the draft's gRPC method is, as far as anyone looked it up.
    pub call: Option<CallKind>,
}

impl WsState {
    pub fn status(&self) -> WsStatus {
        let (since, closing) = match (&self.conn, self.stream.as_ref().map(|s| &s.phase)) {
            (Some(c), _) => (c.since, c.closing),
            (None, Some(StreamPhase::Open { since, closing, .. })) => (*since, *closing),
            _ => return WsStatus::Closed,
        };
        if closing {
            WsStatus::Closing
        } else {
            WsStatus::Open { since }
        }
    }

    /// Whether there is a connection, closing or not.
    pub fn is_connected(&self) -> bool {
        self.status() != WsStatus::Closed
    }

    /// The tab's latest run, when it opened an event stream.
    pub fn streamed(&self) -> Option<u64> {
        let stream = self.stream.as_ref()?;
        (!matches!(stream.phase, StreamPhase::Unknown)).then_some(stream.run_id)
    }

    /// The status and headers of the event stream open now.
    pub fn stream_head(&self) -> Option<&HttpResponse> {
        match &self.stream.as_ref()?.phase {
            StreamPhase::Open { head, .. } => Some(head),
            _ => None,
        }
    }

    /// Watch run `run_id` for an event stream or a streaming gRPC call.
    pub(crate) fn watch(&mut self, run_id: u64) -> (Live, Arc<GrpcOutbox>) {
        let (events, rx) = mpsc::channel(EVENT_BUFFER);
        let stop = CancellationToken::new();
        let outbox = Arc::new(GrpcOutbox::default());
        self.stream = Some(Stream {
            run_id,
            stop: stop.clone(),
            outbox: Arc::clone(&outbox),
            events: Some(rx),
            phase: StreamPhase::Unknown,
        });
        (Live { events, stop }, outbox)
    }

    /// Run `run_id` is over; if its stream is still open here, log how that
    /// ended.
    pub(crate) fn stream_landed(
        &mut self,
        run_id: u64,
        result: &RunResult,
        mask: &SentMask,
        at: SystemTime,
    ) {
        let Some(stream) = self.stream.as_mut().filter(|s| s.run_id == run_id) else {
            return;
        };
        if matches!(stream.phase, StreamPhase::Open { .. }) {
            stream.phase = StreamPhase::Ended;
            let sent = result.sent.as_ref();
            let grpc = sent.is_some_and(|s| s.method == Method::Grpc.as_str());
            let kind = match &result.response {
                Ok(r) if grpc => call_ended(r, mask),
                Ok(_) => LogKind::Completed,
                Err(RunError::Http(HttpError::Cancelled)) => LogKind::Closed(NOT_BY_SERVER),
                Err(e) => LogKind::Failed(mask.text(&e.to_string())),
            };
            self.log.push(kind, at);
        }
    }

    /// Whether there is a connection that messages can be sent over.
    pub fn takes_messages(&self) -> bool {
        self.conn.as_ref().is_some_and(|c| !c.subscription) || self.open_call().is_some()
    }

    /// The gRPC call that takes messages now.
    fn open_call(&self) -> Option<&Arc<GrpcOutbox>> {
        let stream = self.stream.as_ref()?;
        let open = matches!(stream.phase, StreamPhase::Open { closing: false, .. });
        Some(&stream.outbox).filter(|o| open && o.is_open())
    }

    /// Whether it is a gRPC call that takes them, which the caller ends with
    /// [`Workspace::ws_finish`].
    pub fn is_calling(&self) -> bool {
        self.open_call().is_some()
    }

    /// Take over what run `run_id` opened, and log how it went.
    pub(crate) fn landed(
        &mut self,
        run_id: u64,
        result: &RunResult,
        mask: &SentMask,
        link: Option<WsLink>,
        at: SystemTime,
    ) {
        if let Some(WsLink {
            commands,
            events,
            subscription,
        }) = link
        {
            self.conn = Some(Conn {
                id: run_id,
                commands,
                events: Some(events),
                since: at,
                closing: false,
                subscription,
            });
            self.log.push(LogKind::Connected, at);
        } else {
            let kind = match &result.response {
                Ok(r) if r.status != 101 => {
                    LogKind::Refused(format!("{} {}", r.status, r.reason).trim_end().into())
                }
                // Cancelled as it opened.
                Ok(_) => return,
                Err(e) => LogKind::Failed(mask.text(&e.to_string())),
            };
            self.log.push(kind, at);
        }
    }
}

/// Why a message wasn't sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("not connected")]
    NotConnected,
    #[error("there is no message to send")]
    NoMessage,
    #[error(transparent)]
    Message(#[from] MessageError),
    /// It isn't the message the gRPC method takes; secrets masked.
    #[error("{0}")]
    Call(String),
}

impl Workspace {
    /// The events of the connection the tab just opened, once: the caller
    /// feeds them to [`Workspace::ws_event`] with the id given here.
    pub fn ws_take_events(&mut self, tab: TabId) -> Option<(u64, mpsc::Receiver<WsEvent>)> {
        let conn = self.tab_mut(tab)?.ws.conn.as_mut()?;
        Some((conn.id, conn.events.take()?))
    }

    /// Log an event of connection `conn`. `false` when the tab is gone or has
    /// moved on to another connection.
    pub fn ws_event(&mut self, tab: TabId, conn: u64, event: WsEvent) -> bool {
        let Some(t) = self.tab_mut(tab) else {
            return false;
        };
        if t.ws.conn.as_ref().is_none_or(|c| c.id != conn) {
            return false;
        }
        let kind = match event {
            WsEvent::Received(payload) => LogKind::Received(payload),
            WsEvent::Sent(payload) => LogKind::Sent {
                payload: match payload {
                    WsPayload::Text(text) => WsPayload::Text(t.sent_mask.text(&text)),
                    other => other,
                },
                unresolved: Vec::new(),
            },
            WsEvent::Completed => LogKind::Completed,
            WsEvent::Closed(close) => {
                t.ws.conn = None;
                LogKind::Closed(close)
            }
            WsEvent::Failed(error) => {
                t.ws.conn = None;
                LogKind::Failed(error)
            }
        };
        t.ws.log.push(kind, SystemTime::now());
        true
    }

    /// The events of the tab's run, once, should it open an event stream: the
    /// caller feeds them to [`Workspace::stream_event`] with the id given
    /// here, and lands the run after the last. The run waits for that.
    pub fn stream_take_events(&mut self, tab: TabId) -> Option<(u64, mpsc::Receiver<LiveEvent>)> {
        let stream = self.tab_mut(tab)?.ws.stream.as_mut()?;
        Some((stream.run_id, stream.events.take()?))
    }

    /// Log an event of run `run_id`. `false` when the tab is gone or has
    /// moved on to another run.
    pub fn stream_event(&mut self, tab: TabId, run_id: u64, event: LiveEvent) -> bool {
        let Some(ws) = self.tab_mut(tab).map(|t| &mut t.ws) else {
            return false;
        };
        let Some(stream) = ws.stream.as_mut().filter(|s| s.run_id == run_id) else {
            return false;
        };
        let at = SystemTime::now();
        let kind = match event {
            LiveEvent::Headers(headers) => {
                if let StreamPhase::Open { head, .. } = &mut stream.phase {
                    head.headers = headers;
                }
                return true;
            }
            LiveEvent::Message(json) => LogKind::Received(WsPayload::Text(json)),
            LiveEvent::Opened(head) => {
                stream.phase = StreamPhase::Open {
                    since: at,
                    head,
                    closing: false,
                };
                LogKind::Connected
            }
            LiveEvent::Event(e) => LogKind::Event {
                name: e.event,
                id: e.id,
                data: WsPayload::Text(e.data),
            },
            LiveEvent::Ended { by_server } => {
                stream.phase = StreamPhase::Ended;
                if by_server {
                    LogKind::Completed
                } else {
                    LogKind::Closed(NOT_BY_SERVER)
                }
            }
        };
        ws.log.push(kind, at);
        true
    }

    /// Send the draft's selected message, its variables filled in from the
    /// environment active now.
    pub fn ws_send(&mut self, tab: TabId) -> Result<(), SendError> {
        let t = self.tab(tab).ok_or(SendError::NotConnected)?;
        let socket = t.ws.conn.as_ref();
        let socket = socket.filter(|c| !c.closing && !c.subscription);
        let socket = socket.map(|c| c.commands.clone());
        let call = t.ws.open_call().cloned();
        if socket.is_none() && call.is_none() {
            return Err(SendError::NotConnected);
        }
        let message = t.draft.messages.get(t.ws.selected);
        let message = message.ok_or(SendError::NoMessage)?;
        let open = self
            .collection(t.collection)
            .ok_or(SendError::NotConnected)?;
        let env = open.active_env.as_deref();
        let vars = VarContext::new(&open.collection, env, &open.runtime);
        // The message goes through this once; the log must show what was
        // sent, and `{{$guid}}` differs each time.
        let (payload, unresolved) = match &call {
            // JSON, whatever its kind.
            Some(_) => {
                let done = vars.interpolate(&message.content);
                (WsPayload::Text(done.text), done.unresolved)
            }
            None => message_payload(message, &vars)?,
        };
        let only = Request {
            messages: vec![message.clone()],
            ..Request::default()
        };
        let mask = SentMask::compute(
            &open.collection,
            &t.effective_location(),
            &only,
            env,
            &open.runtime,
            None,
        );
        // The mask of the call itself comes with its end.
        let mask = match &call {
            Some(_) => mask.with_values(&collection_secrets(&open.collection, env, &open.runtime)),
            None => mask,
        };
        let shown = masked(&payload, message, &vars, &mask, &t.sent_mask);
        let sent = match (&call, &payload) {
            (Some(call), WsPayload::Text(json)) => call
                .send(json)
                .map_err(|e| SendError::Call(mask.text(&e.to_string())))?,
            _ => socket.is_some_and(|s| s.send(WsCommand::Send(payload)).is_ok()),
        };
        if !sent {
            // It just ended; its last event is on the way.
            return Err(SendError::NotConnected);
        }
        let kind = LogKind::Sent {
            payload: shown,
            unresolved,
        };
        let t = self.tab_mut(tab).expect("checked above");
        t.ws.log.push(kind, SystemTime::now());
        Ok(())
    }

    /// Tell the server of the tab's gRPC call that there are no more messages.
    /// The call goes on until the server ends it.
    pub fn ws_finish(&mut self, tab: TabId) {
        if let Some(t) = self.tab_mut(tab)
            && t.ws.open_call().is_some_and(|call| call.finish())
        {
            t.ws.log.push(LogKind::Finished, SystemTime::now());
        }
    }

    pub fn ws_clear_log(&mut self, tab: TabId) {
        if let Some(t) = self.tab_mut(tab) {
            t.ws.log.clear();
        }
    }

    /// Note what the draft's gRPC method is.
    pub fn ws_set_call(&mut self, tab: TabId, call: Option<CallKind>) {
        if let Some(t) = self.tab_mut(tab) {
            t.ws.call = call;
        }
    }

    pub fn ws_select(&mut self, tab: TabId, message: usize) {
        if let Some(t) = self.tab_mut(tab) {
            t.ws.selected = message;
        }
    }

    /// Say goodbye to the server; the connection is gone once it answers, or
    /// after a moment. An event stream just ends, and its run goes on with
    /// what arrived.
    pub fn ws_disconnect(&mut self, tab: TabId) {
        let Some(ws) = self.tab_mut(tab).map(|t| &mut t.ws) else {
            return;
        };
        if let Some(conn) = &mut ws.conn {
            conn.closing = true;
            let _ = conn.commands.send(WsCommand::Close);
        } else if let Some(stream) = &mut ws.stream
            && let StreamPhase::Open { closing, .. } = &mut stream.phase
        {
            *closing = true;
            stream.stop.cancel();
        }
    }

    /// Let go of the tab's connection, which closes it.
    pub(crate) fn ws_drop(&mut self, tab: TabId) {
        if let Some(t) = self.tab_mut(tab)
            && t.ws.is_connected()
        {
            t.ws.conn = None;
            t.ws.stream = None;
            t.ws.log
                .push(LogKind::Closed(NOT_BY_SERVER), SystemTime::now());
        }
    }
}

/// `payload` for the log: secrets masked in text; a binary message with a
/// secret in it is hidden whole, because the secret is there decoded.
fn masked(
    payload: &WsPayload,
    message: &Message,
    vars: &VarContext,
    own: &SentMask,
    handshake: &SentMask,
) -> WsPayload {
    let mask = |text: &str| handshake.text(&own.text(text));
    match payload {
        WsPayload::Text(text) => WsPayload::Text(mask(text)),
        WsPayload::Binary(bytes) => {
            debug_assert_eq!(message.kind, MessageKind::Binary);
            let written = vars.interpolate(&message.content).text;
            let decoded = String::from_utf8_lossy(bytes);
            if mask(&written) == written && mask(&decoded) == decoded {
                WsPayload::Binary(bytes.clone())
            } else {
                WsPayload::Text(MASK.into())
            }
        }
    }
}

/// How a gRPC call that streamed ended, going by its response.
fn call_ended(response: &HttpResponse, mask: &SentMask) -> LogKind {
    let status = response.status;
    if status == 0 {
        return LogKind::Completed;
    }
    // Not gRPC at all.
    if status >= 100 {
        let status = format!("{status} {}", response.reason);
        return LogKind::Failed(format!("the server didn't answer in gRPC: {status}"));
    }
    let message = response
        .headers
        .iter()
        .find(|(name, _)| name == "grpc-message")
        .map_or("", |(_, message)| message);
    LogKind::Failed(mask.text(&status_text(status, message)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> LogKind {
        LogKind::Received(WsPayload::Text(s.into()))
    }

    #[test]
    fn the_log_keeps_the_newest() {
        let mut log = MessageLog::default();
        for i in 0..MAX_ENTRIES + 5 {
            log.push(text(&i.to_string()), SystemTime::UNIX_EPOCH);
        }
        assert_eq!(log.entries().len(), MAX_ENTRIES);
        assert_eq!(log.entries()[0].id, 5);
        assert_eq!(log.since(log.next_id() - 2).count(), 2);
        assert_eq!(log.since(0).count(), MAX_ENTRIES);

        let big = "x".repeat(MAX_BYTES);
        log.push(text(&big), SystemTime::UNIX_EPOCH);
        assert_eq!(log.entries().len(), 1);
        log.push(text("y"), SystemTime::UNIX_EPOCH);
        assert_eq!((log.entries().len(), log.bytes), (1, 1));
        log.clear();
        assert_eq!((log.entries().len(), log.bytes), (0, 0));
        assert!(log.next_id() > MAX_ENTRIES as u64);
    }

    #[test]
    fn close_texts() {
        let close = |code, reason: &str, by_server| {
            close_text(&WsClose {
                code,
                reason: reason.into(),
                by_server,
            })
        };
        assert_eq!(
            close(Some(1000), "", false),
            "Disconnected · 1000 Normal closure"
        );
        assert_eq!(
            close(Some(4001), "bye", true),
            "Closed by the server · 4001 · bye"
        );
        assert_eq!(close(None, "", true), "Closed by the server");
    }

    #[test]
    fn ws_urls() {
        assert!(is_ws_url("ws://h") && is_ws_url("WSS://h") && is_ws_url(" ws://"));
        assert!(!is_ws_url("http://h?u=ws://x") && !is_ws_url("ws:/") && !is_ws_url("{{u}}"));
    }
}
