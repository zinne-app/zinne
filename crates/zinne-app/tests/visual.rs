//! Visual checks of the real UI without driving macOS.
//!
//! The shell is drawn by GPUI's real Metal renderer into a window that is
//! never shown, input is sent straight into GPUI, and screenshots are read
//! from the rendered texture. No AppleScript, no synthetic OS events, no
//! Accessibility or Screen Recording permission, and the user's screen,
//! mouse, keyboard and focus are left alone.
//!
//! AppKit must run on the main thread, which the default test harness does
//! not give us, so this target has `harness = false` and its own `main`.
//!
//!   cargo test -p zinne-app --test visual                 all checks
//!   cargo test -p zinne-app --test visual -- runner       names containing "runner"
//!   ZINNE_DOCS_SHOTS=1 cargo test -p zinne-app --test visual
//!       also writes the docs screenshots in docs/mockups/screenshots/
//!
//! PNGs land in `target/zinne-visual/`, always at 2x: a window that was never
//! shown has no screen, and AppKit then renders it at Retina scale.

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("visual tests run on macOS only; skipped");
}

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use gpui_kit::base::Root;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
    use gpui_kit::{
        AnyWindowHandle, AppContext as _, Bounds, ElementId, Entity, Modifiers, MouseButton,
        Pixels, VisualTestAppContext, WindowAppearance, WindowBounds, WindowOptions, point, px,
        size,
    };
    use image::{Rgba, RgbaImage};
    use tempfile::TempDir;
    use zinne_app::actions::keymap;
    use zinne_app::model::{RunnerGlobal, WorkspaceModel};
    use zinne_app::request::SubTab;
    use zinne_app::response::DockTab;
    use zinne_app::shell::Shell;
    use zinne_app::theme::{apply_theme_for, load_themes};
    use zinne_core::collection::RelPath;
    use zinne_core::model::{
        Auth, AwsSigV4, Body, GraphQl, KeyValue, Message, MessageKind, Method,
    };
    use zinne_history::HistoryHandle;
    use zinne_testserver::TestServer;
    use zinne_workspace::runner::RunnerState;
    use zinne_workspace::runs::Runner;
    use zinne_workspace::settings::{ProxyPref, Settings, ThemeChoice};
    use zinne_workspace::workspace::{CollectionId, RunState, TabId, Workspace};

    /// Same size as the window `main.rs` opens.
    const WIDTH: f32 = 1200.;
    const HEIGHT: f32 = 800.;
    /// Image pixels per window point.
    const SCALE: f32 = 2.;

    const THEMES: [(&str, ThemeChoice, WindowAppearance); 2] = [
        ("mocha", ThemeChoice::Mocha, WindowAppearance::Dark),
        ("latte", ThemeChoice::Latte, WindowAppearance::Light),
    ];

    pub fn run() {
        let tests: &[(&str, fn())] = &[
            ("sidebar_more_menu", sidebar_more_menu),
            (
                "menu_shortcut_matches_highlighted_row",
                menu_shortcut_matches_highlighted_row,
            ),
            ("runner", runner),
            ("graphql_body", graphql_body),
            ("runner_data", runner_data),
            ("timeline_script_requests", timeline_script_requests),
            ("response_body_preview", response_body_preview),
            ("headers_sent_automatically", headers_sent_automatically),
            ("headers_auth_types", headers_auth_types),
            ("websocket", websocket),
            ("graphql_subscription", graphql_subscription),
            ("grpc", grpc),
            ("response_body_events", response_body_events),
            ("response_body_selection", response_body_selection),
            ("response_body_wrap", response_body_wrap),
            ("empty_state_actions", empty_state_actions),
            ("sidebar_footer", sidebar_footer),
            ("request_header", request_header),
            ("left_view_recent", left_view_recent),
            ("env_more_menu", env_more_menu),
            ("menu_cookies", menu_cookies),
            ("runner_failed", runner_failed),
            ("docs_no_request", docs_no_request),
            ("docs_request_empty_response", docs_request_empty_response),
            ("docs_console_empty", docs_console_empty),
            ("docs_response_401", docs_response_401),
            ("docs_main_history", docs_main_history),
            ("docs_history_empty", docs_history_empty),
            ("docs_dock_history", docs_dock_history),
            ("docs_close_tab_dialog", docs_close_tab_dialog),
            ("docs_quit_dialog", docs_quit_dialog),
        ];
        let filter: Vec<String> = std::env::args()
            .skip(1)
            .filter(|a| !a.starts_with('-'))
            .collect();
        let mut failed = 0;
        for &(name, test) in tests {
            if !filter.is_empty() && !filter.iter().any(|f| name.contains(f.as_str())) {
                continue;
            }
            match std::panic::catch_unwind(test) {
                Ok(()) => println!("test {name} ... ok"),
                Err(_) => {
                    println!("test {name} ... FAILED");
                    failed += 1;
                }
            }
        }
        if failed > 0 {
            std::process::exit(1);
        }
    }

    // ---- Setup ----

    struct Setup {
        dir: TempDir,
        cx: VisualTestAppContext,
        window: AnyWindowHandle,
        model: Entity<WorkspaceModel>,
        c: CollectionId,
        /// Keeps the test server, and the HTTP runtime it runs on, alive.
        _server: (TestServer, Arc<Runner>),
        /// Holds the history file of a setup that records sends.
        _history: Option<TempDir>,
    }

    /// As [`open`], with sends recorded in a throwaway history file, so the
    /// Recent list and the dock's History tab have rows.
    fn open_with_history(theme: (ThemeChoice, WindowAppearance)) -> Setup {
        open_opts(theme, |_| {}, true)
    }

    fn open(theme: (ThemeChoice, WindowAppearance), prepare: impl FnOnce(&Path)) -> Setup {
        open_opts(theme, prepare, false)
    }

    /// The shell over a fresh copy of the `sample-api` fixture, with `local`
    /// active and its URLs pointing at a local test server, in `theme`.
    fn open_opts(
        theme: (ThemeChoice, WindowAppearance),
        prepare: impl FnOnce(&Path),
        history: bool,
    ) -> Setup {
        let mut cx = VisualTestAppContext::with_asset_source(
            gpui_kit::platform::current_platform(false),
            Arc::new(gpui_kit::assets::Assets),
        );
        cx.background_executor.allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            load_themes(cx);
            cx.bind_keys(keymap());
            cx.bind_keys(zinne_app::sidebar::key_bindings());
            cx.bind_keys(zinne_app::response::body_view::key_bindings());
            apply_theme_for(theme.0, theme.1, cx);
        });

        let dir = TempDir::new().unwrap();
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../zinne-core/tests/fixtures/sample-api");
        copy_dir(&fixture, dir.path());
        let runner = Arc::new(Runner::new().unwrap());
        let server = runner
            .handle()
            .block_on(zinne_testserver::serve(mock_api()));
        for (rel, url) in [
            ("collection.toml", "https://api.example.com"),
            ("environments/local.toml", "http://localhost:8080"),
        ] {
            let path = dir.path().join(rel);
            let text = fs::read_to_string(&path).unwrap();
            fs::write(&path, text.replace(url, &server.base_url)).unwrap();
        }
        prepare(dir.path());
        cx.update(|cx| cx.set_global(RunnerGlobal(Arc::clone(&runner))));

        let mut settings = Settings::default();
        settings.http.proxy = ProxyPref::Off;
        // The shell applies the settings' theme when it opens.
        settings.theme = theme.0;
        let mut ws = Workspace::new(settings);
        let history_dir = history.then(|| TempDir::new().unwrap());
        if let Some(h) = &history_dir {
            ws.set_history(HistoryHandle::new(h.path().join("history.sqlite")));
        }
        let c = ws.open_collection(dir.path()).unwrap();
        ws.set_active_env(c, Some("local".to_string()));
        let model = cx.update(|cx| cx.new(|_| WorkspaceModel::new(ws, None)));
        let shell_model = model.clone();
        // Never shown, so it can't flash on screen or take focus; with no
        // screen AppKit also renders it at 2x on any display.
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(-10000.), px(-10000.)),
                size: size(px(WIDTH), px(HEIGHT)),
            })),
            focus: false,
            show: false,
            ..Default::default()
        };
        let window = cx
            .update(|cx| {
                cx.open_window(options, move |window, cx| {
                    let shell = cx.new(|cx| Shell::new(shell_model, window, cx));
                    cx.new(|cx| Root::new(shell, window, cx))
                })
            })
            .unwrap()
            .into();
        let mut s = Setup {
            dir,
            cx,
            window,
            model,
            c,
            _server: (server, runner),
            _history: history_dir,
        };
        settle(&mut s);
        s
    }

    /// The shell in the window.
    fn shell(s: &mut Setup) -> Entity<Shell> {
        s.cx.update_window(s.window, |root, _, cx| {
            root.downcast::<Root>()
                .unwrap()
                .read(cx)
                .view()
                .clone()
                .downcast::<Shell>()
                .unwrap()
        })
        .unwrap()
    }

    /// Open the request at `path` in a tab.
    fn open_request(s: &mut Setup, path: &str) -> TabId {
        let (c, model) = (s.c, s.model.clone());
        let t = s.cx.update(|cx| {
            model.update(cx, |m, cx| {
                let t = m.ws.open_request(c, &RelPath::from(path)).unwrap();
                cx.notify();
                t
            })
        });
        settle(s);
        t
    }

    /// Send tab `t` and wait for its response.
    fn send_and_wait(s: &mut Setup, t: TabId) {
        let model = s.model.clone();
        s.cx.update(|cx| model.update(cx, |m, cx| m.send(t, cx)));
        wait_until(s, "response", |s| {
            s.cx.update(|cx| matches!(model.read(cx).ws.tab(t).unwrap().run, RunState::Done(_)))
        });
        settle(s);
    }

    /// Let springs, fades and dialog animations come to rest.
    fn rest(s: &mut Setup) {
        for _ in 0..3 {
            s.cx.advance_clock(Duration::from_secs(1));
            settle(s);
        }
    }

    /// Give tab `t` an unsaved edit and the URL field the focus, so the
    /// shell's keys reach it.
    fn edit_and_focus(s: &mut Setup, t: TabId) {
        let model = s.model.clone();
        s.cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.ws.update_draft(t, |r| r.url.push_str("?page=2"));
                cx.notify();
            })
        });
        let shell = shell(s);
        s.cx.update_window(s.window, |_, window, cx| {
            let bar = shell.read(cx).url_bar().clone();
            bar.update(cx, |bar, cx| bar.focus_url(window, cx));
        })
        .unwrap();
        settle(s);
        let dirty =
            s.cx.update(|cx| model.read(cx).ws.tab(t).unwrap().is_dirty());
        assert!(dirty, "the tab must have unsaved edits");
    }

    /// Answers every request with 200 and a small JSON body, so the
    /// fixture's requests (`/auth/login`, `/users/{{id}}`, …) all pass.
    /// A path ending in `.png` gets a 160 × 100 red PNG instead.
    fn mock_api() -> axum::Router {
        use axum::response::IntoResponse as _;
        axum::Router::new()
            .merge(zinne_testserver::websocket_routes())
            .merge(zinne_testserver::event_stream_routes())
            .merge(
                zinne_testserver::grpc::routes(zinne_testserver::grpc::Reflection::Both)
                    .reset_fallback(),
            )
            .fallback(|uri: axum::http::Uri| async move {
                let path = uri.path_and_query().map_or("/", |p| p.as_str()).to_string();
                let json = (axum::http::header::CONTENT_TYPE, "application/json");
                if path == "/graphql" {
                    let schema = zinne_testserver::introspection_response("").to_string();
                    return ([json], schema.into_bytes()).into_response();
                }
                if path.ends_with(".png") {
                    return ([(axum::http::header::CONTENT_TYPE, "image/png")], red_png())
                        .into_response();
                }
                if path.starts_with("/status/401") {
                    return (
                        axum::http::StatusCode::UNAUTHORIZED,
                        [json],
                        br#"{"error":"unauthorized"}"#.to_vec(),
                    )
                        .into_response();
                }
                (
                    [json],
                    format!(r#"{{"path":"{path}","access_token":"t0k3n"}}"#).into_bytes(),
                )
                    .into_response()
            })
    }

    const RED: Rgba<u8> = Rgba([220, 20, 20, 255]);

    fn red_png() -> Vec<u8> {
        let mut out = Vec::new();
        RgbaImage::from_pixel(160, 100, RED)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn copy_dir(from: &Path, to: &Path) {
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                fs::create_dir_all(&target).unwrap();
                copy_dir(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), &target).unwrap();
            }
        }
    }

    // ---- Driving ----

    /// Run pending work and draw a fresh frame.
    fn settle(s: &mut Setup) {
        s.cx.run_until_parked();
        s.cx.update_window(s.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        s.cx.run_until_parked();
    }

    /// Click the centre of the element with this id, as laid out in the
    /// last frame. No coordinates to measure, and no OS input events.
    fn click(s: &mut Setup, id: impl Into<ElementId>) {
        let id = id.into();
        s.cx.update_window(s.window, |_, window, cx| window.click(id, cx))
            .unwrap();
        s.cx.run_until_parked();
    }

    /// Move the pointer over the element with this id. Tooltips then need
    /// `s.cx.advance_clock(...)` past their delay.
    #[allow(dead_code)]
    fn hover(s: &mut Setup, id: impl Into<ElementId>) {
        let id = id.into();
        s.cx.update_window(s.window, |_, window, cx| window.hover(id, cx))
            .unwrap();
        s.cx.run_until_parked();
    }

    /// Press keys, e.g. `"cmd-shift-p"` or `"down"`, through GPUI's keymap.
    fn keys(s: &mut Setup, keystrokes: &str) {
        s.cx.simulate_keystrokes(s.window, keystrokes);
    }

    /// The element with this id in a fresh frame, if it is painted.
    fn find(s: &mut Setup, id: impl Into<ElementId>) -> Option<ElementSnapshot> {
        let id = id.into();
        settle(s);
        s.cx.update_window(s.window, |_, window, _| window.try_find(id))
            .unwrap()
    }

    /// Poll until `cond` holds (5 s cap). HTTP runs on a real runtime, so
    /// this waits in real time.
    fn wait_until(s: &mut Setup, what: &str, mut cond: impl FnMut(&mut Setup) -> bool) {
        let start = Instant::now();
        loop {
            s.cx.run_until_parked();
            if cond(s) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out: {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn open_runner(s: &mut Setup, folder: &str) -> TabId {
        let (c, folder) = (s.c, RelPath::from(folder));
        let t =
            s.cx.update(|cx| s.model.update(cx, |m, cx| m.open_runner(c, folder, cx)));
        settle(s);
        t
    }

    fn wait_run_done(s: &mut Setup, t: TabId) {
        let model = s.model.clone();
        wait_until(s, "run finished", |s| {
            s.cx.update(|cx| {
                matches!(
                    model.read(cx).ws.runner(t).unwrap().state,
                    RunnerState::Done { .. }
                )
            })
        });
    }

    // ---- Pixels ----

    /// Save a screenshot as `target/zinne-visual/<name>.png`, and with
    /// `ZINNE_DOCS_SHOTS=1` as `docs/mockups/screenshots/<docs>.png` too.
    fn shot(s: &mut Setup, name: &str, docs: Option<&str>) -> RgbaImage {
        settle(s);
        let img = s.cx.capture_screenshot(s.window).unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let path = root.join(format!("target/zinne-visual/{name}.png"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        img.save(&path).unwrap();
        println!("  {}", path.canonicalize().unwrap().display());
        if let Some(docs) = docs
            && std::env::var_os("ZINNE_DOCS_SHOTS").is_some()
        {
            let path = root.join(format!("docs/mockups/screenshots/{docs}.png"));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            img.save(&path).unwrap();
            println!("  {}", path.canonicalize().unwrap().display());
        }
        img
    }

    /// Number of pixels that differ between two shots of the same size.
    fn changed(a: &RgbaImage, b: &RgbaImage) -> usize {
        assert_eq!(a.dimensions(), b.dimensions());
        a.pixels().zip(b.pixels()).filter(|(p, q)| p != q).count()
    }

    /// Image pixel box `(x0, y0, x1, y1)`, exclusive end, for window bounds.
    fn px_box(b: Bounds<Pixels>) -> (u32, u32, u32, u32) {
        let f = |v: Pixels| (f32::from(v) * SCALE).round() as u32;
        (f(b.left()), f(b.top()), f(b.right()), f(b.bottom()))
    }

    fn distance(a: Rgba<u8>, b: Rgba<u8>) -> u32 {
        (0..3).map(|i| a[i].abs_diff(b[i]) as u32).sum()
    }

    /// The text colour in a box: the pixel furthest from `background`.
    /// Works for light text on dark and dark text on light. Antialiasing
    /// makes it a little weaker than the true colour, so compare samples
    /// with each other, not with theme hex values.
    fn ink(
        img: &RgbaImage,
        (x0, y0, x1, y1): (u32, u32, u32, u32),
        background: Rgba<u8>,
    ) -> Rgba<u8> {
        let mut best = (0, background);
        for y in y0..y1 {
            for x in x0..x1 {
                let p = *img.get_pixel(x, y);
                let d = distance(p, background);
                if d > best.0 {
                    best = (d, p);
                }
            }
        }
        best.1
    }

    fn hex(p: Rgba<u8>) -> String {
        format!("#{:02x}{:02x}{:02x}", p[0], p[1], p[2])
    }

    // ---- Checks ----

    /// With a collection open and no tab, the main area lists the ways to
    /// start under its title.
    fn empty_state_actions() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let title = find(&mut s, "empty-request").expect("empty state").bounds();
            let first = find(&mut s, ("empty-action", 0usize))
                .expect("action rows")
                .bounds();
            assert!(first.top() > title.top(), "{title:?} {first:?}");
            shot(&mut s, &format!("empty-actions-{name}"), None);
        }
    }

    /// The GraphQL body: a highlighted query, variables with and without a
    /// mistake, and beside a response.
    fn graphql_body() {
        const QUERY: &str = "# Users, one page at a time\nquery Users($limit: Int = 10, $role: Role!) {\n  people: users(limit: $limit, role: $role, by: \"name\") @include(if: true) {\n    ...Row\n    posts(first: 3, kind: NEWS) { title }\n  }\n}\n\nfragment Row on User {\n  id\n  name\n}";
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let t = open_request(&mut s, "auth/login.toml");
            let model = s.model.clone();
            let set = |s: &mut Setup, variables: &str| {
                s.cx.update(|cx| {
                    model.update(cx, |m, cx| {
                        m.ws.update_draft(t, |r| {
                            r.body = Body::GraphQl(Box::new(GraphQl {
                                query: QUERY.into(),
                                variables: variables.into(),
                                operation: "Users".into(),
                                connection: String::new(),
                            }))
                        });
                        cx.notify();
                    })
                });
                settle(s);
                rest(s);
            };
            set(&mut s, "{\n  \"limit\": 5,\n  \"role\": \"ADMIN\"\n}");
            let shell = shell(&mut s);
            s.cx.update_window(s.window, |_, _, cx| {
                let editor = shell.read(cx).request_editor().clone();
                editor.update(cx, |e, cx| e.select(SubTab::Body, cx));
            })
            .unwrap();
            rest(&mut s);
            let query = find(&mut s, "graphql-query").expect("query").bounds();
            let variables = find(&mut s, "graphql-variables")
                .expect("variables")
                .bounds();
            let operation = find(&mut s, "graphql-operation")
                .expect("operation")
                .bounds();
            let schema = find(&mut s, "graphql-schema").expect("schema").bounds();
            assert!(schema.bottom() < query.top(), "{schema:?} {query:?}");
            assert!(query.bottom() < variables.top(), "{query:?} {variables:?}");
            assert!(variables.bottom() < operation.top());
            assert!(find(&mut s, "graphql-variables-error").is_none());
            shot(&mut s, &format!("graphql-{name}"), None);

            set(&mut s, "{\n  \"limit\": ,\n}");
            assert!(find(&mut s, "graphql-variables-error").is_some());
            shot(&mut s, &format!("graphql-invalid-{name}"), None);

            set(&mut s, "{\"limit\": 5}");
            // The mock answers other paths with JSON that isn't GraphQL.
            click(&mut s, "graphql-schema-fetch");
            wait_until(&mut s, "error", |s| {
                find(s, "graphql-schema-error").is_some()
            });
            shot(&mut s, &format!("graphql-schema-error-{name}"), None);
            s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.ws.update_draft(t, |r| r.url = "{{baseUrl}}/graphql".into());
                    cx.notify();
                })
            });
            settle(&mut s);
            click(&mut s, "graphql-schema-fetch");
            wait_until(&mut s, "schema", |s| {
                find(s, "graphql-schema-status")
                    .is_some_and(|e| e.label() == Some("Schema: 4 types · fetched just now"))
            });
            send_and_wait(&mut s, t);
            shot(&mut s, &format!("graphql-sent-{name}"), None);

            s.cx.update_window(s.window, |_, window, cx| {
                window.within("graphql-schema-browse").click("button", cx)
            })
            .unwrap();
            rest(&mut s);
            shot(&mut s, &format!("graphql-browse-{name}"), None);
            click(&mut s, ("schema-line", 1usize));
            click(&mut s, ("schema-line", 1usize));
            rest(&mut s);
            shot(&mut s, &format!("graphql-browse-field-{name}"), None);
            keys(&mut s, "escape");
            rest(&mut s);

            // Suggestions, and the docs of the name under the pointer.
            s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.ws.update_draft(t, |r| r.body = Body::GraphQl(Box::default()));
                    cx.notify();
                })
            });
            settle(&mut s);
            click(&mut s, "graphql-query");
            s.cx.simulate_input(s.window, "{ users(limit: 5) { id } u");
            wait_until(&mut s, "suggestions", |s| {
                find(s, "completion-menu").is_some()
            });
            shot(&mut s, &format!("graphql-suggest-{name}"), None);
            keys(&mut s, "escape");
            rest(&mut s);
            assert!(find(&mut s, "completion-menu").is_none());
            let query = find(&mut s, "graphql-query").expect("query").bounds();
            // `users`, on the first line.
            let at = query.origin + gpui_kit::point(gpui_kit::px(75.), gpui_kit::px(16.));
            s.cx.simulate_mouse_move(s.window, at, None, Modifiers::none());
            std::thread::sleep(std::time::Duration::from_millis(200));
            settle(&mut s);
            rest(&mut s);
            shot(&mut s, &format!("graphql-hover-{name}"), None);

            // An error under the pointer, and a warning below it.
            s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.ws.update_draft(t, |r| {
                        r.body = Body::GraphQl(Box::new(GraphQl {
                            query: "query ($n: Int) { usres(limit: 5) { id }\n  users(limt: 5) { id }\n}"
                                .into(),
                            ..GraphQl::default()
}))
                    });
                    cx.notify();
                })
            });
            settle(&mut s);
            let at = query.origin + gpui_kit::point(gpui_kit::px(215.), gpui_kit::px(16.));
            s.cx.simulate_mouse_move(s.window, at, None, Modifiers::none());
            rest(&mut s);
            assert!(find(&mut s, "graphql-query-problem").is_some());
            shot(&mut s, &format!("graphql-problem-{name}"), None);
        }
    }

    /// The footer under the sidebar: the problems chip and its popover, and
    /// the settings menu.
    fn sidebar_footer() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let footer = find(&mut s, "sidebar-footer").expect("footer").bounds();
            let rows = find(&mut s, "sidebar").expect("sidebar").bounds();
            assert!(
                footer.top() >= rows.bottom() - gpui_kit::px(1.),
                "{rows:?} {footer:?}"
            );
            let closed = shot(&mut s, &format!("footer-{name}"), None);
            click(&mut s, "problems-chip");
            let popover = shot(&mut s, &format!("footer-problems-{name}"), None);
            assert!(changed(&closed, &popover) > 1000, "the chip opened nothing");
            keys(&mut s, "escape");
            click(&mut s, "footer-settings");
            let menu = shot(&mut s, &format!("footer-menu-{name}"), None);
            assert!(
                changed(&closed, &menu) > 1000,
                "the settings button opened nothing"
            );
        }
    }

    /// The row above the URL bar: breadcrumb, Save and ⋯, clean and then
    /// edited, at the default window with the response on the right.
    fn request_header() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let (c, model) = (s.c, s.model.clone());
            let t = s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    let t =
                        m.ws.open_request(c, &RelPath::from("users/get-by-id.toml"))
                            .unwrap();
                    cx.notify();
                    t
                })
            });
            settle(&mut s);
            let header = find(&mut s, "request-header").expect("header row").bounds();
            let more = find(&mut s, "request-more").expect("⋯ button").bounds();
            assert!(more.right() <= header.right(), "{header:?} {more:?}");
            shot(&mut s, &format!("request-header-{name}"), None);
            s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.ws.update_draft(t, |r| r.url.push_str("?page=2"));
                    cx.notify();
                })
            });
            settle(&mut s);
            shot(&mut s, &format!("request-header-edited-{name}"), None);
        }
    }

    /// The left column on Recent, beside a request tab whose sub-tab row
    /// (ending in "Asserts") fits at the default window.
    fn left_view_recent() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let (c, model) = (s.c, s.model.clone());
            s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.ws.open_request(c, &RelPath::from("auth/login.toml"))
                        .unwrap();
                    cx.notify();
                })
            });
            settle(&mut s);
            click(&mut s, "left-view-recent");
            settle(&mut s);
            assert!(find(&mut s, "history-panel").is_some(), "Recent shows");
            assert!(find(&mut s, "sidebar").is_none(), "the tree is replaced");
            shot(&mut s, &format!("left-view-recent-{name}"), None);
        }
    }

    /// The environment details menu: values with the secret masked, and the
    /// ways to edit them.
    fn env_more_menu() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let before = shot(&mut s, &format!("env-more-closed-{name}"), None);
            click(&mut s, "env-more");
            let menu = find(&mut s, "popup-menu").expect("menu open").bounds();
            // The window is 1200 points wide.
            assert!(menu.right() <= gpui_kit::px(1200.), "{menu:?}");
            let after = shot(&mut s, &format!("env-more-{name}"), None);
            assert!(changed(&before, &after) > 1000, "the menu didn't open");
        }
    }

    /// The cookies dialog, empty, with cookies, and with one being changed.
    fn menu_cookies() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            open_request(&mut s, "auth/login.toml");
            let shell = shell(&mut s);
            let show = |s: &mut Setup| {
                s.cx.update_window(s.window, |_, window, cx| {
                    window.close_all_dialogs(cx);
                    window.dispatch_action(Box::new(zinne_app::actions::ShowCookies), cx)
                })
                .unwrap();
                rest(s);
                assert!(s.cx.update(|cx| shell.read(cx).cookies().is_some()));
            };
            show(&mut s);
            shot(&mut s, &format!("cookies-empty-{name}"), None);
            let cookie = |name: &str, value: &str, domain: &str| zinne_http::CookieInfo {
                name: name.into(),
                value: value.into(),
                domain: domain.into(),
                path: "/".into(),
                ..Default::default()
            };
            let long = "eyJhbGciOiJIUzI1NiJ9.".repeat(9);
            let cookies = [
                zinne_http::CookieInfo {
                    subdomains: true,
                    secure: true,
                    http_only: true,
                    expires: Some(4_102_444_800),
                    ..cookie("session", &long, "example.com")
                },
                cookie("theme", "dark", "api.example.com"),
                zinne_http::CookieInfo {
                    path: "/users".into(),
                    ..cookie("csrf", "f3a9", "localhost")
                },
            ];
            s.cx.update(|cx| {
                let engine = &s.model.read(cx).ws.collection(s.c).unwrap().engine;
                for cookie in &cookies {
                    engine.set_cookie(cookie, None).unwrap();
                }
            });
            show(&mut s);
            shot(&mut s, &format!("cookies-list-{name}"), None);
            click(&mut s, ("cookie", 1usize));
            rest(&mut s);
            assert!(find(&mut s, "cookie-form").is_some());
            shot(&mut s, &format!("cookies-form-{name}"), None);
        }
    }

    // ---- Docs screenshots (docs/mockups/screenshots/) ----
    // Each writes its image only with ZINNE_DOCS_SHOTS=1.

    /// No tab open: the empty state with its ways to start.
    fn docs_no_request() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            assert!(find(&mut s, "empty-request").is_some());
            shot(
                &mut s,
                &format!("docs-no-request-{name}"),
                Some(&format!("{name}/no-request")),
            );
        }
    }

    /// A request open, nothing sent yet.
    fn docs_request_empty_response() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            open_request(&mut s, "users/list.toml");
            assert!(find(&mut s, "response-empty").is_some());
            shot(
                &mut s,
                &format!("docs-request-empty-response-{name}"),
                Some(&format!("{name}/request-empty-response")),
            );
        }
    }

    /// The Console tab before anything has logged.
    fn docs_console_empty() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            open_request(&mut s, "users/list.toml");
            let dock = shell(&mut s).update(&mut s.cx, |sh, _| sh.response_dock().clone());
            dock.update(&mut s.cx, |d, cx| d.select(DockTab::Console, cx));
            rest(&mut s);
            shot(
                &mut s,
                &format!("docs-console-empty-{name}"),
                Some(&format!("{name}/console-empty")),
            );
        }
    }

    /// A 401 response.
    fn docs_response_401() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let t = open_request(&mut s, "auth/me.toml");
            let model = s.model.clone();
            s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.ws.update_draft(t, |r| r.url = "{{baseUrl}}/status/401".into());
                    cx.notify();
                })
            });
            send_and_wait(&mut s, t);
            let status = find(&mut s, "response-status")
                .expect("status")
                .label()
                .unwrap_or_default()
                .to_string();
            assert!(status.starts_with("401"), "{status}");
            rest(&mut s);
            shot(
                &mut s,
                &format!("docs-response-401-{name}"),
                Some(&format!("{name}/response-401")),
            );
        }
    }

    /// The main window after a few sends, with the sidebar on Recent.
    fn docs_main_history() {
        for (name, choice, appearance) in THEMES {
            let mut s = open_with_history((choice, appearance));
            for path in ["auth/login.toml", "users/list.toml", "users/get-by-id.toml"] {
                let t = open_request(&mut s, path);
                send_and_wait(&mut s, t);
            }
            click(&mut s, "left-view-recent");
            wait_until(&mut s, "Recent rows", |s| {
                find(s, ("global-history-row", 2usize)).is_some()
            });
            rest(&mut s);
            shot(
                &mut s,
                &format!("docs-main-history-{name}"),
                Some(&format!("{name}/main-history")),
            );
        }
    }

    /// Recent with nothing sent yet.
    fn docs_history_empty() {
        for (name, choice, appearance) in THEMES {
            let mut s = open_with_history((choice, appearance));
            click(&mut s, "left-view-recent");
            assert!(find(&mut s, "history-panel").is_some());
            rest(&mut s);
            shot(
                &mut s,
                &format!("docs-history-empty-{name}"),
                Some(&format!("{name}/history-empty")),
            );
        }
    }

    /// The dock's History tab after two sends, the older one selected.
    fn docs_dock_history() {
        for (name, choice, appearance) in THEMES {
            let mut s = open_with_history((choice, appearance));
            let t = open_request(&mut s, "users/list.toml");
            send_and_wait(&mut s, t);
            send_and_wait(&mut s, t);
            let dock = shell(&mut s).update(&mut s.cx, |sh, _| sh.response_dock().clone());
            dock.update(&mut s.cx, |d, cx| d.select(DockTab::History, cx));
            wait_until(&mut s, "History rows", |s| {
                find(s, ("history-row", 1usize)).is_some()
            });
            click(&mut s, ("history-row", 1usize));
            rest(&mut s);
            shot(
                &mut s,
                &format!("docs-dock-history-{name}"),
                Some(&format!("{name}/dock-history")),
            );
        }
    }

    /// Closing a tab with unsaved edits asks first.
    fn docs_close_tab_dialog() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let t = open_request(&mut s, "users/list.toml");
            edit_and_focus(&mut s, t);
            let before = shot(&mut s, &format!("docs-close-tab-before-{name}"), None);
            keys(&mut s, "secondary-w");
            rest(&mut s);
            let after = shot(
                &mut s,
                &format!("docs-close-tab-dialog-{name}"),
                Some(&format!("{name}/close-tab-dialog")),
            );
            assert!(changed(&before, &after) > 1000, "no dialog opened");
            let open = s.cx.update(|cx| s.model.read(cx).ws.tab(t).is_some());
            assert!(open, "the tab stays open until the dialog is answered");
        }
    }

    /// Quitting with unsaved edits asks first.
    fn docs_quit_dialog() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let t = open_request(&mut s, "users/list.toml");
            edit_and_focus(&mut s, t);
            keys(&mut s, "secondary-q");
            rest(&mut s);
            assert!(
                find(&mut s, "quit-discard").is_some(),
                "the quit dialog shows"
            );
            shot(
                &mut s,
                &format!("docs-quit-dialog-{name}"),
                Some(&format!("{name}/quit-dialog")),
            );
        }
    }

    /// Clicking the sidebar's "…" button opens its menu.
    fn sidebar_more_menu() {
        let mut s = open((ThemeChoice::Mocha, WindowAppearance::Dark), |_| {});
        let before = shot(&mut s, "sidebar-closed", None);
        click(&mut s, "sidebar-more");
        let after = shot(&mut s, "sidebar-more-menu", None);
        assert!(
            changed(&before, &after) > 1000,
            "clicking the \"…\" button changed nothing"
        );
    }

    /// On the highlighted New menu row the shortcut (⌘N) is drawn in the row's
    /// text colour, not the muted grey that is too faint on the accent
    /// (the "Zinne patch" in vendor/gpui-component's popup menu).
    fn menu_shortcut_matches_highlighted_row() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            click(&mut s, "sidebar-new-menu");
            keys(&mut s, "down");
            let menu = find(&mut s, "popup-menu").expect("menu open").bounds();
            let img = shot(&mut s, &format!("menu-highlight-{name}"), None);
            let (x0, y0, x1, y1) = px_box(menu);
            let menu_bg = *img.get_pixel(x0 + 6, y0 + 6);

            // The highlighted row: the first run of rows whose left edge,
            // just inside the menu, isn't the menu background.
            let probe = x0 + 8;
            let mut rows = (y0 + 4..y1 - 4)
                .skip_while(|&y| distance(*img.get_pixel(probe, y), menu_bg) < 12)
                .take_while(|&y| distance(*img.get_pixel(probe, y), menu_bg) >= 12);
            let top = rows.next().expect("a highlighted row");
            let bottom = rows.last().unwrap_or(top) + 1;
            assert!(
                bottom - top > 20,
                "highlight band too thin: {top}..{bottom}"
            );
            let row_bg = *img.get_pixel(probe, (top + bottom) / 2);

            let w = x1 - x0;
            let label = ink(&img, (x0 + 8, top, x0 + w / 2, bottom), row_bg);
            let key = ink(&img, (x1 - w / 4, top, x1 - 8, bottom), row_bg);
            println!(
                "  {name}: row {} label {} shortcut {}",
                hex(row_bg),
                hex(label),
                hex(key)
            );
            assert!(
                distance(label, key) < 60,
                "{name}: shortcut {} is not the row's text colour {}",
                hex(key),
                hex(label)
            );
        }
    }

    /// The runner over the `auth` folder, finished, with a row clicked.
    fn runner() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let t = open_runner(&mut s, "auth");
            click(&mut s, "runner-run");
            wait_run_done(&mut s, t);
            assert!(find(&mut s, ("runner-row", 2usize)).is_some(), "three rows");
            click(&mut s, ("runner-row", 0usize));
            let img = shot(
                &mut s,
                &format!("runner-{name}"),
                Some(&format!("{name}/runner")),
            );
            assert_eq!(
                img.dimensions(),
                ((WIDTH * SCALE) as u32, (HEIGHT * SCALE) as u32)
            );
        }
    }

    /// A run with a failure: the summary's first line is drawn in a
    /// different colour from the header above it; then the Failed filter.
    fn runner_failed() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |root| {
                fs::create_dir_all(root.join("checks")).unwrap();
                // The mock API answers 200, so this assert fails.
                fs::write(
                    root.join("checks/fail.toml"),
                    "name = \"Fail\"\nurl = \"{{baseUrl}}/x\"\n\n\
                     [[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 404\n",
                )
                .unwrap();
                fs::copy(root.join("users/list.toml"), root.join("checks/list.toml")).unwrap();
            });
            let t = open_runner(&mut s, "checks");
            click(&mut s, "runner-run");
            wait_run_done(&mut s, t);
            let summary = find(&mut s, "runner-summary").expect("summary").bounds();
            let header = find(&mut s, "runner-header").expect("header").bounds();
            let img = shot(&mut s, &format!("runner-failed-{name}"), None);
            let (x0, y0, x1, _) = px_box(summary);
            let background = *img.get_pixel(x0.saturating_sub(4), y0 + 2);
            // The first line only: about one line of text high.
            let failed_ink = ink(&img, (x0, y0, x1, y0 + 36), background);
            let header_ink = ink(&img, px_box(header), background);
            println!(
                "  {name}: summary {} header {}",
                hex(failed_ink),
                hex(header_ink)
            );
            assert!(
                distance(failed_ink, header_ink) > 60,
                "{name}: the failed summary isn't marked: {} vs {}",
                hex(failed_ink),
                hex(header_ink)
            );
            click(&mut s, "runner-filter-failed");
            shot(&mut s, &format!("runner-failed-only-{name}"), None);
        }
    }

    /// The Timeline of a request whose pre-request script made two calls:
    /// one answered, one that failed.
    /// The JSON filter over a response, then a PNG response drawn in the
    /// Body tab.
    fn response_body_preview() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let (c, model) = (s.c, s.model.clone());
            let t = s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    let t =
                        m.ws.open_request(c, &RelPath::from("auth/login.toml"))
                            .unwrap();
                    cx.notify();
                    t
                })
            });
            settle(&mut s);
            let send = |s: &mut Setup| {
                s.cx.update(|cx| model.update(cx, |m, cx| m.send(t, cx)));
                wait_until(s, "response", |s| {
                    s.cx.update(|cx| {
                        matches!(model.read(cx).ws.tab(t).unwrap().run, RunState::Done(_))
                    })
                });
                settle(s);
            };
            send(&mut s);

            click(&mut s, "body-filter");
            s.cx.simulate_input(s.window, "access_token");
            wait_until(&mut s, "filter result", |s| {
                find(s, "filter-status")
                    .and_then(|e| e.label().map(|l| l.to_string()))
                    .as_deref()
                    == Some("1 match")
            });
            shot(&mut s, &format!("body-filter-{name}"), None);

            s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.ws.update_draft(t, |r| {
                        r.method = zinne_core::model::Method::Get;
                        r.url = "{{baseUrl}}/logo.png".to_string();
                        r.body = Default::default();
                    });
                    cx.notify();
                })
            });
            settle(&mut s);
            send(&mut s);
            assert!(find(&mut s, "body-image-caption").is_some(), "caption");
            assert!(
                find(&mut s, "body-filter").is_none(),
                "no filter on an image"
            );
            let image = find(&mut s, "body-image").expect("image").bounds();
            let img = shot(&mut s, &format!("body-image-{name}"), None);
            let (l, t, r, b) = px_box(image);
            let centre = *img.get_pixel((l + r) / 2, (t + b) / 2);
            assert!(distance(centre, RED) < 30, "centre is {}", hex(centre));
        }
    }

    /// Drag over response rows with a search match in them, copy, then ⌘A.
    fn response_body_selection() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let (c, model) = (s.c, s.model.clone());
            let t = s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    let t =
                        m.ws.open_request(c, &RelPath::from("auth/login.toml"))
                            .unwrap();
                    cx.notify();
                    t
                })
            });
            settle(&mut s);
            s.cx.update(|cx| model.update(cx, |m, cx| m.send(t, cx)));
            wait_until(&mut s, "response", |s| {
                s.cx.update(|cx| matches!(model.read(cx).ws.tab(t).unwrap().run, RunState::Done(_)))
            });
            settle(&mut s);
            let row = |s: &mut Setup, ix: usize| find(s, ("body-text", ix)).expect("row").bounds();
            // Focus the body, then search, so a match sits under the selection.
            let r3 = row(&mut s, 3);
            s.cx.simulate_click(s.window, r3.center(), Modifiers::none());
            keys(&mut s, "secondary-f");
            s.cx.simulate_input(s.window, "path");
            settle(&mut s);
            let (r1, r2) = (row(&mut s, 1), row(&mut s, 2));
            let before = shot(&mut s, &format!("body-select-before-{name}"), None);
            // Line numbers are drawn, dimmer than the body text beside them.
            let g2 = find(&mut s, ("body-gutter", 2usize))
                .expect("gutter")
                .bounds();
            let bg = before.get_pixel(
                (f32::from(g2.left() - px(4.)) * SCALE) as u32,
                (f32::from(g2.center().y) * SCALE) as u32,
            );
            let (number, text) = (ink(&before, px_box(g2), *bg), ink(&before, px_box(r2), *bg));
            let (dn, dt) = (distance(number, *bg), distance(text, *bg));
            println!("  number ink {dn}, text ink {dt}");
            assert!(dn > 60, "line number drawn ({dn})");
            assert!(dn < dt, "line number dimmer than text ({dn} vs {dt})");
            let from = point(r1.left() + px(1.), r1.center().y);
            let to = point(r2.left() + r2.size.width / 2., r2.center().y);
            s.cx.simulate_mouse_down(s.window, from, MouseButton::Left, Modifiers::none());
            s.cx.simulate_mouse_move(s.window, to, MouseButton::Left, Modifiers::none());
            s.cx.simulate_mouse_up(s.window, to, MouseButton::Left, Modifiers::none());
            let after = shot(&mut s, &format!("body-select-drag-{name}"), None);
            let (l, top, r, b) = px_box(r1);
            let differ = (top..b)
                .flat_map(|y| (l..r).map(move |x| (x, y)))
                .filter(|&(x, y)| before.get_pixel(x, y) != after.get_pixel(x, y))
                .count();
            assert!(
                differ > 100,
                "row 1 shows the selection ({differ} px changed)"
            );
            keys(&mut s, "secondary-c");
            let copied =
                s.cx.read_from_clipboard()
                    .and_then(|c| c.text())
                    .unwrap_or_default();
            println!("  copied: {copied:?}");
            assert!(copied.starts_with("  \"path\""), "{copied:?}");
            keys(&mut s, "secondary-a");
            shot(&mut s, &format!("body-select-all-{name}"), None);
        }
    }

    /// A long response line runs past the panel; it scrolls sideways, then
    /// Wrap breaks it into rows that fit.
    fn response_body_wrap() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |root| {
                let login = root.join("auth/login.toml");
                let text = std::fs::read_to_string(&login).unwrap();
                let long = "account-expiry-reminder-".repeat(12);
                let text = text.replace("/auth/login\"", &format!("/auth/login?note={long}end\""));
                std::fs::write(&login, text).unwrap();
            });
            let (c, model) = (s.c, s.model.clone());
            let t = s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    let t =
                        m.ws.open_request(c, &RelPath::from("auth/login.toml"))
                            .unwrap();
                    cx.notify();
                    t
                })
            });
            settle(&mut s);
            s.cx.update(|cx| model.update(cx, |m, cx| m.send(t, cx)));
            wait_until(&mut s, "response", |s| {
                s.cx.update(|cx| matches!(model.read(cx).ws.tab(t).unwrap().run, RunState::Done(_)))
            });
            settle(&mut s);
            let line = find(&mut s, ("body-text", 1usize)).expect("row 1").bounds();
            let rows = find(&mut s, ("body-row", 0usize)).expect("row 0").bounds();
            println!("  unwrapped row 1: {line:?}");
            shot(&mut s, &format!("body-wrap-off-{name}"), None);
            s.cx.simulate_event(
                s.window,
                gpui_kit::ScrollWheelEvent {
                    position: rows.center(),
                    delta: gpui_kit::ScrollDelta::Pixels(point(px(-400.), px(0.))),
                    modifiers: Modifiers::none(),
                    touch_phase: gpui_kit::TouchPhase::Moved,
                },
            );
            settle(&mut s);
            let scrolled = find(&mut s, ("body-text", 1usize)).expect("row 1").bounds();
            assert!(
                scrolled.left() < line.left(),
                "scrolled sideways: {scrolled:?}"
            );
            shot(&mut s, &format!("body-wrap-scrolled-{name}"), None);
            // ⌥Z with the body focused runs Toggle Word Wrap, which is saved.
            s.cx.simulate_click(s.window, rows.center(), Modifiers::none());
            keys(&mut s, "alt-z");
            assert!(s.cx.update(|cx| model.read(cx).ws.settings().wrap_response));
            settle(&mut s);
            settle(&mut s);
            let wrap = find(&mut s, "body-save").expect("save").bounds();
            let mut ix = 0usize;
            while let Some(row) = find(&mut s, ("body-text", ix)) {
                let b = row.bounds();
                assert!(b.right() <= wrap.right() + px(12.), "row {ix} fits: {b:?}");
                ix += 1;
            }
            println!("  wrapped into {ix} rows");
            assert!(ix > 5, "{ix} rows");
            shot(&mut s, &format!("body-wrap-on-{name}"), None);
        }
    }

    fn timeline_script_requests() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let (c, model) = (s.c, s.model.clone());
            let t = s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    let t = m.ws.open_request(c, &RelPath::from("auth/login.toml")).unwrap();
                    m.ws.update_draft(t, |r| {
                        r.scripts.pre = "pm.sendRequest({url: '{{baseUrl}}/auth/token', method: 'POST', \
                            header: {Authorization: 'Basic c2VjcmV0', 'Content-Type': 'application/json'}}, () => {});\n\
                            pm.sendRequest('http://127.0.0.1:1/down', () => {});"
                            .to_string();
                    });
                    cx.notify();
                    t
                })
            });
            settle(&mut s);
            s.cx.update(|cx| model.update(cx, |m, cx| m.send(t, cx)));
            wait_until(&mut s, "response", |s| {
                s.cx.update(|cx| matches!(model.read(cx).ws.tab(t).unwrap().run, RunState::Done(_)))
            });
            // The Timeline tab of the docked response dock.
            let timeline = DockTab::ALL
                .iter()
                .position(|t| *t == DockTab::Timeline)
                .unwrap();
            s.cx.update_window(s.window, |_, window, cx| {
                window.within("dock-tabs").click(timeline, cx)
            })
            .unwrap();
            // Let the tab indicator's spring come to rest under Timeline.
            for _ in 0..3 {
                s.cx.advance_clock(Duration::from_secs(1));
                settle(&mut s);
            }
            assert!(find(&mut s, ("script-request", 1usize)).is_some(), "rows");
            shot(&mut s, &format!("timeline-script-requests-{name}"), None);
        }
    }

    /// The Headers tab's "Sent automatically" section: an inherited header,
    /// the auth and body headers, and the default User-Agent struck through
    /// under an own `User-Agent`.
    fn headers_sent_automatically() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let (c, model) = (s.c, s.model.clone());
            s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    let t =
                        m.ws.open_request(c, &RelPath::from("auth/login.toml"))
                            .unwrap();
                    m.ws.update_draft(t, |r| {
                        r.auth = Auth::Bearer {
                            token: "{{token}}".into(),
                        };
                        r.headers = vec![KeyValue {
                            name: "User-Agent".into(),
                            value: "curl/8.7.1".into(),
                            enabled: true,
                        }];
                    });
                    cx.notify();
                })
            });
            settle(&mut s);
            let headers = SubTab::ALL
                .iter()
                .position(|t| *t == SubTab::Headers)
                .unwrap();
            s.cx.update_window(s.window, |_, window, cx| {
                window.within("request-subtabs").click(headers, cx)
            })
            .unwrap();
            for _ in 0..3 {
                s.cx.advance_clock(Duration::from_secs(1));
                settle(&mut s);
            }
            assert!(find(&mut s, "auto-headers-heading").is_some(), "heading");
            let last = (0..8)
                .rev()
                .find_map(|ix| find(&mut s, ("auto-header", ix as usize)))
                .expect("rows");
            assert_eq!(
                last.label(),
                Some(
                    format!(
                        "User-Agent: {} (Zinne default, overridden)",
                        zinne_http::DEFAULT_USER_AGENT
                    )
                    .as_str()
                )
            );
            shot(&mut s, &format!("headers-sent-automatically-{name}"), None);
        }
    }

    /// A GraphQL subscription with its connection params, and its results.
    fn graphql_subscription() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let t = open_request(&mut s, "auth/login.toml");
            let model = s.model.clone();
            s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.ws.update_draft(t, |r| {
                        r.url = "{{baseUrl}}/ws/graphql".into();
                        r.body = Body::GraphQl(Box::new(GraphQl {
                            query: "subscription Orders($room: ID!) {\n  orderAdded(room: $room) {\n    id\n    total\n  }\n}".into(),
                            variables: "{\"room\": \"attic\"}".into(),
                            connection: "{\n  \"authorization\": \"Bearer {{token}}\"\n}".into(),
                            ..GraphQl::default()
                        }));
                    });
                    cx.notify();
                })
            });
            let shell = shell(&mut s);
            s.cx.update_window(s.window, |_, _, cx| {
                let editor = shell.read(cx).request_editor().clone();
                editor.update(cx, |e, cx| e.select(SubTab::Body, cx));
            })
            .unwrap();
            rest(&mut s);
            assert!(find(&mut s, "graphql-connection").is_some());
            shot(&mut s, &format!("subscription-idle-{name}"), None);
            send_and_wait(&mut s, t);
            wait_until(&mut s, "end", |s| {
                !s.cx
                    .update(|cx| model.read(cx).ws.tab(t).unwrap().ws.is_connected())
            });
            click(&mut s, ("ws-row", 4usize));
            rest(&mut s);
            shot(&mut s, &format!("subscription-done-{name}"), None);
        }
    }

    /// An event stream while it runs, and after, with an event open.
    fn response_body_events() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let t = open_request(&mut s, "auth/login.toml");
            let model = s.model.clone();
            s.cx.update(|cx| {
                model.update(cx, |m, cx| {
                    m.ws.update_draft(t, |r| {
                        r.url = "{{baseUrl}}/sse/quiet".into();
                    });
                    m.send(t, cx);
                })
            });
            wait_until(&mut s, "events", |s| {
                s.cx.update(|cx| model.read(cx).ws.tab(t).unwrap().ws.log.messages() == 8)
            });
            rest(&mut s);
            shot(&mut s, &format!("events-live-{name}"), None);
            s.cx.update(|cx| model.update(cx, |m, cx| m.disconnect(t, cx)));
            wait_until(&mut s, "end", |s| {
                s.cx.update(|cx| matches!(model.read(cx).ws.tab(t).unwrap().run, RunState::Done(_)))
            });
            click(&mut s, ("ws-row", 2usize));
            rest(&mut s);
            shot(&mut s, &format!("events-done-{name}"), None);
        }
    }

    /// A WebSocket before connecting, in conversation with a message open,
    /// and closed by the server.
    fn websocket() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let t = open_request(&mut s, "auth/login.toml");
            let model = s.model.clone();
            let edit = |s: &mut Setup, f: &dyn Fn(&mut zinne_core::model::Request)| {
                s.cx.update(|cx| {
                    model.update(cx, |m, cx| {
                        m.ws.update_draft(t, f);
                        cx.notify();
                    })
                });
                settle(s);
            };
            let message = |name: &str, kind, content: &str| Message {
                name: name.into(),
                kind,
                content: content.into(),
            };
            edit(&mut s, &|r| {
                r.method = Method::WebSocket;
                r.url = "{{baseUrl}}/ws/echo".into();
                r.messages = vec![
                    message(
                        "Subscribe",
                        MessageKind::Json,
                        "{\n  \"type\": \"subscribe\",\n  \"channels\": [\"orders\", \"{{room}}\"]\n}",
                    ),
                    message("", MessageKind::Text, "ping"),
                    message("Bytes", MessageKind::Binary, "AAEC/w=="),
                ];
            });
            let shell = shell(&mut s);
            s.cx.update_window(s.window, |_, _, cx| {
                let editor = shell.read(cx).request_editor().clone();
                editor.update(cx, |e, cx| e.select(SubTab::Body, cx));
            })
            .unwrap();
            rest(&mut s);
            shot(&mut s, &format!("websocket-idle-{name}"), None);

            send_and_wait(&mut s, t);
            for ix in [1, 2, 0] {
                s.cx.update(|cx| {
                    model.update(cx, |m, cx| {
                        m.ws.ws_select(t, ix);
                        m.send_message(t, cx);
                    })
                });
                settle(&mut s);
            }
            let count = |s: &mut Setup| {
                s.cx.update(|cx| model.read(cx).ws.tab(t).unwrap().ws.log.messages())
            };
            wait_until(&mut s, "echoes", |s| count(s) == 6);
            rest(&mut s);
            shot(&mut s, &format!("websocket-open-{name}"), None);
            click(&mut s, ("ws-row", 6usize));
            rest(&mut s);
            assert!(find(&mut s, "ws-detail-title").is_some());
            shot(&mut s, &format!("websocket-message-{name}"), None);

            s.cx.update(|cx| model.update(cx, |m, cx| m.disconnect(t, cx)));
            let closed = |s: &mut Setup| {
                !s.cx
                    .update(|cx| model.read(cx).ws.tab(t).unwrap().ws.is_connected())
            };
            wait_until(&mut s, "close", closed);
            edit(&mut s, &|r| {
                r.url = "{{baseUrl}}/ws/close/1008/token%20expired".into()
            });
            send_and_wait(&mut s, t);
            wait_until(&mut s, "server close", closed);
            rest(&mut s);
            shot(&mut s, &format!("websocket-closed-{name}"), None);
        }
    }

    /// A gRPC request before anyone asked the server, after a call, with an
    /// error, and in the middle of a conversation.
    fn grpc() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |_| {});
            let t = open_request(&mut s, "auth/login.toml");
            let model = s.model.clone();
            let edit = |s: &mut Setup, f: &dyn Fn(&mut zinne_core::model::Request)| {
                s.cx.update(|cx| {
                    model.update(cx, |m, cx| {
                        m.ws.update_draft(t, f);
                        cx.notify();
                    })
                });
                settle(s);
            };
            let word = |text: &str| Message {
                kind: MessageKind::Json,
                content: format!("{{\n  \"text\": \"{text}\",\n  \"count\": 3\n}}"),
                ..Message::default()
            };
            edit(&mut s, &|r| {
                r.method = Method::Grpc;
                r.url = "{{baseUrl}}".into();
                r.grpc.method = "zinne.test.Echo/Say".into();
                r.messages = vec![word("hello")];
            });
            let shell = shell(&mut s);
            let editor =
                s.cx.update_window(s.window, |_, _, cx| {
                    let editor = shell.read(cx).request_editor().clone();
                    editor.update(cx, |e, cx| e.select(SubTab::Body, cx));
                    editor.read(cx).grpc().clone()
                })
                .unwrap();
            rest(&mut s);
            shot(&mut s, &format!("grpc-unknown-{name}"), None);

            // The call asks the server, which makes the services known.
            send_and_wait(&mut s, t);
            wait_until(&mut s, "services", |s| {
                s.cx.update(|cx| editor.read(cx).chosen().is_some())
            });
            rest(&mut s);
            shot(&mut s, &format!("grpc-unary-{name}"), None);
            click(&mut s, "grpc-method-menu");
            rest(&mut s);
            shot(&mut s, &format!("grpc-methods-{name}"), None);
            click(&mut s, "grpc-method-menu");
            edit(&mut s, &|r| r.messages = vec![word("fail")]);
            send_and_wait(&mut s, t);
            rest(&mut s);
            shot(&mut s, &format!("grpc-error-{name}"), None);

            edit(&mut s, &|r| {
                r.grpc.method = "zinne.test.Echo/Chat".into();
                r.messages = vec![word("hello"), word("again")];
            });
            s.cx.update(|cx| model.update(cx, |m, cx| m.send(t, cx)));
            wait_until(&mut s, "call", |s| {
                s.cx.update(|cx| model.read(cx).ws.tab(t).unwrap().ws.is_calling())
            });
            for ix in [0, 1] {
                s.cx.update(|cx| {
                    model.update(cx, |m, cx| {
                        m.ws.ws_select(t, ix);
                        m.send_message(t, cx);
                    })
                });
                settle(&mut s);
            }
            wait_until(&mut s, "replies", |s| {
                s.cx.update(|cx| model.read(cx).ws.tab(t).unwrap().ws.log.messages()) == 4
            });
            rest(&mut s);
            shot(&mut s, &format!("grpc-chat-{name}"), None);
            s.cx.update(|cx| model.update(cx, |m, cx| m.finish_messages(t, cx)));
            wait_until(&mut s, "end", |s| {
                s.cx.update(|cx| matches!(model.read(cx).ws.tab(t).unwrap().run, RunState::Done(_)))
            });
            edit(&mut s, &|r| {
                r.grpc.protos = vec!["protos/shop/orders.proto".into()];
                r.grpc.import_paths = vec!["protos".into()];
            });
            rest(&mut s);
            shot(&mut s, &format!("grpc-files-{name}"), None);
        }
    }

    /// The Auth tab with Digest and with AWS Signature, and the headers the
    /// signature adds.
    fn headers_auth_types() {
        let digest = Auth::Digest {
            username: "ada".into(),
            password: "{{password}}".into(),
        };
        let aws = Auth::AwsSigV4(AwsSigV4 {
            access_key: "{{awsAccessKeyId}}".into(),
            secret_key: "{{awsSecretAccessKey}}".into(),
            session_token: "{{awsSessionToken}}".into(),
            region: "eu-west-1".into(),
            service: "s3".into(),
        });
        for (name, choice, appearance) in THEMES {
            for (kind, auth, tab) in [
                ("digest", &digest, SubTab::Auth),
                ("aws", &aws, SubTab::Auth),
                ("aws-headers", &aws, SubTab::Headers),
            ] {
                let mut s = open((choice, appearance), |_| {});
                s.cx.update(|cx| {
                    s.model.update(cx, |m, cx| {
                        let c = m.ws.collections()[0].id;
                        let t =
                            m.ws.open_request(c, &RelPath::from("auth/login.toml"))
                                .unwrap();
                        m.ws.update_draft(t, |r| r.auth = auth.clone());
                        cx.notify();
                    })
                });
                settle(&mut s);
                let ix = SubTab::ALL.iter().position(|t| *t == tab).unwrap();
                s.cx.update_window(s.window, |_, window, cx| {
                    window.within("request-subtabs").click(ix, cx)
                })
                .unwrap();
                for _ in 0..3 {
                    s.cx.advance_clock(Duration::from_secs(1));
                    settle(&mut s);
                }
                let shown = match tab {
                    SubTab::Auth => find(&mut s, "auth-note"),
                    _ => find(&mut s, ("auto-header", 3usize)),
                };
                assert!(shown.is_some(), "{kind}");
                shot(&mut s, &format!("auth-{kind}-{name}"), None);
            }
        }
    }

    /// The whole collection run three times over a 3-row CSV, with the
    /// preview open and a header per iteration.
    fn runner_data() {
        for (name, choice, appearance) in THEMES {
            let mut s = open((choice, appearance), |root| {
                fs::remove_dir_all(root.join("broken")).unwrap();
            });
            let t = open_runner(&mut s, "");
            let csv = s.dir.path().join("users.csv");
            fs::write(
                &csv,
                "id,email,name\n\
                 1,ada@example.com,Ada Lovelace\n\
                 2,grace@example.com,Grace Hopper\n\
                 3,alan@example.com,Alan Turing\n",
            )
            .unwrap();
            s.cx.update(|cx| s.model.update(cx, |m, cx| m.set_run_data(t, Some(csv), cx)));
            settle(&mut s);
            click(&mut s, "runner-data-preview-toggle");
            assert!(
                find(&mut s, ("runner-data-preview-row", 2usize)).is_some(),
                "preview rows"
            );
            click(&mut s, "runner-run");
            wait_run_done(&mut s, t);
            for ix in 0..3usize {
                assert!(
                    find(&mut s, ("runner-iteration", ix)).is_some(),
                    "iteration header {ix}"
                );
            }
            shot(
                &mut s,
                &format!("runner-data-{name}"),
                Some(&format!("{name}/runner-data")),
            );
        }
    }
}
