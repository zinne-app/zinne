//! WebSocket requests in the window: connecting, writing and sending
//! messages, and the message log.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use zinne_app::actions::{Cancel, Disconnect, Send, keymap};
use zinne_app::model::{ModelEvent, RunnerGlobal, WorkspaceModel};
use zinne_app::request::{RequestEditor, SubTab};
use zinne_app::response::{DockTab, ResponseDock};
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_core::model::{Body, Message, MessageKind, Method};
use zinne_testserver::TestServer;
use zinne_workspace::runs::Runner;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::websocket::WsStatus;
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace};

struct Setup<'a> {
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    dock: Entity<ResponseDock>,
    editor: Entity<RequestEditor>,
    vcx: &'a mut VisualTestContext,
    _keep: (TempDir, TestServer, Arc<Runner>),
}

const CHAT: &str = r#"name = "Chat"
method = "WS"
url = "{{baseUrl}}/ws/echo"

[[message]]
name = "Hello"
content = "hello"

[[message]]
type = "json"
content = '{"a":   [1, 2]}'
"#;

const SUB: &str = r#"name = "Counts"
method = "POST"
url = "{{baseUrl}}/graphql"

[body]
type = "graphql"
query = "subscription { forever }"
"#;

fn open(cx: &mut TestAppContext) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
        cx.bind_keys(zinne_app::response::body_view::key_bindings());
    });
    let dir = TempDir::new().unwrap();
    let runner = Arc::new(Runner::new().unwrap());
    let server = runner.handle().block_on(zinne_testserver::spawn());
    let base = &server.base_url;
    let write = |rel: &str, text: &str| fs::write(dir.path().join(rel), text).unwrap();
    write(
        "collection.toml",
        &format!("version = 1\nname = \"T\"\n[vars]\nbaseUrl = \"{base}\"\n"),
    );
    write("chat.toml", CHAT);
    write("sub.toml", SUB);
    write(
        "plain.toml",
        "name = \"Plain\"\nurl = \"{{baseUrl}}/status/200\"\n",
    );
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(dir.path()).unwrap();
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let shell_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
    let (dock, editor) = vcx.update(|_, cx| {
        let shell = shell.read(cx);
        (
            shell.response_dock().clone(),
            shell.request_editor().clone(),
        )
    });
    vcx.run_until_parked();
    Setup {
        c,
        model,
        dock,
        editor,
        vcx,
        _keep: (dir, server, runner),
    }
}

impl Setup<'_> {
    fn open_tab(&mut self, path: &str) -> TabId {
        let c = self.c;
        let t = self.model.update(self.vcx, |m, cx| {
            let t = m.ws.open_request(c, &RelPath::from(path)).unwrap();
            cx.notify();
            t
        });
        self.vcx.run_until_parked();
        t
    }

    fn label(&mut self, id: impl Into<gpui_kit::ElementId>) -> Option<String> {
        let id = id.into();
        self.vcx.update(|window, cx| {
            window.render_frame(cx);
            window
                .try_find(id)
                .and_then(|e| e.label().map(str::to_string))
        })
    }

    fn exists(&mut self, id: &'static str) -> bool {
        self.vcx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
    }

    fn click(&mut self, id: impl Into<gpui_kit::ElementId>) {
        let id = id.into();
        self.vcx.update(|window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
        self.vcx.run_until_parked();
    }

    fn wait(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let start = Instant::now();
        loop {
            self.vcx.run_until_parked();
            if done(self) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
            self.vcx.executor().advance_clock(Duration::from_millis(60));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn status(&mut self, t: TabId) -> WsStatus {
        self.model
            .read_with(self.vcx, |m, _| m.ws.tab(t).unwrap().ws.status())
    }

    fn connect(&mut self, t: TabId) {
        self.click("send");
        self.wait("connection", |s| {
            matches!(s.status(t), WsStatus::Open { .. })
        });
    }

    /// The log's rows without their times.
    fn rows(&mut self) -> Vec<String> {
        let rows = self
            .dock
            .read_with(self.vcx, |d, cx| d.messages().read(cx).rows());
        rows.iter()
            .map(|r| {
                let (head, text) = r.split_once(": ").unwrap();
                match head.split_once(' ') {
                    Some((what, _)) => format!("{what}: {text}"),
                    None => text.to_string(),
                }
            })
            .collect()
    }

    fn dock_labels(&mut self) -> Vec<String> {
        self.dock.read_with(self.vcx, |d, cx| d.tab_labels(cx))
    }
}

#[gpui_kit::test]
fn connect_talk_disconnect(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("chat.toml");
    let labels = s.editor.read_with(s.vcx, |e, cx| e.subtab_labels(cx));
    assert_eq!(labels[2], "Messages, 2");
    s.editor.update(s.vcx, |e, cx| e.select(SubTab::Body, cx));
    assert!(s.exists("message-hint"));
    assert_eq!(s.label(("message", 0usize)).as_deref(), Some("Hello"));
    assert_eq!(s.label(("message", 1usize)).as_deref(), Some("Message 2"));
    // Not connected: the button does nothing.
    s.click("message-send");
    assert!(s.rows().is_empty());

    s.connect(t);
    assert!(s.exists("disconnect") && !s.exists("send"));
    assert!(!s.exists("message-hint"));
    assert_eq!(
        s.dock.read_with(s.vcx, |d, cx| d.active(cx)),
        DockTab::Messages
    );
    let status = s.label("response-status").unwrap();
    assert!(status.starts_with("101 Switching Protocols · "), "{status}");
    assert!(status.contains("Connected since"), "{status}");

    s.click("message-send");
    s.wait("echo", |s| s.rows().len() == 3);
    assert_eq!(s.rows(), ["Connected", "Sent: hello", "Received: hello"]);

    // The Send command sends the selected message now.
    s.click(("message", 1usize));
    s.vcx.dispatch_action(Send);
    s.wait("echo", |s| s.rows().len() == 5);
    assert_eq!(s.rows()[4], r#"Received: {"a": [1, 2]}"#);
    assert_eq!(s.dock_labels()[0], "Messages, 4");

    // A click opens a message, formatted; another closes it.
    s.click(("ws-row", 4usize));
    let detail = s
        .dock
        .read_with(s.vcx, |d, cx| d.messages().read(cx).detail().clone());
    s.wait("detail", |s| {
        detail
            .read_with(s.vcx, |v, _| v.line_count())
            .is_some_and(|n| n > 3)
    });
    assert!(s.label("ws-detail-title").unwrap().starts_with("Received"));
    s.click(("ws-row", 4usize));
    assert!(!s.exists("ws-detail-title"));

    s.vcx.dispatch_action(Disconnect);
    s.wait("close", |s| s.status(t) == WsStatus::Closed);
    assert_eq!(s.rows()[5], "Disconnected · 1000 Normal closure");
    // What happened opens too, for a long close reason.
    s.click(("ws-row", 5usize));
    s.wait("detail", |s| {
        detail.read_with(s.vcx, |v, _| v.text().is_some())
    });
    assert_eq!(
        detail.read_with(s.vcx, |v, _| v.text()).as_deref(),
        Some("Disconnected · 1000 Normal closure")
    );
    assert!(s.exists("send"));
    let status = s.label("response-status").unwrap();
    assert!(status.ends_with("· Disconnected"), "{status}");

    s.click("ws-clear");
    assert!(s.exists("ws-empty"));
    assert_eq!(s.dock_labels()[0], "Messages");
}

#[gpui_kit::test]
fn writing_messages(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("plain.toml");
    s.editor.update(s.vcx, |e, cx| e.select(SubTab::Body, cx));
    assert!(!s.exists("message-send"));
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| r.method = Method::WebSocket);
        cx.notify();
    });
    s.vcx.run_until_parked();
    let messages = s.editor.read_with(s.vcx, |e, _| e.messages().clone());
    let draft = |s: &mut Setup| {
        s.model
            .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().draft.messages.clone())
    };
    // Typing makes the first message.
    s.click("message-editor");
    s.vcx.simulate_input("one");
    s.vcx.run_until_parked();
    assert_eq!(draft(&mut s).len(), 1);
    assert_eq!(draft(&mut s)[0].content, "one");

    messages.update(s.vcx, |e, cx| e.choose_kind(MessageKind::Json, cx));
    s.click("message-add");
    s.click("message-editor");
    s.vcx.simulate_input("two");
    s.vcx.run_until_parked();
    let two = Message {
        name: String::new(),
        kind: MessageKind::Json,
        content: "two".into(),
    };
    assert_eq!(draft(&mut s)[1], two);
    assert_eq!(draft(&mut s)[0].content, "one");

    // Selection is kept per tab.
    let other = s.open_tab("chat.toml");
    assert_eq!(messages.read_with(s.vcx, |e, cx| e.text(cx)), "hello");
    s.open_tab("plain.toml");
    assert_eq!(messages.read_with(s.vcx, |e, cx| e.text(cx)), "two");
    let _ = other;

    s.click("message-delete");
    assert_eq!(draft(&mut s).len(), 1);
    assert_eq!(messages.read_with(s.vcx, |e, cx| e.text(cx)), "one");
    s.click("message-delete");
    assert!(draft(&mut s).is_empty());
    assert_eq!(messages.read_with(s.vcx, |e, cx| e.text(cx)), "");
}

#[gpui_kit::test]
fn filter_and_flood(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("chat.toml");
    s.model.update(s.vcx, |m, cx| {
        m.ws.set_draft_url(t, "{{baseUrl}}/ws/flood/12000".into());
        cx.notify();
    });
    s.connect(t);
    s.wait("flood", |s| {
        s.rows().last().is_some_and(|r| r == "Received: 11999")
    });
    // The oldest are gone, and the list is at the newest.
    assert_eq!(s.rows().len(), 10_000);
    assert_eq!(s.rows()[0], "Received: 2000");
    assert!(s.label(("ws-row", 9_999usize)).is_some());
    assert!(s.label(("ws-row", 0usize)).is_none());

    s.click("ws-filter");
    s.vcx.simulate_input("1199");
    s.vcx.run_until_parked();
    // 11199, and 11990 to 11999.
    assert_eq!(s.rows().len(), 11);
    assert_eq!(s.dock_labels()[0], "Messages, 10000");
}

#[gpui_kit::test]
fn a_refused_connection_shows_the_answer(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("chat.toml");
    s.model.update(s.vcx, |m, cx| {
        m.ws.set_draft_url(t, "{{baseUrl}}/status/403".into());
        cx.notify();
    });
    s.click("send");
    s.wait("answer", |s| {
        s.model.read_with(s.vcx, |m, _| {
            matches!(m.ws.tab(t).unwrap().run, RunState::Done(_))
        })
    });
    s.vcx.run_until_parked();
    let labels = s.dock_labels();
    assert_eq!(&labels[..2], ["Messages", "Body"]);
    assert!(s.label("response-status").unwrap().starts_with("403"));
    assert!(s.exists("send"));
    s.dock
        .update(s.vcx, |d, cx| d.select(DockTab::Messages, cx));
    let rows = s
        .dock
        .read_with(s.vcx, |d, cx| d.messages().read(cx).rows());
    assert!(rows[0].ends_with("403 Forbidden"), "{rows:?}");
}

/// A message that can't be sent says why.
#[gpui_kit::test]
fn bad_base64_is_reported(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("chat.toml");
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| {
            r.messages[0].kind = MessageKind::Binary;
            r.messages[0].content = "%%".into();
        });
        cx.notify();
    });
    s.connect(t);
    let said = Rc::new(RefCell::new(Vec::new()));
    let model = s.model.clone();
    s.vcx.update(|_, cx| {
        let said = Rc::clone(&said);
        cx.subscribe(&model, move |_, event: &ModelEvent, _| {
            if let ModelEvent::MessageNotSent { message, .. } = event {
                said.borrow_mut().push(message.clone());
            }
        })
        .detach();
    });
    s.vcx.dispatch_action(Send);
    s.vcx.run_until_parked();
    assert_eq!(said.borrow().len(), 1);
    assert!(said.borrow()[0].contains("Base64"), "{said:?}");
    assert_eq!(s.rows(), ["Connected"]);
}

#[gpui_kit::test]
fn a_graphql_subscription(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("sub.toml");
    s.editor.update(s.vcx, |e, cx| e.select(SubTab::Body, cx));
    // The query editor stays, with a field for the connection params.
    assert!(s.exists("graphql-query") && s.exists("graphql-connection"));
    let auto = s.editor.read_with(s.vcx, |e, cx| e.automatic_rows(cx));
    let names: Vec<_> = auto.iter().map(|h| h.name.as_str()).collect();
    assert!(names.contains(&"Sec-WebSocket-Protocol"), "{names:?}");
    assert!(!names.contains(&"Content-Type"), "{names:?}");

    s.click("graphql-connection");
    s.vcx.simulate_input("[");
    s.vcx.run_until_parked();
    assert!(s.exists("graphql-connection-error"));
    s.vcx.simulate_keystrokes("cmd-a backspace");
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| {
            let Body::GraphQl(g) = &mut r.body else {
                panic!()
            };
            g.connection = r#"{"who": "me"}"#.into();
        });
        cx.notify();
    });
    s.vcx.run_until_parked();

    s.connect(t);
    s.wait("results", |s| s.rows().len() == 5);
    assert_eq!(s.rows()[1], r#"Sent: {"query":"subscription { forever }"}"#);
    assert!(s.rows()[4].contains(r#""count":3"#), "{:?}", s.rows());
    assert!(s.rows()[4].contains(r#""who":"me""#), "{:?}", s.rows());
    assert_eq!(s.dock_labels()[0], "Messages, 4");

    // The Send command starts it over.
    s.vcx.dispatch_action(Send);
    s.wait("results again", |s| s.rows().len() == 11);
    assert_eq!(s.rows()[5], "Disconnected");
    s.click("disconnect");
    s.wait("end", |s| s.status(t) == WsStatus::Closed);

    // As a query it is an ordinary request again.
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| {
            let Body::GraphQl(g) = &mut r.body else {
                panic!()
            };
            g.query = "{ a }".into();
            g.connection.clear();
        });
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(!s.exists("graphql-connection"));
    assert_eq!(s.dock_labels()[0], "Body");
}

#[gpui_kit::test]
fn an_event_stream(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("plain.toml");
    let to = |s: &mut Setup, path: &str| {
        let url = format!("{{{{baseUrl}}}}{path}");
        s.model.update(s.vcx, |m, cx| {
            m.ws.set_draft_url(t, url);
            cx.notify();
        });
        s.vcx.run_until_parked();
    };
    to(&mut s, "/sse/quiet");
    s.connect(t);
    s.wait("events", |s| s.rows().len() == 9);
    assert_eq!(s.rows()[0], "Connected");
    assert_eq!(s.rows()[2], r#"Received: tick: {"n":2}"#);
    // Live: the messages first, the headers there already.
    assert!(s.exists("disconnect") && !s.exists("cancel") && !s.exists("send"));
    let status = s.label("response-status").unwrap();
    assert!(status.starts_with("200 OK · Connected since"), "{status}");
    assert_eq!(s.dock_labels().len(), 3);
    s.click(("ws-row", 2usize));
    let title = s.label("ws-detail-title").unwrap();
    assert!(title.ends_with(" · tick · id 2"), "{title}");

    s.click("disconnect");
    s.wait("end", |s| s.exists("send"));
    assert_eq!(s.rows().last().unwrap(), "Disconnected");
    let labels = s.dock_labels();
    assert!(
        labels[0].starts_with("Messages, ") && labels[1] == "Body",
        "{labels:?}"
    );
    let active = |s: &mut Setup| s.dock.read_with(s.vcx, |d, cx| d.active(cx));
    assert_eq!(active(&mut s), DockTab::Messages);
    let status = s.label("response-status").unwrap();
    assert!(
        status.starts_with("200 OK · ") && !status.contains("onnected"),
        "{status}"
    );
    let body = s.dock.read_with(s.vcx, |d, _| d.body_view().clone());
    s.wait("body", |s| {
        body.read_with(s.vcx, |b, _| b.text().is_some_and(|t| t.contains("id: 2")))
    });

    // Escape, the Cancel command, ends one the same way.
    s.connect(t);
    s.vcx.dispatch_action(Cancel);
    s.wait("end", |s| s.exists("send"));
    let ok = s.model.read_with(
        s.vcx,
        |m, _| matches!(&m.ws.tab(t).unwrap().run, RunState::Done(r) if r.response.is_ok()),
    );
    assert!(ok);

    // Every event of a fast stream lands, in order, before the response.
    let before = s.rows().len();
    to(&mut s, "/sse/burst");
    s.click("send");
    s.wait("all", |s| s.exists("send"));
    let rows = s.rows();
    assert_eq!(rows.len(), before + 5002);
    assert_eq!(rows[rows.len() - 2], r#"Received: tick: {"n":5000}"#);
    assert_eq!(rows[rows.len() - 1], "Completed by the server");

    // An ordinary response is back to its body.
    to(&mut s, "/status/200");
    s.click("send");
    s.wait("response", |s| s.exists("send"));
    assert_eq!(s.dock_labels()[0], "Body");
    assert_eq!(active(&mut s), DockTab::Body);
}

/// A subscription that asks for an event stream goes over HTTP.
#[gpui_kit::test]
fn a_graphql_subscription_over_sse(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("sub.toml");
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| {
            r.headers.push(zinne_core::model::KeyValue {
                name: "Accept".into(),
                value: "text/event-stream".into(),
                enabled: true,
            })
        });
        cx.notify();
    });
    s.vcx.run_until_parked();
    s.click("send");
    s.wait("end", |s| s.rows().len() == 6);
    assert_eq!(s.rows()[3], r#"Received: next: {"data":{"count":3}}"#);
    assert_eq!(s.rows()[4], "Received: complete: ");
    assert_eq!(s.rows()[5], "Completed by the server");
}
