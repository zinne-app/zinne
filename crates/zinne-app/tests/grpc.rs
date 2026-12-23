//! gRPC requests in the window: choosing a method, making calls and sending
//! messages by hand.

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;
use zinne_app::actions::{Disconnect, Send, keymap};
use zinne_app::model::{RunnerGlobal, WorkspaceModel};
use zinne_app::request::grpc::GrpcEditor;
use zinne_app::request::{RequestEditor, SubTab};
use zinne_app::response::ResponseDock;
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_core::model::{MessageKind, Method, Request};
use zinne_testserver::TestServer;
use zinne_testserver::grpc::proto_dir;
use zinne_workspace::runs::Runner;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::websocket::WsStatus;
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace};

struct Setup<'a> {
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    dock: Entity<ResponseDock>,
    editor: Entity<RequestEditor>,
    grpc: Entity<GrpcEditor>,
    vcx: &'a mut VisualTestContext,
    dir: TempDir,
    _keep: (TestServer, Arc<Runner>),
}

const SAY: &str = r#"name = "Say"
method = "GRPC"
url = "{{baseUrl}}"

[grpc]
method = "zinne.test.Echo/Say"

[[message]]
type = "json"
content = '{"text": "hello"}'
"#;

const PLAIN: &str = "name = \"Plain\"\nurl = \"{{baseUrl}}/status/200\"\n";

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
    let write = |rel: &str, text: &str| {
        let file = dir.path().join(rel);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    };
    write(
        "collection.toml",
        &format!("version = 1\nname = \"T\"\n[vars]\nbaseUrl = \"{base}\"\n"),
    );
    write("say.toml", SAY);
    write("plain.toml", PLAIN);
    for file in ["zinne/echo.proto", "zinne/word.proto"] {
        let text = fs::read_to_string(proto_dir().join(file)).unwrap();
        write(&format!("protos/{file}"), &text);
    }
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
    let (dock, editor, grpc) = vcx.update(|_, cx| {
        let shell = shell.read(cx);
        let editor = shell.request_editor().clone();
        let grpc = editor.read(cx).grpc().clone();
        (shell.response_dock().clone(), editor, grpc)
    });
    vcx.run_until_parked();
    Setup {
        c,
        model,
        dock,
        editor,
        grpc,
        vcx,
        dir,
        _keep: (server, runner),
    }
}

impl Setup<'_> {
    /// Open a request with its messages shown.
    fn open_tab(&mut self, path: &str) -> TabId {
        let c = self.c;
        let t = self.model.update(self.vcx, |m, cx| {
            let t = m.ws.open_request(c, &RelPath::from(path)).unwrap();
            cx.notify();
            t
        });
        self.editor
            .update(self.vcx, |e, cx| e.select(SubTab::Body, cx));
        self.vcx.run_until_parked();
        t
    }

    fn edit(&mut self, t: TabId, f: impl FnOnce(&mut Request)) {
        self.model.update(self.vcx, |m, cx| {
            m.ws.update_draft(t, f);
            cx.notify();
        });
        self.vcx.run_until_parked();
    }

    fn draft(&mut self, t: TabId) -> Request {
        self.model
            .read_with(self.vcx, |m, _| m.ws.tab(t).unwrap().draft.clone())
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

    fn exists(&mut self, id: impl Into<gpui_kit::ElementId>) -> bool {
        let id = id.into();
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
            assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
            self.vcx.executor().advance_clock(Duration::from_millis(60));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn source_text(&mut self) -> (String, Option<String>) {
        self.grpc.read_with(self.vcx, |g, _| g.status())
    }

    fn about(&mut self) -> Option<String> {
        self.grpc.read_with(self.vcx, |g, _| g.method_text())
    }

    fn choose(&mut self, method: &str) {
        let (grpc, method) = (self.grpc.clone(), format!("zinne.test.Echo/{method}"));
        self.vcx
            .update(|window, cx| grpc.update(cx, |g, cx| g.choose(method, window, cx)));
        self.vcx.run_until_parked();
    }

    fn fetch(&mut self) {
        self.click("grpc-fetch");
        self.wait("services", |s| {
            s.grpc.read_with(s.vcx, |g, _| !g.services().is_empty())
        });
    }

    fn done(&mut self, t: TabId) -> bool {
        self.model.read_with(self.vcx, |m, _| {
            matches!(m.ws.tab(t).unwrap().run, RunState::Done(_))
        })
    }

    fn status(&mut self, t: TabId) -> WsStatus {
        self.model
            .read_with(self.vcx, |m, _| m.ws.tab(t).unwrap().ws.status())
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
}

#[gpui_kit::test]
fn choosing_a_method_and_calling_it(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("say.toml");
    assert_eq!(s.source_text(), ("Services not known yet".into(), None));
    assert_eq!(s.label("grpc-fetch").as_deref(), Some("Fetch Services"));
    assert_eq!(s.about(), None);
    s.fetch();
    let (text, error) = s.source_text();
    assert!(
        text.ends_with("from the server") && error.is_none(),
        "{text}"
    );
    assert_eq!(s.label("grpc-fetch").as_deref(), Some("Refresh Services"));
    assert_eq!(s.about().as_deref(), Some("Unary · Word → Reply"));
    // One message: no list, and no buttons that send by hand.
    assert!(!s.exists("message-add") && !s.exists("message-send"));
    assert!(!s.exists("message-hint"));

    s.click("send");
    s.wait("reply", |s| s.done(t));
    let status = s.label("response-status").unwrap();
    assert!(status.starts_with("0 OK"), "{status}");
    assert!(s.rows().is_empty());

    // What someone wrote stays; an example is replaced.
    s.choose("Repeat");
    assert_eq!(s.draft(t).grpc.method, "zinne.test.Echo/Repeat");
    assert_eq!(s.draft(t).messages[0].content, r#"{"text": "hello"}"#);
    let about = s.about().unwrap();
    assert!(
        about.starts_with("Server streaming") && about.ends_with("→ stream of Reply"),
        "{about}"
    );
    s.edit(t, |r| r.messages.clear());
    s.choose("Say");
    let first = s.draft(t).messages[0].clone();
    assert_eq!(first.kind, MessageKind::Json);
    assert!(first.content.contains("\"text\""), "{}", first.content);
    s.edit(t, |r| r.messages[0].content = "mine".into());
    s.click("grpc-example");
    assert_eq!(s.draft(t).messages[0].content, first.content);

    s.edit(t, |r| r.grpc.method = "zinne.test.Echo/Nope".into());
    assert_eq!(
        s.label("grpc-about").as_deref(),
        Some("The services don't have this method")
    );
    assert!(!s.exists("grpc-example"));

    // The services survive a restart of the editor, and other tabs.
    s.open_tab("plain.toml");
    assert!(!s.exists("grpc"));
    s.open_tab("say.toml");
    assert!(s.exists("grpc") && s.exists("grpc-about"));
}

#[gpui_kit::test]
fn talking_by_hand(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("say.toml");
    s.fetch();
    s.choose("Chat");
    s.click("message-add");
    s.edit(t, |r| r.messages[1].content = r#"{"text": "two"}"#.into());
    assert!(
        s.label("message-hint")
            .unwrap()
            .starts_with("Start the call")
    );
    s.click("send");
    s.wait("call", |s| matches!(s.status(t), WsStatus::Open { .. }));
    assert!(s.exists("disconnect") && !s.exists("message-hint"));
    s.click(("message", 0usize));
    s.click("message-send");
    s.wait("reply", |s| s.rows().len() == 3);
    // The Send command sends the selected one too.
    s.click(("message", 1usize));
    s.vcx.dispatch_action(Send);
    s.wait("reply", |s| s.rows().len() == 5);
    let rows = s.rows();
    assert_eq!(rows[..2], ["Connected", r#"Sent: {"text": "hello"}"#]);
    assert!(
        rows[4].starts_with("Received: ") && rows[4].contains("two"),
        "{rows:?}"
    );

    s.click("message-finish");
    s.wait("end", |s| s.done(t));
    assert_eq!(
        s.rows()[5..],
        ["No more messages to send", "Completed by the server"]
    );
    let status = s.label("response-status").unwrap();
    assert!(status.starts_with("0 OK"), "{status}");
    assert!(s.exists("send"));

    // Disconnected by hand, it is cancelled.
    s.click("send");
    s.wait("call", |s| matches!(s.status(t), WsStatus::Open { .. }));
    s.vcx.dispatch_action(Disconnect);
    s.wait("end", |s| s.done(t));
    let status = s.label("response-status").unwrap();
    assert!(status.starts_with("1 CANCELLED"), "{status}");
}

#[gpui_kit::test]
fn services_from_proto_files(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("say.toml");
    let root = s.dir.path().to_path_buf();
    let add = |s: &mut Setup, folders, path: &str| {
        let (grpc, path) = (s.grpc.clone(), root.join(path));
        s.vcx
            .update(|window, cx| grpc.update(cx, |g, cx| g.add(folders, vec![path], window, cx)));
        s.vcx.run_until_parked();
    };
    add(&mut s, false, "protos/zinne/echo.proto");
    assert_eq!(s.draft(t).grpc.protos, ["protos/zinne/echo.proto"]);
    s.wait("error", |s| s.source_text().1.is_some());
    assert!(s.label("grpc-error").unwrap().contains("zinne/word.proto"));
    assert_eq!(s.label("grpc-fetch").as_deref(), Some("Reload Files"));
    add(&mut s, true, "protos");
    s.wait("services", |s| s.about().is_some());
    assert_eq!(
        s.source_text(),
        ("1 service · from echo.proto".into(), None)
    );
    let folder = s.label(("grpc-path", 1usize));
    assert_eq!(folder.as_deref(), Some("imports: protos"));

    // An edited file is read again on demand.
    let file = root.join("protos/zinne/echo.proto");
    let text = fs::read_to_string(&file)
        .unwrap()
        .replace("rpc Say", "rpc Tell");
    fs::write(&file, text).unwrap();
    s.click("grpc-fetch");
    s.wait("new method", |s| {
        s.about().as_deref() == Some("The services don't have this method")
    });

    s.click(("grpc-path-remove", 1usize));
    assert!(s.draft(t).grpc.import_paths.is_empty());
    let grpc = s.grpc.clone();
    grpc.update(s.vcx, |g, cx| g.use_reflection(cx));
    s.vcx.run_until_parked();
    assert!(s.draft(t).grpc.protos.is_empty() && !s.exists(("grpc-path", 0usize)));
}

#[gpui_kit::test]
fn errors_and_other_methods(cx: &mut TestAppContext) {
    let mut s = open(cx);
    let t = s.open_tab("say.toml");
    s.edit(t, |r| r.messages[0].content = r#"{"text": "fail"}"#.into());
    s.click("send");
    s.wait("error", |s| s.done(t));
    let status = s.label("response-status").unwrap();
    assert!(status.starts_with("5 NOT_FOUND"), "{status}");
    // The call asked the server, so the services are known now.
    s.wait("services", |s| s.about().is_some());

    // Nobody answers at this address.
    s.edit(t, |r| r.url = "grpc://127.0.0.1:1".into());
    s.click("grpc-fetch");
    s.wait("error", |s| s.source_text().1.is_some());
    let e = s.label("grpc-error").unwrap();
    assert!(e.starts_with("Couldn't ask the server: "), "{e}");
    s.edit(t, |r| r.url = "{{nope}}".into());
    assert_eq!(s.source_text().0, "The URL has unresolved variables: nope");

    // Its messages stay out of sight for another method.
    s.edit(t, |r| r.method = Method::Post);
    assert!(!s.exists("grpc") && !s.exists("message-editor"));
}
