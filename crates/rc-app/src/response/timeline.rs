//! The Timeline tab: redirect hops, the final status and URL, the total time,
//! and the request as sent, with secret-valued headers masked.

use std::collections::HashSet;

use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div,
    prelude::FluentBuilder as _,
};
use rc_core::inherit::resolve_effective;
use rc_core::model::{ApiKeyLocation, Auth};
use rc_core::vars::{VarContext, VarSource, var_refs};
use rc_runner::RunResult;
use rc_workspace::workspace::{TabId, Workspace};

use crate::request::url_bar::MASK;

/// How deep variable values are followed when looking for a secret.
const MAX_DEPTH: usize = 10;

/// Whether `text` references a secret variable, directly or through the
/// values of the variables it references.
fn refs_secret(ctx: &VarContext, text: &str, depth: usize) -> bool {
    depth < MAX_DEPTH
        && var_refs(text)
            .iter()
            .any(|(_, name)| match ctx.lookup(name) {
                Some((_, VarSource::Secret)) => true,
                Some((value, _)) => refs_secret(ctx, &value, depth + 1),
                None => false,
            })
}

/// The (lowercased) names of the headers whose value comes from a secret
/// variable, judged from the tab's request templates under its collection
/// and active environment: an enabled header (own or inherited) whose name or
/// value references a secret, and the header an auth with a secret field
/// produces (`authorization`, or the API key's name).
pub fn secret_headers(ws: &Workspace, tab: TabId) -> HashSet<String> {
    let mut out = HashSet::new();
    let Some(t) = ws.tab(tab) else {
        return out;
    };
    let Some(open) = ws.collection(t.collection) else {
        return out;
    };
    let ctx = VarContext::new(&open.collection, open.active_env.as_deref(), &open.runtime);
    let secret = |text: &str| refs_secret(&ctx, text, 0);
    let eff = resolve_effective(&open.collection, &t.effective_location(), &t.draft);
    let request = &eff.request;
    for h in request.headers.iter().filter(|h| h.enabled) {
        if secret(&h.name) || secret(&h.value) {
            out.insert(ctx.interpolate(&h.name).text.to_ascii_lowercase());
        }
    }
    match &request.auth {
        Auth::Bearer { token } if secret(token) => {
            out.insert("authorization".to_string());
        }
        Auth::Basic { username, password } if secret(username) || secret(password) => {
            out.insert("authorization".to_string());
        }
        Auth::ApiKey {
            key,
            value,
            location: ApiKeyLocation::Header,
        } if secret(key) || secret(value) => {
            out.insert(ctx.interpolate(key).text.to_ascii_lowercase());
        }
        _ => {}
    }
    out
}

/// `name: value`, the value masked when the header is in `secret`.
pub fn sent_header_label(name: &str, value: &str, secret: &HashSet<String>) -> String {
    if secret.contains(&name.to_ascii_lowercase()) {
        format!("{name}: {MASK}")
    } else {
        format!("{name}: {value}")
    }
}

fn line(id: impl Into<gpui_kit::ElementId>, text: String) -> impl IntoElement {
    let text = SharedString::from(text);
    div()
        .id(id)
        .aria_label(text.clone())
        .test_support()
        .child(text)
}

pub fn render(result: &RunResult, secret: &HashSet<String>, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let heading = |text: &'static str| div().pt_2().text_color(muted).child(text);
    let response = result.response.as_ref().ok();
    v_flex()
        .id("timeline")
        .gap_1()
        .text_sm()
        .when_some(response, |el, resp| {
            el.children(
                resp.redirects
                    .iter()
                    .enumerate()
                    .map(|(ix, hop)| line(("hop", ix), format!("{} → {}", hop.status, hop.url))),
            )
            .child(line(
                "final-status",
                format!("{} {} · {}", resp.status, resp.reason, resp.final_url),
            ))
            .child(line(
                "total-time",
                format!("Total · {} ms", resp.elapsed.as_millis()),
            ))
        })
        .when_some(result.sent.as_ref(), |el, sent| {
            el.child(heading("Request as sent"))
                .child(line(
                    "sent-request",
                    format!("{} {}", sent.method, sent.url),
                ))
                .children(sent.headers.iter().enumerate().map(|(ix, (name, value))| {
                    h_flex().child(line(
                        ("sent-header", ix),
                        sent_header_label(name, value, secret),
                    ))
                }))
        })
        .into_any_element()
}
