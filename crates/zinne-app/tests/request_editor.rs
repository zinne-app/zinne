use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, Focusable as _, KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext,
    VisualTestContext,
};
use serde_json::json;
use tempfile::TempDir;
use zinne_app::actions::{default_key, keymap};
use zinne_app::model::{ModelEvent, RunnerGlobal, WorkspaceModel};
use zinne_app::request::asserts::parse_assert_value;
use zinne_app::request::auth::{AuthEditor, token_status_text};
use zinne_app::request::body::collection_relative;
use zinne_app::request::graphql_schema::SchemaBar;
use zinne_app::request::{RequestEditor, SubTab};
use zinne_app::shell::Shell;
use zinne_app::theme::load_themes;
use zinne_core::collection::RelPath;
use zinne_core::model::{
    Assert, AssertOp, Auth, AwsSigV4, Body, GraphQl, KeyValue, OAuth2Grant, Part, PartValue,
    Request, Scripts,
};
use zinne_runner::TokenStatus;
use zinne_workspace::commands::{COMMANDS, CommandId};
use zinne_workspace::runs::Runner;
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::settings::Settings;
use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace};

fn p(s: &str) -> RelPath {
    RelPath::from(s)
}

fn kv(name: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        name: name.into(),
        value: value.into(),
        enabled,
    }
}

struct Setup<'a> {
    dir: TempDir,
    c: CollectionId,
    model: Entity<WorkspaceModel>,
    editor: Entity<RequestEditor>,
    shell: Entity<Shell>,
    vcx: &'a mut VisualTestContext,
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn rewrite(root: &Path, rel: &str, from: &str, to: &str) {
    let file = p(rel).to_path(root);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{rel} has no `{from}`");
    fs::write(&file, text.replace(from, to)).unwrap();
}

/// A window showing the shell over a copy of the `sample-api` fixture, after
/// `prepare` has edited the copy.
fn open(cx: &mut TestAppContext, prepare: impl FnOnce(&Path)) -> Setup<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_themes(cx);
        cx.bind_keys(keymap());
    });
    let dir = TempDir::new().unwrap();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zinne-core/tests/fixtures/sample-api");
    copy_dir(&fixture, dir.path());
    prepare(dir.path());
    let mut ws = Workspace::new(Settings::default());
    let c = ws.open_collection(dir.path()).unwrap();
    let model = cx.new(|_| WorkspaceModel::new(ws, None));
    let shell_model = model.clone();
    let (root, vcx) = cx.add_window_view(move |window, cx| {
        let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
        Root::new(shell, window, cx)
    });
    let shell = vcx.update(|_, cx| root.read(cx).view().clone().downcast::<Shell>().unwrap());
    let editor = vcx.update(|_, cx| shell.read(cx).request_editor().clone());
    vcx.run_until_parked();
    Setup {
        dir,
        c,
        model,
        editor,
        shell,
        vcx,
    }
}

fn open_tab(s: &mut Setup, path: &str) -> TabId {
    let c = s.c;
    let t = s.model.update(s.vcx, |m, cx| {
        let t = m.ws.open_request(c, &p(path)).unwrap();
        cx.notify();
        t
    });
    s.vcx.run_until_parked();
    t
}

fn draft(s: &mut Setup, t: TabId) -> Request {
    s.model
        .read_with(s.vcx, |m, _| m.ws.tab(t).unwrap().draft.clone())
}

fn select(s: &mut Setup, tab: SubTab) {
    s.editor.update(s.vcx, |e, cx| e.select(tab, cx));
    s.vcx.run_until_parked();
}

fn subtabs(s: &mut Setup) -> Vec<String> {
    s.vcx.update(|_, cx| s.editor.read(cx).subtab_labels(cx))
}

fn input(s: &mut Setup, text: &str) {
    s.vcx.simulate_input(text);
    s.vcx.run_until_parked();
}

fn click(s: &mut Setup, scope: &'static str, id: (&'static str, usize)) {
    s.vcx
        .update(|window, cx| window.within(scope).click(id, cx));
    s.vcx.run_until_parked();
}

fn label(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) -> Option<String> {
    let id = id.into();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find(id)
            .and_then(|e| e.label().map(str::to_string))
    })
}

/// Save the tab through the model's queue and return the file's text.
fn save(s: &mut Setup, t: TabId, rel: &str) -> String {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let _sub = s.vcx.update(|_, cx| {
        cx.subscribe(&s.model, move |_, event: &ModelEvent, _| {
            if let ModelEvent::SaveFinished { result, .. } = event {
                sink.borrow_mut()
                    .push(result.as_ref().map_err(|e| e.to_string()).cloned());
            }
        })
    });
    s.model.update(s.vcx, |m, cx| m.queue_save(t, cx));
    s.vcx.run_until_parked();
    assert_eq!(*events.borrow(), [Ok(())]);
    fs::read_to_string(p(rel).to_path(s.dir.path())).unwrap()
}

#[gpui_kit::test]
fn kv_table_blank_row_appends(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "users/list.toml");
    let params = s.vcx.update(|_, cx| s.editor.read(cx).params().clone());
    // `page`, then the blank row.
    assert_eq!(params.read_with(s.vcx, |p, _| p.row_count()), 2);
    assert_eq!(subtabs(&mut s)[0], "Params, 1");

    s.vcx
        .update(|window, cx| params.update(cx, |e, cx| e.focus_name(1, window, cx)));
    input(&mut s, "limit");
    assert_eq!(params.read_with(s.vcx, |p, _| p.row_count()), 3);
    assert_eq!(
        draft(&mut s, t).params,
        [kv("page", "1", true), kv("limit", "", true)]
    );

    // Typing on in the same row keeps the one blank row at the end.
    s.vcx
        .update(|window, cx| params.update(cx, |e, cx| e.focus_value(1, window, cx)));
    input(&mut s, "10");
    assert_eq!(params.read_with(s.vcx, |p, _| p.row_count()), 3);
    assert_eq!(
        draft(&mut s, t).params,
        [kv("page", "1", true), kv("limit", "10", true)]
    );
    assert_eq!(subtabs(&mut s)[0], "Params, 2");

    // The delete button removes its row.
    click(&mut s, "params-table", ("kv-delete", 0));
    assert_eq!(draft(&mut s, t).params, [kv("limit", "10", true)]);
    assert_eq!(params.read_with(s.vcx, |p, _| p.row_count()), 2);

    // Another tab shows its own params; coming back shows this draft's.
    open_tab(&mut s, "users/get-by-id.toml");
    assert_eq!(params.read_with(s.vcx, |p, _| p.row_count()), 1);
    assert_eq!(subtabs(&mut s)[0], "Params");
    assert_eq!(subtabs(&mut s)[4], "Scripts");
    select(&mut s, SubTab::Script);
    assert_eq!(
        label(&mut s, "scripts-pre-header").as_deref(),
        Some("Pre-request Script")
    );
    assert_eq!(
        label(&mut s, "scripts-post-header").as_deref(),
        Some("Post-response Script")
    );
    select(&mut s, SubTab::Asserts);
    assert_eq!(label(&mut s, "asserts-header").as_deref(), Some("Asserts"));
    assert_eq!(
        label(&mut s, "captures-header").as_deref(),
        Some("Captures")
    );
    s.model.update(s.vcx, |m, cx| {
        m.ws.activate_tab(t);
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert_eq!(
        params.read_with(s.vcx, |p, _| p.entries().to_vec()),
        [kv("limit", "10", true)]
    );
    assert_eq!(params.read_with(s.vcx, |p, _| p.row_count()), 2);
}

#[gpui_kit::test]
fn toggling_enabled_moves_to_disabled_table_on_save(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "users/list.toml");
    select(&mut s, SubTab::Headers);
    let headers = s.vcx.update(|_, cx| s.editor.read(cx).headers().clone());
    s.vcx
        .update(|window, cx| headers.update(cx, |e, cx| e.focus_name(0, window, cx)));
    input(&mut s, "X-Debug");
    s.vcx
        .update(|window, cx| headers.update(cx, |e, cx| e.focus_value(0, window, cx)));
    input(&mut s, "1");
    assert_eq!(draft(&mut s, t).headers, [kv("X-Debug", "1", true)]);
    assert_eq!(subtabs(&mut s)[1], "Headers, 1");

    click(&mut s, "headers-table", ("kv-enabled", 0));
    assert_eq!(draft(&mut s, t).headers, [kv("X-Debug", "1", false)]);
    assert_eq!(subtabs(&mut s)[1], "Headers");

    let file = save(&mut s, t, "users/list.toml");
    assert!(
        file.contains("[headers_disabled]\nX-Debug = \"1\""),
        "{file}"
    );
    assert!(!file.contains("[headers]"), "{file}");
}

#[gpui_kit::test]
fn delete_button_has_tooltip(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    open_tab(&mut s, "users/list.toml");
    select(&mut s, SubTab::Params);
    let name = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .within("params-table")
            .within(("kv-delete", 0usize))
            .find("button")
            .label()
            .map(str::to_string)
    });
    assert_eq!(name.as_deref(), Some("Remove Row"));
}

#[gpui_kit::test]
fn no_body_says_no_body(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    open_tab(&mut s, "auth/me.toml");
    select(&mut s, SubTab::Body);
    assert_eq!(label(&mut s, "body-none").as_deref(), Some("No body"));
}

#[gpui_kit::test]
fn body_type_switch_to_form_then_save(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "auth/login.toml");
    select(&mut s, SubTab::Body);
    let body = s.vcx.update(|_, cx| s.editor.read(cx).body().clone());
    assert_eq!(
        body.read_with(s.vcx, |b, cx| b.kind_name(cx)).as_deref(),
        Some("json")
    );
    assert!(
        body.read_with(s.vcx, |b, cx| b.text(cx))
            .contains("{{email}}")
    );

    // Switching keeps nothing of the JSON.
    body.update_in(s.vcx, |b, window, cx| b.choose_kind("text", window, cx));
    s.vcx.run_until_parked();
    assert_eq!(draft(&mut s, t).body, Body::Text(String::new()));
    assert_eq!(body.read_with(s.vcx, |b, cx| b.text(cx)), "");

    body.update_in(s.vcx, |b, window, cx| {
        b.choose_kind("form-urlencoded", window, cx)
    });
    s.vcx.run_until_parked();
    assert_eq!(draft(&mut s, t).body, Body::FormUrlEncoded(Vec::new()));
    let form = body.read_with(s.vcx, |b, _| b.form().clone());
    s.vcx
        .update(|window, cx| form.update(cx, |e, cx| e.focus_name(0, window, cx)));
    input(&mut s, "a");
    s.vcx
        .update(|window, cx| form.update(cx, |e, cx| e.focus_value(0, window, cx)));
    input(&mut s, "1");
    assert_eq!(
        draft(&mut s, t).body,
        Body::FormUrlEncoded(vec![kv("a", "1", true)])
    );

    let file = save(&mut s, t, "auth/login.toml");
    assert!(file.contains("type = \"form-urlencoded\""), "{file}");
    assert!(file.contains("a = \"1\""), "{file}");
    assert!(!file.contains("content"), "{file}");
}

#[gpui_kit::test]
fn assert_value_json_or_string(cx: &mut TestAppContext) {
    assert_eq!(parse_assert_value("200"), Some(json!(200)));
    assert_eq!(parse_assert_value("abc"), Some(json!("abc")));
    assert_eq!(parse_assert_value("\"200\""), Some(json!("200")));
    assert_eq!(parse_assert_value(""), None);

    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "users/list.toml");
    select(&mut s, SubTab::Asserts);
    let asserts = s.vcx.update(|_, cx| s.editor.read(cx).asserts().clone());
    for (row, expr, value) in [(0, "res.status", "200"), (1, "res.body.name", "abc")] {
        s.vcx
            .update(|window, cx| asserts.update(cx, |e, cx| e.focus_expr(row, window, cx)));
        input(&mut s, expr);
        s.vcx
            .update(|window, cx| asserts.update(cx, |e, cx| e.focus_value(row, window, cx)));
        input(&mut s, value);
    }
    let assert = |expr: &str, op: AssertOp, value| Assert {
        expr: expr.into(),
        op,
        value,
        enabled: true,
    };
    assert_eq!(
        draft(&mut s, t).asserts,
        [
            assert("res.status", AssertOp::Eq, Some(json!(200))),
            assert("res.body.name", AssertOp::Eq, Some(json!("abc"))),
        ]
    );
    assert_eq!(asserts.read_with(s.vcx, |a, _| a.row_count()), 3);
    assert_eq!(subtabs(&mut s)[5], "Asserts, 2");

    // `exists` takes no value, and hides the field.
    assert!(label(&mut s, ("assert-value", 1usize)).is_some());
    asserts.update_in(s.vcx, |a, window, cx| {
        a.choose_op(1, AssertOp::Exists, window, cx)
    });
    s.vcx.run_until_parked();
    assert_eq!(
        draft(&mut s, t).asserts[1],
        assert("res.body.name", AssertOp::Exists, None)
    );
    assert!(label(&mut s, ("assert-value", 1usize)).is_none());
    assert!(label(&mut s, ("assert-value", 0usize)).is_some());
}

fn auto_rows(s: &mut Setup) -> Vec<(String, String, String, bool)> {
    s.vcx.update(|_, cx| {
        s.editor
            .read(cx)
            .automatic_rows(cx)
            .into_iter()
            .map(|h| (h.name, h.value, h.source.label(), h.overridden))
            .collect()
    })
}

fn row(name: &str, value: &str, from: &str, overridden: bool) -> (String, String, String, bool) {
    (name.into(), value.into(), from.into(), overridden)
}

#[gpui_kit::test]
fn automatic_headers_listed_read_only(cx: &mut TestAppContext) {
    let mut s = open(cx, |root| {
        let folder = p("auth/_folder.toml").to_path(root);
        let text = fs::read_to_string(&folder).unwrap();
        fs::write(&folder, format!("{text}\n[headers]\nX-Team = \"core\"\n")).unwrap();
    });
    let t = open_tab(&mut s, "auth/refresh.toml");
    select(&mut s, SubTab::Headers);
    let ua = zinne_http::DEFAULT_USER_AGENT;
    assert_eq!(
        auto_rows(&mut s),
        [
            row(
                "Accept",
                "application/json",
                "Inherited from collection",
                false
            ),
            row("X-Team", "core", "Inherited from auth", false),
            row("User-Agent", ua, "Zinne default", false),
        ]
    );
    assert_eq!(
        label(&mut s, "auto-headers-heading").as_deref(),
        Some("Sent automatically")
    );
    assert_eq!(
        label(&mut s, ("auto-header", 1usize)).as_deref(),
        Some("X-Team: core (Inherited from auth)")
    );
    // They are not part of the request's own headers.
    let headers = s.vcx.update(|_, cx| s.editor.read(cx).headers().clone());
    assert_eq!(headers.read_with(s.vcx, |h, _| h.row_count()), 1);
    assert!(draft(&mut s, t).headers.is_empty());
    assert_eq!(subtabs(&mut s)[1], "Headers");

    // A request at the root only inherits the collection's.
    open_tab(&mut s, "users/list.toml");
    let rows = auto_rows(&mut s);
    assert_eq!(rows[0].2, "Inherited from collection");
    assert!(rows.iter().all(|r| r.2 != "Inherited from auth"));
}

#[gpui_kit::test]
fn own_headers_override_automatic_ones_as_typed(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "auth/refresh.toml");
    select(&mut s, SubTab::Headers);
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| {
            r.auth = Auth::Bearer {
                token: "{{token}}".into(),
            };
            r.body = Body::Json("{}".into());
            r.headers = vec![kv("user-agent", "mine/1", true), kv("Accept", "x", false)];
        });
        cx.notify();
    });
    s.vcx.run_until_parked();
    let ua = zinne_http::DEFAULT_USER_AGENT;
    assert_eq!(
        auto_rows(&mut s),
        [
            row(
                "Accept",
                "application/json",
                "Inherited from collection",
                false
            ),
            row("Authorization", "Bearer {{token}}", "From Auth", false),
            row("Content-Type", "application/json", "From Body", false),
            row("User-Agent", ua, "Zinne default", true),
        ]
    );
    assert_eq!(
        label(&mut s, ("auto-header", 3usize)),
        Some(format!("User-Agent: {ua} (Zinne default, overridden)"))
    );
}

const API_KEY_AUTH: &str =
    "type = \"apikey\"\nkey = \"X-Key\"\nvalue = \"k\"\nlocation = \"header\"";

#[gpui_kit::test]
fn graphql_body_edits_every_field_then_saves(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "auth/login.toml");
    select(&mut s, SubTab::Body);
    let body = s.vcx.update(|_, cx| s.editor.read(cx).body().clone());
    body.update_in(s.vcx, |b, window, cx| b.choose_kind("graphql", window, cx));
    s.vcx.run_until_parked();
    assert_eq!(draft(&mut s, t).body, Body::GraphQl(Box::default()));
    assert_eq!(label(&mut s, "body-kind").as_deref(), Some("GraphQL"));

    let g = body.read_with(s.vcx, |b, _| b.graphql().clone());
    let focus = |s: &mut Setup, n: usize| {
        s.vcx.update(|window, cx| {
            let handle = match n {
                0 => g.read(cx).query().focus_handle(cx),
                1 => g.read(cx).variables().focus_handle(cx),
                _ => g.read(cx).operation().focus_handle(cx),
            };
            handle.focus(window, cx)
        });
        s.vcx.run_until_parked();
    };
    focus(&mut s, 0);
    input(&mut s, "query A");
    focus(&mut s, 1);
    input(&mut s, "7");
    let error = label(&mut s, "graphql-variables-error").expect("an error");
    assert!(
        error.starts_with("Variables must be a JSON object"),
        "{error}"
    );
    focus(&mut s, 2);
    input(&mut s, "A");
    assert_eq!(
        draft(&mut s, t).body,
        Body::GraphQl(Box::new(GraphQl {
            query: "query A".into(),
            variables: "7".into(),
            operation: "A".into(),
            connection: String::new(),
        }))
    );

    // A change made elsewhere shows in the editors and makes no edit.
    let shown = GraphQl {
        query: "{ me }".into(),
        variables: "{\"n\": {{n}}}".into(),
        operation: String::new(),
        connection: String::new(),
    };
    let body_now = Body::GraphQl(Box::new(shown.clone()));
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| r.body = body_now.clone());
        cx.notify();
    });
    s.vcx.run_until_parked();
    let texts = g.read_with(s.vcx, |g, cx| {
        (
            g.query().read(cx).value().to_string(),
            g.variables().read(cx).value().to_string(),
            g.operation().read(cx).value().to_string(),
        )
    });
    assert_eq!(texts, (shown.query, shown.variables, shown.operation));
    assert_eq!(draft(&mut s, t).body, body_now);
    // `{{n}}` may be a number, so it is only checked when sent.
    assert_eq!(label(&mut s, "graphql-variables-error"), None);

    let file = save(&mut s, t, "auth/login.toml");
    assert!(file.contains("type = \"graphql\""), "{file}");
    assert!(file.contains("query = \"{ me }\""), "{file}");
    assert!(!file.contains("operation"), "{file}");
}

#[gpui_kit::test]
fn select_shows_labels_not_ids(cx: &mut TestAppContext) {
    let mut s = open(cx, |root| {
        rewrite(
            root,
            "auth/me.toml",
            "type = \"bearer\"\ntoken = \"{{token}}\"",
            API_KEY_AUTH,
        );
    });
    open_tab(&mut s, "auth/me.toml");
    select(&mut s, SubTab::Auth);
    assert_eq!(label(&mut s, "auth-kind").as_deref(), Some("API Key"));

    open_tab(&mut s, "auth/login.toml");
    select(&mut s, SubTab::Body);
    let body = s.vcx.update(|_, cx| s.editor.read(cx).body().clone());
    body.update_in(s.vcx, |b, window, cx| {
        b.choose_kind("form-urlencoded", window, cx)
    });
    s.vcx.run_until_parked();
    assert_eq!(
        label(&mut s, "body-kind").as_deref(),
        Some("Form URL-Encoded")
    );
}

#[gpui_kit::test]
fn select_label_round_trips_id(cx: &mut TestAppContext) {
    let mut s = open(cx, |root| {
        rewrite(
            root,
            "auth/me.toml",
            "type = \"bearer\"\ntoken = \"{{token}}\"",
            API_KEY_AUTH,
        );
    });
    let t = open_tab(&mut s, "auth/me.toml");
    select(&mut s, SubTab::Auth);
    set_url(&mut s, t, "{{baseUrl}}/me2");
    let file = save(&mut s, t, "auth/me.toml");
    assert!(file.contains("type = \"apikey\""), "{file}");
    assert!(file.contains("/me2"), "{file}");
}

#[gpui_kit::test]
fn auth_inherit_shows_resolved_source(cx: &mut TestAppContext) {
    let mut s = open(cx, |root| {
        rewrite(
            root,
            "collection.toml",
            "type = \"none\"",
            "type = \"bearer\"\ntoken = \"{{token}}\"",
        );
    });
    open_tab(&mut s, "users/list.toml");
    select(&mut s, SubTab::Auth);
    let auth = s.vcx.update(|_, cx| s.editor.read(cx).auth().clone());
    assert_eq!(
        auth.read_with(s.vcx, |a, cx| a.kind_name(cx)).as_deref(),
        Some("inherit")
    );
    assert_eq!(
        label(&mut s, "auth-inherit").as_deref(),
        Some("Inherited from collection: Bearer Token")
    );

    // The `auth` folder sets none.
    open_tab(&mut s, "auth/refresh.toml");
    assert_eq!(
        label(&mut s, "auth-inherit").as_deref(),
        Some("Inherited from auth: No Auth")
    );

    // A request with its own auth shows its fields.
    let me = open_tab(&mut s, "auth/me.toml");
    assert!(label(&mut s, "auth-inherit").is_none());
    assert_eq!(
        auth.read_with(s.vcx, |a, cx| a.visible_fields(cx)),
        [("Token", "{{token}}".to_string())]
    );
    auth.update_in(s.vcx, |a, window, cx| a.choose_kind("basic", window, cx));
    s.vcx.run_until_parked();
    assert_eq!(
        draft(&mut s, me).auth,
        Auth::Basic {
            username: String::new(),
            password: String::new()
        }
    );
    assert_eq!(
        auth.read_with(s.vcx, |a, cx| a.visible_fields(cx)),
        [("Username", String::new()), ("Password", String::new())]
    );

    // The password is masked, with a toggle at the field's end to reveal it.
    assert!(auth.read_with(s.vcx, |a, cx| a.password_masked(cx)));
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let field = window.within("auth").find(("auth-field", 1usize));
        let size = field.bounds().size;
        let at = gpui_kit::point(size.width - gpui_kit::px(10.), size.height / 2.);
        window
            .within("auth")
            .click_at(("auth-field", 1usize), at, cx);
    });
    s.vcx.run_until_parked();
    assert!(!auth.read_with(s.vcx, |a, cx| a.password_masked(cx)));
}

#[gpui_kit::test]
fn digest_and_aws_signature_fields_edit_the_draft(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "users/list.toml");
    select(&mut s, SubTab::Auth);
    let auth = s.vcx.update(|_, cx| s.editor.read(cx).auth().clone());
    auth.update_in(s.vcx, |a, window, cx| a.choose_kind("digest", window, cx));
    s.vcx.run_until_parked();
    click(&mut s, "auth", ("auth-field", 0));
    input(&mut s, "me");
    assert!(auth.read_with(s.vcx, |a, cx| a.password_masked(cx)));
    assert!(label(&mut s, "auth-note").unwrap().contains("never sent"));
    assert_eq!(
        draft(&mut s, t).auth,
        Auth::Digest {
            username: "me".into(),
            password: String::new()
        }
    );

    auth.update_in(s.vcx, |a, window, cx| {
        a.choose_kind("aws-sigv4", window, cx)
    });
    s.vcx.run_until_parked();
    for (ix, text) in ["{{id}}", "{{key}}", "tok", "eu-west-1", "s3"]
        .into_iter()
        .enumerate()
    {
        click(&mut s, "auth", ("auth-field", ix));
        input(&mut s, text);
    }
    let want = Auth::AwsSigV4(AwsSigV4 {
        access_key: "{{id}}".into(),
        secret_key: "{{key}}".into(),
        session_token: "tok".into(),
        region: "eu-west-1".into(),
        service: "s3".into(),
    });
    assert_eq!(draft(&mut s, t).auth, want);
    let file = save(&mut s, t, "users/list.toml");
    assert_eq!(zinne_core::format::parse_request(&file).unwrap().auth, want);
}

#[gpui_kit::test]
fn scripts_round_trip(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "users/list.toml");
    select(&mut s, SubTab::Script);
    assert!(label(&mut s, "script-note").is_none());
    let scripts = s.vcx.update(|_, cx| s.editor.read(cx).scripts().clone());
    s.vcx
        .update(|window, cx| scripts.update(cx, |e, cx| e.focus_pre(window, cx)));
    input(&mut s, "let a = 1;");
    s.vcx
        .update(|window, cx| scripts.update(cx, |e, cx| e.focus_post(window, cx)));
    input(&mut s, "let b = 2;");
    assert_eq!(
        draft(&mut s, t).scripts,
        Scripts {
            pre: "let a = 1;".into(),
            post: "let b = 2;".into()
        }
    );
    let file = save(&mut s, t, "users/list.toml");
    let saved = zinne_core::format::parse_request(&file).unwrap();
    assert_eq!(saved.scripts, draft(&mut s, t).scripts);
}

#[gpui_kit::test]
fn multipart_rows_switch_between_text_and_file(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "auth/refresh.toml");
    select(&mut s, SubTab::Body);
    let body = s.vcx.update(|_, cx| s.editor.read(cx).body().clone());
    body.update_in(s.vcx, |b, window, cx| {
        b.choose_kind("multipart", window, cx)
    });
    s.vcx.run_until_parked();
    assert_eq!(draft(&mut s, t).body, Body::Multipart(Vec::new()));

    // Row 0: a text part.
    click(&mut s, "parts-table", ("part-name", 0));
    input(&mut s, "note");
    click(&mut s, "parts-table", ("part-value", 0));
    input(&mut s, "hi");
    // Row 1: switched to a file part, then given a path.
    click(&mut s, "parts-table", ("part-name", 1));
    input(&mut s, "upload");
    click(&mut s, "parts-table", ("part-kind", 1));
    click(&mut s, "parts-table", ("part-value", 1));
    input(&mut s, "data/a.bin");
    assert_eq!(
        draft(&mut s, t).body,
        Body::Multipart(vec![
            Part {
                name: "note".into(),
                value: PartValue::Text("hi".into()),
                enabled: true,
            },
            Part {
                name: "upload".into(),
                value: PartValue::File("data/a.bin".into()),
                enabled: true,
            },
        ])
    );
    assert_eq!(
        label(&mut s, ("part-kind", 1usize)).as_deref(),
        Some("File")
    );
    assert!(label(&mut s, ("part-pick", 1usize)).is_some());
    assert!(label(&mut s, ("part-pick", 0usize)).is_none());

    // Choose… is one size wherever it appears.
    let height = |s: &mut Setup, id: gpui_kit::ElementId| {
        s.vcx.update(|window, cx| {
            window.render_frame(cx);
            window.within(id).find("button").bounds().size.height
        })
    };
    let in_part = height(&mut s, ("part-pick", 1usize).into());
    let body = s.vcx.update(|_, cx| s.editor.read(cx).body().clone());
    body.update_in(s.vcx, |b, window, cx| b.choose_kind("file", window, cx));
    s.vcx.run_until_parked();
    let in_body = height(&mut s, "body-file-pick".into());
    assert_eq!(in_part, in_body, "Choose… sizes differ");
}

#[test]
fn picked_paths_are_stored_relative_to_the_collection() {
    let root = Path::new("/work/api");
    assert_eq!(
        collection_relative(root, Path::new("/work/api/data/a.bin")),
        Some(PathBuf::from("data/a.bin"))
    );
    assert_eq!(
        collection_relative(root, Path::new("/work/api/a.bin")),
        Some(PathBuf::from("a.bin"))
    );
    assert_eq!(
        collection_relative(root, Path::new("/work/other/a.bin")),
        None
    );
    assert_eq!(
        collection_relative(root, Path::new("/work/api-2/a.bin")),
        None
    );
    assert_eq!(
        collection_relative(root, Path::new("/work/api/../a.bin")),
        None
    );
    assert_eq!(collection_relative(root, root), None);
}

#[gpui_kit::test]
fn picked_body_file_is_collection_relative(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "auth/refresh.toml");
    select(&mut s, SubTab::Body);
    let body = s.vcx.update(|_, cx| s.editor.read(cx).body().clone());
    body.update_in(s.vcx, |b, window, cx| b.choose_kind("file", window, cx));
    s.vcx.run_until_parked();

    let inside = s.dir.path().join("data").join("a.bin");
    s.vcx
        .update(|window, cx| window.click("body-file-pick", cx));
    s.vcx.run_until_parked();
    assert!(s.vcx.did_prompt_for_paths());
    s.vcx
        .simulate_path_prompt_response(move |_| Some(vec![inside]));
    s.vcx.run_until_parked();
    assert_eq!(draft(&mut s, t).body, Body::File("data/a.bin".into()));

    // A file outside the collection keeps its absolute path.
    let outside = TempDir::new().unwrap();
    let elsewhere = outside.path().join("b.bin");
    let expected = elsewhere.clone();
    s.vcx
        .update(|window, cx| window.click("body-file-pick", cx));
    s.vcx.run_until_parked();
    s.vcx
        .simulate_path_prompt_response(move |_| Some(vec![elsewhere]));
    s.vcx.run_until_parked();
    assert_eq!(draft(&mut s, t).body, Body::File(expected));

    // A multipart file part too.
    body.update_in(s.vcx, |b, window, cx| {
        b.choose_kind("multipart", window, cx)
    });
    s.vcx.run_until_parked();
    click(&mut s, "parts-table", ("part-name", 0));
    input(&mut s, "upload");
    click(&mut s, "parts-table", ("part-kind", 0));
    click(&mut s, "parts-table", ("part-pick", 0));
    let inside = s.dir.path().join("files").join("c.txt");
    s.vcx
        .simulate_path_prompt_response(move |_| Some(vec![inside]));
    s.vcx.run_until_parked();
    assert_eq!(
        draft(&mut s, t).body,
        Body::Multipart(vec![Part {
            name: "upload".into(),
            value: PartValue::File("files/c.txt".into()),
            enabled: true,
        }])
    );
}

/// Set the tab's URL as the URL bar would, and let the editor sync.
fn set_url(s: &mut Setup, t: TabId, url: &str) {
    let url = url.to_string();
    s.model.update(s.vcx, |m, cx| {
        m.ws.set_draft_url(t, url);
        cx.notify();
    });
    s.vcx.run_until_parked();
}

fn path_rows(s: &mut Setup) -> Vec<KeyValue> {
    let table = s
        .vcx
        .update(|_, cx| s.editor.read(cx).path_params().clone());
    table.read_with(s.vcx, |t, _| t.rows().to_vec())
}

fn empty_path_names(s: &mut Setup) -> Vec<String> {
    let table = s
        .vcx
        .update(|_, cx| s.editor.read(cx).path_params().clone());
    s.vcx.update(|_, cx| table.read(cx).empty_names(cx))
}

fn focus_path_value(s: &mut Setup, row: usize) {
    let table = s
        .vcx
        .update(|_, cx| s.editor.read(cx).path_params().clone());
    s.vcx
        .update(|window, cx| table.update(cx, |t, cx| t.focus_value(row, window, cx)));
    s.vcx.run_until_parked();
}

/// Open `users/get-by-id.toml`, point it at `/users/:id` and type `42` as
/// the id.
fn path_param_42(s: &mut Setup) -> TabId {
    let t = open_tab(s, "users/get-by-id.toml");
    set_url(s, t, "{{baseUrl}}/users/:id");
    select(s, SubTab::Params);
    focus_path_value(s, 0);
    input(s, "42");
    t
}

#[gpui_kit::test]
fn path_section_follows_url(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "users/get-by-id.toml");
    set_url(&mut s, t, "{{baseUrl}}/users/:id");
    select(&mut s, SubTab::Params);

    assert_eq!(path_rows(&mut s), [kv("id", "", true)]);
    assert_eq!(empty_path_names(&mut s), ["id"]);
    assert!(subtabs(&mut s).contains(&"Params, 1".to_string()));
    assert_eq!(
        label(&mut s, "path-heading").as_deref(),
        Some("Path Parameters")
    );
    assert_eq!(
        label(&mut s, "query-heading").as_deref(),
        Some("Query Parameters")
    );

    focus_path_value(&mut s, 0);
    input(&mut s, "42");
    assert_eq!(draft(&mut s, t).path_params, [kv("id", "42", true)]);
    assert!(empty_path_names(&mut s).is_empty());

    let text = save(&mut s, t, "users/get-by-id.toml");
    assert!(
        text.contains("[path_params]\nid = \"42\""),
        "saved file:\n{text}"
    );
}

#[gpui_kit::test]
fn renaming_in_url_keeps_value(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = path_param_42(&mut s);

    set_url(&mut s, t, "{{baseUrl}}/users/:userId");
    assert_eq!(path_rows(&mut s), [kv("userId", "42", true)]);
    assert_eq!(draft(&mut s, t).path_params, [kv("userId", "42", true)]);

    set_url(&mut s, t, "{{baseUrl}}/users");
    assert!(path_rows(&mut s).is_empty());
    assert_eq!(label(&mut s, "path-heading"), None);
    assert_eq!(label(&mut s, "query-heading"), None);
    assert_eq!(subtabs(&mut s)[0], "Params");
}

#[gpui_kit::test]
fn path_value_reachable_by_keyboard(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "users/get-by-id.toml");
    set_url(&mut s, t, "{{baseUrl}}/users/:id");
    select(&mut s, SubTab::Params);
    let info = COMMANDS
        .iter()
        .find(|c| c.id == CommandId::FocusUrl)
        .unwrap();
    s.vcx.simulate_keystrokes(default_key(info).unwrap());
    s.vcx.run_until_parked();

    let table = s
        .vcx
        .update(|_, cx| s.editor.read(cx).path_params().clone());
    let focused = |s: &mut Setup| {
        s.vcx
            .update(|window, cx| table.read(cx).value_focused(0, window, cx))
    };
    assert!(!focused(&mut s));
    let mut presses = 0;
    while !focused(&mut s) {
        assert!(presses < 10, "Tab never reached the path value");
        s.vcx.simulate_keystrokes("tab");
        s.vcx.run_until_parked();
        presses += 1;
    }
    input(&mut s, "7");
    assert_eq!(draft(&mut s, t).path_params, [kv("id", "7", true)]);
}

fn inherit_scripts(root: &Path) {
    rewrite(
        root,
        "collection.toml",
        "[headers]",
        "[script]\npre = \"console.log('c')\"\n\n[headers]",
    );
    rewrite(
        root,
        "auth/_folder.toml",
        "[auth]",
        "[script]\npost = \"console.log('f')\"\n\n[auth]",
    );
}

#[gpui_kit::test]
fn script_tab_shows_inherited_scripts(cx: &mut TestAppContext) {
    let mut s = open(cx, inherit_scripts);
    open_tab(&mut s, "auth/login.toml");
    select(&mut s, SubTab::Script);
    assert_eq!(
        label(&mut s, ("inherited-pre", 0usize)).as_deref(),
        Some("Inherited from collection\nconsole.log('c')")
    );
    assert_eq!(
        label(&mut s, ("inherited-post", 0usize)).as_deref(),
        Some("Inherited from auth\nconsole.log('f')")
    );
    assert!(label(&mut s, ("inherited-pre", 1usize)).is_none());
    assert!(label(&mut s, ("inherited-post", 1usize)).is_none());

    // A request outside the folder inherits the collection's only.
    open_tab(&mut s, "users/list.toml");
    assert!(label(&mut s, ("inherited-pre", 0usize)).is_some());
    assert!(label(&mut s, ("inherited-post", 0usize)).is_none());
}

#[gpui_kit::test]
fn script_tab_no_note(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    open_tab(&mut s, "users/list.toml");
    select(&mut s, SubTab::Script);
    assert!(label(&mut s, "script-note").is_none());
    assert!(label(&mut s, ("inherited-pre", 0usize)).is_none());
    assert!(label(&mut s, "inherited-pre-0-toggle").is_none());
}

fn press_key(s: &mut Setup, key: &str) {
    let keystroke = Keystroke::parse(key).unwrap();
    s.vcx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    s.vcx.simulate_event(KeyUpEvent { keystroke });
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn inherited_toggle_by_keyboard(cx: &mut TestAppContext) {
    let lines = "a();\nb();\nc();\nd();\ne();";
    let mut s = open(cx, |root| {
        rewrite(
            root,
            "collection.toml",
            "[headers]",
            &format!("[script]\npre = \"\"\"\n{lines}\"\"\"\n\n[headers]"),
        );
    });
    open_tab(&mut s, "auth/login.toml");
    select(&mut s, SubTab::Script);
    assert_eq!(
        label(&mut s, ("inherited-pre", 0usize)).as_deref(),
        Some("Inherited from collection\na();\nb();\nc();")
    );
    assert_eq!(
        label(&mut s, "inherited-pre-0-toggle").as_deref(),
        Some("Show All")
    );
    // Tab from the URL field reaches the toggle, and Enter presses it.
    let focus_url = COMMANDS
        .iter()
        .find(|c| c.id == CommandId::FocusUrl)
        .unwrap();
    s.vcx.simulate_keystrokes(default_key(focus_url).unwrap());
    s.vcx.run_until_parked();
    let mut reached = false;
    for _ in 0..40 {
        s.vcx.simulate_keystrokes("tab");
        s.vcx.run_until_parked();
        reached = s.vcx.update(|window, cx| {
            window.render_frame(cx);
            window
                .within("inherited-pre-0-toggle")
                .try_find("inherited-pre-0-toggle-button")
                .is_some_and(|b| b.focused() == Some(true))
        });
        if reached {
            break;
        }
    }
    assert!(reached, "Tab never reached the toggle");
    press_key(&mut s, "enter");
    assert_eq!(
        label(&mut s, ("inherited-pre", 0usize)).as_deref(),
        Some("Inherited from collection\na();\nb();\nc();\nd();\ne();")
    );
    assert_eq!(
        label(&mut s, "inherited-pre-0-toggle").as_deref(),
        Some("Show Less")
    );
}

#[gpui_kit::test]
fn inherited_script_follows_a_reload(cx: &mut TestAppContext) {
    let mut s = open(cx, inherit_scripts);
    let t = open_tab(&mut s, "auth/login.toml");
    select(&mut s, SubTab::Script);
    assert_eq!(
        label(&mut s, ("inherited-post", 0usize)).as_deref(),
        Some("Inherited from auth\nconsole.log('f')")
    );
    rewrite(
        s.dir.path(),
        "auth/_folder.toml",
        "console.log('f')",
        "console.log('g')",
    );
    s.model.update(s.vcx, |m, cx| {
        let c = m.ws.tab(t).unwrap().collection;
        m.ws.reload_collection(c).unwrap();
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert_eq!(
        label(&mut s, ("inherited-post", 0usize)).as_deref(),
        Some("Inherited from auth\nconsole.log('g')")
    );
}

#[gpui_kit::test]
fn draft_inherits_only_the_collection_scripts(cx: &mut TestAppContext) {
    let mut s = open(cx, inherit_scripts);
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.new_draft(c);
        cx.notify();
    });
    s.vcx.run_until_parked();
    select(&mut s, SubTab::Script);
    assert_eq!(
        label(&mut s, ("inherited-pre", 0usize)).as_deref(),
        Some("Inherited from collection\nconsole.log('c')")
    );
    // The folder's post script is not inherited.
    assert!(label(&mut s, ("inherited-post", 0usize)).is_none());
}

#[gpui_kit::test]
fn oauth2_fields_show_and_save(cx: &mut TestAppContext) {
    let mut s = open(cx, |root| {
        rewrite(
            root,
            "auth/me.toml",
            "type = \"bearer\"\ntoken = \"{{token}}\"",
            "type = \"oauth2\"\ntoken_url = \"{{baseUrl}}/token\"\n\
             client_id = \"{{clientId}}\"\nclient_secret = \"{{clientSecret}}\"",
        );
    });
    let t = open_tab(&mut s, "auth/me.toml");
    select(&mut s, SubTab::Auth);
    assert_eq!(label(&mut s, "auth-kind").as_deref(), Some("OAuth 2.0"));
    let auth = s.vcx.update(|_, cx| s.editor.read(cx).auth().clone());
    assert_eq!(
        auth.read_with(s.vcx, |a, cx| a.visible_fields(cx)),
        [
            ("Token URL", "{{baseUrl}}/token".to_string()),
            ("Client ID", "{{clientId}}".to_string()),
            ("Client Secret", "{{clientSecret}}".to_string()),
            ("Scope", String::new()),
        ]
    );

    set_url(&mut s, t, "{{baseUrl}}/me2");
    let file = save(&mut s, t, "auth/me.toml");
    assert!(file.contains("type = \"oauth2\""), "{file}");
    assert!(
        file.contains("client_secret = \"{{clientSecret}}\""),
        "{file}"
    );
}

const CLIENT_CREDENTIALS_AUTH: &str = "type = \"oauth2\"\ntoken_url = \"{{baseUrl}}/token\"\n\
     client_id = \"{{clientId}}\"\nclient_secret = \"{{clientSecret}}\"";

fn oauth2_me(root: &Path) {
    rewrite(
        root,
        "auth/me.toml",
        "type = \"bearer\"\ntoken = \"{{token}}\"",
        CLIENT_CREDENTIALS_AUTH,
    );
}

fn auth_editor(s: &mut Setup) -> Entity<AuthEditor> {
    s.vcx.update(|_, cx| s.editor.read(cx).auth().clone())
}

fn choose_grant(s: &mut Setup, grant: &str) {
    let auth = auth_editor(s);
    auth.update_in(s.vcx, |a, window, cx| a.choose_grant(grant, window, cx));
    s.vcx.run_until_parked();
}

fn oauth2_grant(s: &mut Setup, t: TabId) -> OAuth2Grant {
    match draft(s, t).auth {
        Auth::OAuth2(o) => o.grant,
        other => panic!("not OAuth 2.0: {other:?}"),
    }
}

/// Click the auth field `ix` and type `text` into it (it starts empty).
fn type_in_field(s: &mut Setup, ix: usize, text: &str) {
    click(s, "auth", ("auth-field", ix));
    input(s, text);
}

fn present(s: &mut Setup, id: &'static str) -> bool {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

#[gpui_kit::test]
fn oauth2_grant_switch_shows_grant_fields(cx: &mut TestAppContext) {
    let mut s = open(cx, oauth2_me);
    let t = open_tab(&mut s, "auth/me.toml");
    select(&mut s, SubTab::Auth);
    assert_eq!(
        label(&mut s, "auth-grant").as_deref(),
        Some("Client credentials")
    );
    assert!(!present(&mut s, "auth-pkce"));
    assert_eq!(
        label(&mut s, "auth-token-status").as_deref(),
        Some("No token")
    );
    assert!(present(&mut s, "auth-get-token"));
    assert!(present(&mut s, "auth-clear-token"));

    choose_grant(&mut s, "authorization_code");
    assert_eq!(
        label(&mut s, "auth-grant").as_deref(),
        Some("Authorization code")
    );
    let auth = auth_editor(&mut s);
    assert_eq!(
        auth.read_with(s.vcx, |a, cx| a.visible_fields(cx)),
        [
            ("Auth URL", String::new()),
            ("Token URL", "{{baseUrl}}/token".to_string()),
            ("Client ID", "{{clientId}}".to_string()),
            ("Client Secret", "{{clientSecret}}".to_string()),
            ("Scope", String::new()),
            ("Redirect URI", String::new()),
        ]
    );
    assert!(present(&mut s, "auth-pkce"));
    assert_eq!(
        oauth2_grant(&mut s, t),
        OAuth2Grant::AuthorizationCode {
            auth_url: String::new(),
            redirect_uri: String::new(),
            pkce: true,
        }
    );
    assert_eq!(
        label(&mut s, "auth-oauth2-note").as_deref(),
        Some(
            "Sign in happens in your browser. Register http://127.0.0.1/callback (any port) \
             as a redirect URI with the provider. Tokens are kept in memory until Zinne quits."
        )
    );

    choose_grant(&mut s, "password");
    assert_eq!(label(&mut s, "auth-grant").as_deref(), Some("Password"));
    assert_eq!(
        auth.read_with(s.vcx, |a, cx| a.visible_fields(cx)),
        [
            ("Token URL", "{{baseUrl}}/token".to_string()),
            ("Client ID", "{{clientId}}".to_string()),
            ("Client Secret", "{{clientSecret}}".to_string()),
            ("Username", String::new()),
            ("Password", String::new()),
            ("Scope", String::new()),
        ]
    );
    assert!(!present(&mut s, "auth-pkce"));
    assert_eq!(
        label(&mut s, "auth-oauth2-note").as_deref(),
        Some(
            "The username and password are sent to the token URL. \
             Tokens are kept in memory until Zinne quits."
        )
    );

    choose_grant(&mut s, "client_credentials");
    assert_eq!(oauth2_grant(&mut s, t), OAuth2Grant::ClientCredentials);
    assert_eq!(
        auth.read_with(s.vcx, |a, cx| a.visible_fields(cx)),
        [
            ("Token URL", "{{baseUrl}}/token".to_string()),
            ("Client ID", "{{clientId}}".to_string()),
            ("Client Secret", "{{clientSecret}}".to_string()),
            ("Scope", String::new()),
        ]
    );
}

#[gpui_kit::test]
fn oauth2_editor_emits_grant(cx: &mut TestAppContext) {
    let mut s = open(cx, oauth2_me);
    let t = open_tab(&mut s, "auth/me.toml");
    select(&mut s, SubTab::Auth);

    choose_grant(&mut s, "authorization_code");
    type_in_field(&mut s, 0, "https://login.example.com/authorize");
    type_in_field(&mut s, 5, "http://127.0.0.1:8765/callback");
    assert_eq!(
        oauth2_grant(&mut s, t),
        OAuth2Grant::AuthorizationCode {
            auth_url: "https://login.example.com/authorize".to_string(),
            redirect_uri: "http://127.0.0.1:8765/callback".to_string(),
            pkce: true,
        }
    );
    assert_eq!(
        label(&mut s, "auth-oauth2-note").as_deref(),
        Some(
            "Sign in happens in your browser. Register http://127.0.0.1:8765/callback \
             as a redirect URI with the provider. Tokens are kept in memory until Zinne quits."
        )
    );
    s.vcx.update(|window, cx| window.click("auth-pkce", cx));
    s.vcx.run_until_parked();
    assert_eq!(
        oauth2_grant(&mut s, t),
        OAuth2Grant::AuthorizationCode {
            auth_url: "https://login.example.com/authorize".to_string(),
            redirect_uri: "http://127.0.0.1:8765/callback".to_string(),
            pkce: false,
        }
    );
    let file = save(&mut s, t, "auth/me.toml");
    assert!(file.contains("grant = \"authorization_code\""), "{file}");
    assert!(file.contains("pkce = false"), "{file}");

    choose_grant(&mut s, "password");
    type_in_field(&mut s, 3, "alice");
    type_in_field(&mut s, 4, "pw");
    assert_eq!(
        oauth2_grant(&mut s, t),
        OAuth2Grant::Password {
            username: "alice".to_string(),
            password: "pw".to_string(),
        }
    );
    let auth = auth_editor(&mut s);
    assert!(auth.read_with(s.vcx, |a, cx| a.password_masked(cx)));
    let file = save(&mut s, t, "auth/me.toml");
    assert!(file.contains("grant = \"password\""), "{file}");
    assert!(file.contains("username = \"alice\""), "{file}");
}

#[test]
fn oauth2_status_line_text() {
    let held = |secs: Option<u64>, refresh_token: bool| TokenStatus::Held {
        expires_in: secs.map(Duration::from_secs),
        refresh_token,
    };
    assert_eq!(token_status_text(&TokenStatus::None), "No token");
    // To the nearest minute.
    assert_eq!(
        token_status_text(&held(Some(42 * 60 + 29), false)),
        "Token expires in 42 min"
    );
    assert_eq!(
        token_status_text(&held(Some(42 * 60 + 30), false)),
        "Token expires in 43 min"
    );
    assert_eq!(
        token_status_text(&held(Some(3599), true)),
        "Token expires in 60 min · refresh token held"
    );
    assert_eq!(
        token_status_text(&held(Some(3600), true)),
        "Token expires in 60 min · refresh token held"
    );
    assert_eq!(
        token_status_text(&held(Some(59), false)),
        "Token expires in < 1 min"
    );
    assert_eq!(
        token_status_text(&held(Some(60), false)),
        "Token expires in 1 min"
    );
    assert_eq!(
        token_status_text(&held(Some(89), false)),
        "Token expires in 1 min"
    );
    assert_eq!(
        token_status_text(&held(Some(90), false)),
        "Token expires in 2 min"
    );
    assert_eq!(
        token_status_text(&held(None, false)),
        "Token held (no expiry given)"
    );
    assert_eq!(
        token_status_text(&held(None, true)),
        "Token held (no expiry given) · refresh token held"
    );
    assert_eq!(
        token_status_text(&TokenStatus::RefreshOnly),
        "Token expired · refresh token held"
    );
    assert_eq!(
        token_status_text(&TokenStatus::SigningIn),
        "Signing in in your browser…"
    );
}

fn click_auth(s: &mut Setup, id: &'static str) {
    s.vcx
        .update(|window, cx| window.within("auth").click(id, cx));
    s.vcx.run_until_parked();
}

/// Wait until the token status line reads `want`.
fn wait_for_status(s: &mut Setup, want: &str) {
    let start = std::time::Instant::now();
    loop {
        s.vcx.run_until_parked();
        let got = label(s, "auth-token-status");
        if got.as_deref() == Some(want) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "status line {got:?}, want {want:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn oauth2_get_and_clear_token(cx: &mut TestAppContext) {
    let runner = Arc::new(Runner::new().unwrap());
    let server = runner.handle().block_on(zinne_testserver::spawn());
    let base = server.base_url.clone();
    let mut s = open(cx, |root| {
        rewrite(
            root,
            "auth/me.toml",
            "type = \"bearer\"\ntoken = \"{{token}}\"",
            &format!(
                "type = \"oauth2\"\ngrant = \"password\"\ntoken_url = \"{base}/token\"\n\
                 client_id = \"id\"\nclient_secret = \"secret\"\n\
                 username = \"alice\"\npassword = \"pw\""
            ),
        );
    });
    s.vcx.executor().allow_parking();
    s.vcx
        .update(|_, cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    let t = open_tab(&mut s, "auth/me.toml");
    select(&mut s, SubTab::Auth);
    assert_eq!(
        label(&mut s, "auth-token-status").as_deref(),
        Some("No token")
    );

    click_auth(&mut s, "auth-get-token");
    wait_for_status(&mut s, "Token expires in 60 min · refresh token held");

    click_auth(&mut s, "auth-clear-token");
    wait_for_status(&mut s, "No token");

    // A refused grant shows the error in the status line.
    let auth = auth_editor(&mut s);
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| {
            if let Auth::OAuth2(o) = &mut r.auth {
                o.grant = OAuth2Grant::Password {
                    username: "alice".to_string(),
                    password: "wrong".to_string(),
                };
            }
        });
        cx.notify();
    });
    s.vcx.run_until_parked();
    auth.update(s.vcx, |a, cx| a.get_token(cx));
    let start = std::time::Instant::now();
    loop {
        s.vcx.run_until_parked();
        let got = label(&mut s, "auth-token-status").unwrap();
        if got != "No token" {
            assert!(got.contains("invalid_grant"), "{got}");
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no error shown");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(server);
}

#[gpui_kit::test]
fn oauth2_inherited_settings_read_only(cx: &mut TestAppContext) {
    let runner = Arc::new(Runner::new().unwrap());
    let server = runner.handle().block_on(zinne_testserver::spawn());
    let base = server.base_url.clone();
    let mut s = open(cx, |root| {
        rewrite(
            root,
            "collection.toml",
            "type = \"none\"",
            &format!(
                "type = \"oauth2\"\ngrant = \"password\"\ntoken_url = \"{base}/token\"\n\
                 client_id = \"id\"\nclient_secret = \"secret\"\n\
                 username = \"alice\"\npassword = \"pw\""
            ),
        );
    });
    s.vcx.executor().allow_parking();
    s.vcx
        .update(|_, cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    open_tab(&mut s, "users/list.toml");
    select(&mut s, SubTab::Auth);
    assert_eq!(
        label(&mut s, "auth-inherit").as_deref(),
        Some("Inherited from collection: OAuth 2.0")
    );
    let auth = auth_editor(&mut s);
    // No editable fields, the inherited settings as text.
    assert!(
        auth.read_with(s.vcx, |a, cx| a.visible_fields(cx))
            .is_empty()
    );
    assert!(!present(&mut s, "auth-grant"));
    let rows: Vec<String> = (0..)
        .map_while(|ix: usize| label(&mut s, ("auth-inherited-field", ix)))
        .collect();
    assert_eq!(
        rows,
        [
            "Grant type: Password".to_string(),
            format!("Token URL: {base}/token"),
            "Client ID: id".to_string(),
            format!("Client Secret: {MASK}"),
            "Username: alice".to_string(),
            format!("Password: {MASK}"),
            "Scope: ".to_string(),
            "Send credentials: Basic Auth header".to_string(),
        ]
    );
    assert_eq!(
        label(&mut s, "auth-oauth2-note").as_deref(),
        Some(
            "The username and password are sent to the token URL. \
             Tokens are kept in memory until Zinne quits."
        )
    );

    // Get and Clear act on the inherited settings.
    assert_eq!(
        label(&mut s, "auth-token-status").as_deref(),
        Some("No token")
    );
    click_auth(&mut s, "auth-get-token");
    wait_for_status(&mut s, "Token expires in 60 min · refresh token held");
    click_auth(&mut s, "auth-clear-token");
    wait_for_status(&mut s, "No token");
    drop(server);
}

#[gpui_kit::test]
fn oauth2_token_buttons_fit_with_a_long_status(cx: &mut TestAppContext) {
    let runner = Arc::new(Runner::new().unwrap());
    let server = runner.handle().block_on(zinne_testserver::spawn());
    let base = server.base_url.clone();
    let mut s = open(cx, |root| {
        rewrite(
            root,
            "auth/me.toml",
            "type = \"bearer\"\ntoken = \"{{token}}\"",
            &format!(
                "type = \"oauth2\"\ngrant = \"password\"\ntoken_url = \"{base}/token\"\n\
                 client_id = \"id\"\nclient_secret = \"secret\"\n\
                 username = \"alice\"\npassword = \"pw\""
            ),
        );
    });
    s.vcx.executor().allow_parking();
    s.vcx
        .update(|_, cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    // The app's default window size.
    s.vcx
        .simulate_resize(gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(800.)));
    open_tab(&mut s, "auth/me.toml");
    select(&mut s, SubTab::Auth);
    click_auth(&mut s, "auth-get-token");
    wait_for_status(&mut s, "Token expires in 60 min · refresh token held");

    let (pane, button) = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        (
            window.find("subtab-content").bounds(),
            window.within("auth").find("auth-clear-token").bounds(),
        )
    });
    assert!(
        button.origin.x >= pane.origin.x
            && button.origin.x + button.size.width <= pane.origin.x + pane.size.width
            && button.origin.y >= pane.origin.y
            && button.origin.y + button.size.height <= pane.origin.y + pane.size.height,
        "Clear token {button:?} not inside the pane {pane:?}"
    );

    click_auth(&mut s, "auth-clear-token");
    wait_for_status(&mut s, "No token");
    drop(server);
}

use zinne_app::request::header::{SaveButton, save_button};

fn crumbs_of(s: &mut Setup, t: TabId) -> Option<zinne_app::request::header::Crumbs> {
    s.model
        .read_with(s.vcx, |m, _| zinne_app::request::header::crumbs(&m.ws, t))
}

#[gpui_kit::test]
fn crumbs_for_saved_request(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "auth/login.toml");
    let c = crumbs_of(&mut s, t).expect("crumbs");
    assert_eq!(c.collection, "Sample API");
    assert_eq!(c.folders, vec![("auth".to_string(), p("auth"))]);
    assert_eq!(c.name, "Login");
    assert!(!c.edited);
    assert!(!c.draft);
    s.model.update(s.vcx, |m, _| {
        m.ws.update_draft(t, |r| r.url = "{{baseUrl}}/x".into())
    });
    assert!(crumbs_of(&mut s, t).unwrap().edited);
}

#[gpui_kit::test]
fn crumbs_for_root_request_and_draft(cx: &mut TestAppContext) {
    let mut s = open(cx, |root| {
        fs::copy(root.join("users/list.toml"), root.join("ping.toml")).unwrap();
    });
    let t = open_tab(&mut s, "ping.toml");
    assert!(crumbs_of(&mut s, t).unwrap().folders.is_empty());
    let c = s.c;
    let d = s.model.update(s.vcx, |m, _| m.ws.new_draft(c));
    let crumbs = crumbs_of(&mut s, d).unwrap();
    assert_eq!(crumbs.name, "Untitled");
    assert!(crumbs.draft);
    assert!(crumbs.folders.is_empty());
}

#[gpui_kit::test]
fn crumbs_none_for_runner(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let c = s.c;
    let t = s
        .model
        .update(s.vcx, |m, cx| m.open_runner(c, RelPath::root(), cx));
    assert!(crumbs_of(&mut s, t).is_none());
}

fn element(s: &mut Setup, id: &'static str) -> (Option<String>, Option<bool>) {
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let e = window.find(id);
        (e.label().map(str::to_string), e.disabled())
    })
}

fn click_id(s: &mut Setup, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        window.click(id, cx)
    });
    s.vcx.run_until_parked();
}

/// Click the open menu's item labelled `label`.
fn menu_click(s: &mut Setup, label: &str) {
    let ix = s.vcx.update(|window, cx| {
        window.render_frame(cx);
        (0..16usize)
            .find(|ix| {
                window
                    .within("popup-menu")
                    .try_find(*ix)
                    .and_then(|e| e.label().map(str::to_string))
                    .as_deref()
                    == Some(label)
            })
            .unwrap_or_else(|| panic!("no menu item {label}"))
    });
    s.vcx
        .update(|window, cx| window.within("popup-menu").click(ix, cx));
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn header_shows_crumbs_and_save_state(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "auth/login.toml");
    let (crumbs, _) = element(&mut s, "request-crumbs");
    assert_eq!(crumbs.as_deref(), Some("Sample API / auth / Login"));
    let save = |s: &mut Setup| save_button(&crumbs_of(s, t).unwrap());
    assert_eq!(
        save(&mut s),
        SaveButton {
            label: "Save",
            enabled: false
        }
    );

    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| r.url = "{{baseUrl}}/x".into());
        cx.notify();
    });
    s.vcx.run_until_parked();
    let (crumbs, _) = element(&mut s, "request-crumbs");
    assert_eq!(
        crumbs.as_deref(),
        Some("Sample API / auth / Login · edited")
    );
    assert_eq!(
        save(&mut s),
        SaveButton {
            label: "Save",
            enabled: true
        }
    );

    // Save writes the file and clears the marker.
    click_id(&mut s, "request-save");
    let (crumbs, _) = element(&mut s, "request-crumbs");
    assert_eq!(crumbs.as_deref(), Some("Sample API / auth / Login"));
    let text = fs::read_to_string(p("auth/login.toml").to_path(s.dir.path())).unwrap();
    assert!(text.contains("{{baseUrl}}/x"), "{text}");
}

#[gpui_kit::test]
fn header_save_on_draft_reads_save_as(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    let c = s.c;
    s.model.update(s.vcx, |m, cx| {
        m.ws.new_draft(c);
        cx.notify();
    });
    s.vcx.run_until_parked();
    let (label, _) = element(&mut s, "request-save");
    assert_eq!(label.as_deref(), Some("Save As…"));
}

#[gpui_kit::test]
fn header_more_menu_renames_via_sidebar(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    open_tab(&mut s, "auth/login.toml");
    click_id(&mut s, "request-more");
    menu_click(&mut s, "Rename…");
    s.vcx.simulate_input("Sign In");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert!(p("auth/sign-in.toml").to_path(s.dir.path()).exists());
    let (crumbs, _) = element(&mut s, "request-crumbs");
    assert_eq!(crumbs.as_deref(), Some("Sample API / auth / Sign In"));
}

#[gpui_kit::test]
fn crumb_folder_selects_in_sidebar(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    open_tab(&mut s, "users/list.toml");
    click_id(&mut s, ("crumb-folder", 0usize));
    let c = s.c;
    let selected = s
        .vcx
        .update(|_, cx| s.shell.read(cx).sidebar().read(cx).selected().cloned());
    assert_eq!(
        selected,
        Some(zinne_app::sidebar::RowKey::Node {
            collection: c,
            path: p("users")
        })
    );
}

#[gpui_kit::test]
fn long_crumbs_keep_the_name_visible(cx: &mut TestAppContext) {
    let deep = "payments-platform-billing/version-two-of-the-api/customers-and-accounts/subscriptions-and-renewals";
    let mut s = open(cx, |root| {
        fs::create_dir_all(root.join(deep)).unwrap();
        fs::copy(
            root.join("users/list.toml"),
            root.join(deep).join("list.toml"),
        )
        .unwrap();
    });
    let t = open_tab(&mut s, &format!("{deep}/list.toml"));
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| r.url.push_str("?page=2"));
        cx.notify();
    });
    s.vcx.run_until_parked();
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        let row = window.find("request-crumbs").bounds();
        let name = window.find("request-crumb-name").bounds();
        let edited = window.find("request-crumb-edited").bounds();
        assert!(
            name.size.width > gpui_kit::px(40.),
            "name squeezed: {name:?}"
        );
        assert!(name.right() <= row.right(), "{row:?} {name:?}");
        assert!(
            edited.right() <= row.right() + gpui_kit::px(1.),
            "{row:?} {edited:?}"
        );
    });
}

fn hide_sidebar(s: &mut Setup) {
    s.vcx.dispatch_action(zinne_app::actions::ToggleSidebar);
    s.vcx.run_until_parked();
    assert!(
        !s.model
            .read_with(s.vcx, |m, _| m.ws.settings().sidebar_visible)
    );
}

fn sidebar_focused(s: &mut Setup) -> bool {
    let sidebar = s.vcx.update(|_, cx| s.shell.read(cx).sidebar().clone());
    s.vcx.update(|window, cx| {
        window.render_frame(cx);
        sidebar.focus_handle(cx).contains_focused(window, cx)
    })
}

#[gpui_kit::test]
fn crumb_click_with_sidebar_hidden_shows_and_focuses_it(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    open_tab(&mut s, "users/list.toml");
    hide_sidebar(&mut s);
    click_id(&mut s, ("crumb-folder", 0usize));
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.settings().sidebar_visible)
    );
    assert!(sidebar_focused(&mut s), "the revealed row can take keys");
}

#[gpui_kit::test]
fn duplicate_with_sidebar_hidden_shows_and_focuses_it(cx: &mut TestAppContext) {
    let mut s = open(cx, |_| {});
    open_tab(&mut s, "users/list.toml");
    hide_sidebar(&mut s);
    click_id(&mut s, "request-more");
    menu_click(&mut s, "Duplicate");
    assert!(
        s.model
            .read_with(s.vcx, |m, _| m.ws.settings().sidebar_visible)
    );
    assert!(sidebar_focused(&mut s), "the copy's row can take keys");
}

#[gpui_kit::test]
fn graphql_schema_is_fetched_on_demand_and_read_back(cx: &mut TestAppContext) {
    let runner = Arc::new(Runner::new().unwrap());
    let server = runner.handle().block_on(zinne_testserver::spawn());
    let url = format!("{}/graphql", server.base_url);
    let mut s = open(cx, |_| {});
    s.vcx.executor().allow_parking();
    s.vcx
        .update(|_, cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    let t = open_tab(&mut s, "auth/login.toml");
    select(&mut s, SubTab::Body);
    let change = |s: &mut Setup, f: &dyn Fn(&mut Request)| {
        s.model.update(s.vcx, |m, cx| {
            m.ws.update_draft(t, |r| f(r));
            cx.notify();
        });
        s.vcx.run_until_parked();
    };
    let wait_for = |s: &mut Setup, id: &'static str, want: &str| {
        let start = std::time::Instant::now();
        loop {
            s.vcx.run_until_parked();
            let got = label(s, id);
            if got.as_deref() == Some(want) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{id} reads {got:?}, want {want:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let press = |s: &mut Setup| {
        s.vcx.update(|window, cx| {
            window
                .within("graphql-schema")
                .click("graphql-schema-fetch", cx)
        });
    };
    const STATUS: &str = "graphql-schema-status";
    const FETCHED: &str = "Schema: 4 types · fetched just now";

    change(&mut s, &|r| {
        r.url = "{{nope}}/graphql".into();
        r.auth = Auth::None;
        r.body = Body::GraphQl(Box::default());
    });
    wait_for(&mut s, STATUS, "The URL has unresolved variables: nope");
    change(&mut s, &|r| r.url = url.clone());
    wait_for(&mut s, STATUS, "No schema");

    press(&mut s);
    wait_for(
        &mut s,
        "graphql-schema-error",
        "Couldn't fetch the schema: the server refused introspection: introspection needs a token",
    );
    change(&mut s, &|r| r.auth = Auth::Bearer { token: "t".into() });
    press(&mut s);
    wait_for(&mut s, STATUS, FETCHED);
    assert_eq!(label(&mut s, "graphql-schema-error"), None);
    assert_eq!(
        label(&mut s, "graphql-schema-fetch").as_deref(),
        Some("Refresh schema")
    );

    // A slow endpoint can be cancelled, and has a schema of its own.
    let slow = format!("{}/slow/60000", server.base_url);
    change(&mut s, &|r| r.url = slow.clone());
    wait_for(&mut s, STATUS, "No schema");
    press(&mut s);
    wait_for(&mut s, STATUS, "Fetching schema…");
    assert_eq!(
        label(&mut s, "graphql-schema-fetch").as_deref(),
        Some("Cancel")
    );
    press(&mut s);
    wait_for(&mut s, STATUS, "No schema");

    // Another window over the same collection finds it on disk.
    change(&mut s, &|r| r.url = url.clone());
    let model = s.model.clone();
    let fresh = s.vcx.update(|_, cx| cx.new(|cx| SchemaBar::new(model, cx)));
    s.vcx.run_until_parked();
    assert!(fresh.read_with(s.vcx, |bar, _| bar.schema().is_some()));
    // The browser goes from page to page, by mouse or from the search.
    const TITLE: &str = "schema-title";
    s.vcx
        .update(|window, cx| window.within("graphql-schema-browse").click("button", cx));
    wait_for(&mut s, TITLE, "Schema");
    // The dialog slides in.
    std::thread::sleep(Duration::from_millis(400));
    s.vcx.executor().advance_clock(Duration::from_millis(400));
    assert_eq!(
        label(&mut s, ("schema-line", 1usize)).as_deref(),
        Some("query: Query")
    );
    s.vcx
        .update(|window, cx| window.click(("schema-line", 1usize), cx));
    wait_for(&mut s, TITLE, "Query");
    input(&mut s, "user.id");
    wait_for(&mut s, TITLE, "Search");
    assert_eq!(
        label(&mut s, ("schema-line", 0usize)).as_deref(),
        Some("User.id: ID!")
    );
    s.vcx.simulate_keystrokes("enter");
    wait_for(&mut s, TITLE, "User.id");
    s.vcx.simulate_keystrokes("down enter");
    wait_for(&mut s, TITLE, "ID");
    for want in ["User.id", "Query", "Schema"] {
        s.vcx
            .update(|window, cx| window.within("schema-back").click("button", cx));
        wait_for(&mut s, TITLE, want);
    }
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert_eq!(label(&mut s, TITLE), None);

    // A file can stand in for the endpoint, until its schema is fetched.
    let file = s.dir.path().join("schema.graphql");
    fs::write(&file, "type Query { a: Int }").unwrap();
    s.vcx
        .update(|window, cx| window.within("graphql-schema-more").click("button", cx));
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("down down enter");
    s.vcx.run_until_parked();
    assert!(s.vcx.did_prompt_for_paths());
    s.vcx
        .simulate_path_prompt_response(move |_| Some(vec![file]));
    wait_for(&mut s, STATUS, "Schema: 6 types · from schema.graphql");
    fs::write(s.dir.path().join("schema.graphql"), "type Query {").unwrap();
    assert_eq!(
        label(&mut s, "graphql-schema-fetch").as_deref(),
        Some("Reload file")
    );
    press(&mut s);
    wait_for(
        &mut s,
        "graphql-schema-error",
        "Couldn't use schema.graphql: line 1: expected a field, found the end of the file",
    );
    // The send wasn't a request of the user's.
    assert!(s.model.read_with(s.vcx, |m, _| matches!(
        m.ws.tab(t).unwrap().run,
        RunState::Idle
    )));
}

#[gpui_kit::test]
fn graphql_query_suggests_from_the_schema(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(zinne_app::request::graphql_assist::key_bindings()));
    let runner = Arc::new(Runner::new().unwrap());
    let server = runner.handle().block_on(zinne_testserver::spawn());
    let url = format!("{}/graphql", server.base_url);
    let mut s = open(cx, |_| {});
    s.vcx.executor().allow_parking();
    s.vcx
        .update(|_, cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));
    let t = open_tab(&mut s, "auth/login.toml");
    select(&mut s, SubTab::Body);
    s.model.update(s.vcx, |m, cx| {
        m.ws.update_draft(t, |r| {
            r.url = url;
            r.auth = Auth::Bearer { token: "t".into() };
            r.body = Body::GraphQl(Box::default());
        });
        cx.notify();
    });
    s.vcx.run_until_parked();
    let body = s.vcx.update(|_, cx| s.editor.read(cx).body().clone());
    let g = body.read_with(s.vcx, |b, _| b.graphql().clone());
    let (query, bar) = g.read_with(s.vcx, |g, _| (g.query().clone(), g.schema().clone()));
    bar.update(s.vcx, |bar, cx| bar.fetch(cx));
    let start = std::time::Instant::now();
    while bar.read_with(s.vcx, |bar, _| bar.schema().is_none()) {
        assert!(start.elapsed() < Duration::from_secs(10), "no schema");
        std::thread::sleep(Duration::from_millis(5));
        s.vcx.run_until_parked();
    }
    s.vcx
        .update(|window, cx| query.read(cx).focus_handle(cx).focus(window, cx));

    // What the open menu lists.
    let menu = |s: &mut Setup| -> Vec<String> {
        s.vcx.run_until_parked();
        query.read_with(s.vcx, |q, _| {
            let menu = q.completion_menu_state();
            let items = menu.items.iter().map(|i| i.label.clone());
            if menu.open { items.collect() } else { vec![] }
        })
    };
    // As a key it would also type the newline that the menu's Enter leaves to
    // the platform, which only the test platform writes.
    let enter = |s: &mut Setup| {
        s.vcx.dispatch_action(gpui_kit::component::input::Enter {
            secondary: false,
            shift: false,
        });
        s.vcx.run_until_parked();
    };
    let text = |s: &mut Setup| query.read_with(s.vcx, |q, _| q.value().to_string());

    // Not at the start of a selection, where Enter is for a new line.
    s.vcx.simulate_input("{");
    assert_eq!(menu(&mut s), [""; 0]);
    s.vcx.simulate_input(" us");
    assert_eq!(menu(&mut s), ["users"]);
    enter(&mut s);
    assert_eq!(menu(&mut s), [""; 0]);
    assert!(text(&mut s).starts_with("{ users"), "{}", text(&mut s));
    s.vcx.simulate_input("(");
    assert_eq!(menu(&mut s), ["limit"]);
    enter(&mut s);
    s.vcx.simulate_input("5) { ");
    assert!(
        text(&mut s).starts_with("{ users(limit: 5) { "),
        "{}",
        text(&mut s)
    );
    assert_eq!(menu(&mut s), [""; 0]);
    // Asked for, it opens anywhere; Escape closes it.
    s.vcx.simulate_keystrokes("ctrl-space");
    assert_eq!(menu(&mut s), ["id", "__typename"]);
    s.vcx.simulate_keystrokes("escape");
    assert_eq!(menu(&mut s), [""; 0]);
    s.vcx.simulate_keystrokes("ctrl-space");
    assert_eq!(menu(&mut s), ["id", "__typename"]);
    s.vcx.simulate_keystrokes("down");
    enter(&mut s);
    assert!(text(&mut s).contains("{ __typename"), "{}", text(&mut s));
    let kept = text(&mut s);
    let Body::GraphQl(saved) = draft(&mut s, t).body else {
        panic!("not GraphQL");
    };
    assert_eq!(saved.query, kept);

    // Docs for the name under the pointer.
    let provider = query.read_with(s.vcx, |q, _| q.lsp().hover_provider.clone().unwrap());
    let docs = s.vcx.update(|window, cx| {
        let rope = query.read(cx).text().clone();
        provider.hover(&rope, kept.find("users").unwrap(), window, cx)
    });
    let docs = s
        .vcx
        .foreground_executor()
        .block_test(docs)
        .unwrap()
        .expect("docs");
    assert!(
        format!("{docs:?}").contains("Query.users(limit: Int = 10): [User!]!"),
        "{docs:?}"
    );
}

#[gpui_kit::test]
fn graphql_query_shows_its_first_problem(cx: &mut TestAppContext) {
    const PROBLEM: &str = "graphql-query-problem";
    let mut s = open(cx, |_| {});
    let t = open_tab(&mut s, "auth/login.toml");
    select(&mut s, SubTab::Body);
    let set = |s: &mut Setup, query: &str| {
        s.model.update(s.vcx, |m, cx| {
            m.ws.update_draft(t, |r| {
                r.body = Body::GraphQl(Box::new(GraphQl {
                    query: query.into(),
                    ..GraphQl::default()
                }))
            });
            cx.notify();
        });
        s.vcx.run_until_parked();
    };
    set(&mut s, "{ users { id } }");
    assert_eq!(label(&mut s, PROBLEM), None);
    set(&mut s, "{\n  users(limit: ) { id }\n}");
    assert_eq!(
        label(&mut s, PROBLEM).as_deref(),
        Some("Line 2: Expected a value, found `)`")
    );
    let body = s.vcx.update(|_, cx| s.editor.read(cx).body().clone());
    let g = body.read_with(s.vcx, |b, _| b.graphql().clone());
    let query = g.read_with(s.vcx, |g, _| g.query().clone());
    let underlined = |s: &mut Setup| {
        query.read_with(s.vcx, |q, _| {
            let set = q.diagnostics().expect("a code editor");
            set.iter().map(|d| d.range.clone()).collect::<Vec<_>>()
        })
    };
    assert_eq!(underlined(&mut s), vec![17..18]);

    // Clicking it goes there; the mended query is checked after a pause.
    s.vcx.update(|window, cx| window.click(PROBLEM, cx));
    s.vcx.run_until_parked();
    s.vcx.simulate_input("5");
    s.vcx.run_until_parked();
    assert!(label(&mut s, PROBLEM).is_some());
    s.vcx.executor().advance_clock(Duration::from_millis(500));
    s.vcx.run_until_parked();
    assert_eq!(label(&mut s, PROBLEM), None);
    assert!(underlined(&mut s).is_empty());
    let Body::GraphQl(saved) = draft(&mut s, t).body else {
        panic!("not GraphQL");
    };
    assert_eq!(saved.query, "{\n  users(limit: 5) { id }\n}");
}
