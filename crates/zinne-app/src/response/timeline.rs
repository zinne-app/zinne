//! The Timeline tab: redirect hops, the final status and URL, the total time,
//! and the request as sent. Secret values are masked with the run's
//! [`SentMask`], worked out when the request was sent.

use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div,
    prelude::FluentBuilder as _,
};
use zinne_runner::RunResult;
use zinne_workspace::sent_mask::SentMask;

fn line(id: impl Into<gpui_kit::ElementId>, text: String) -> impl IntoElement {
    let text = SharedString::from(text);
    div()
        .id(id)
        .aria_label(text.clone())
        .test_support()
        .child(text)
}

pub fn render(result: &RunResult, mask: &SentMask, cx: &App) -> AnyElement {
    let mono = cx.theme().mono_font_family.clone();
    let muted = cx.theme().muted_foreground;
    let heading = |text: &'static str| div().pt_2().text_color(muted).child(text);
    let response = result.response.as_ref().ok();
    v_flex()
        .id("timeline")
        .gap_1()
        .text_sm()
        .when_some(response, |el, resp| {
            el.children(resp.redirects.iter().enumerate().map(|(ix, hop)| {
                line(
                    ("hop", ix),
                    format!("{} → {}", hop.status, mask.text(&hop.url)),
                )
            }))
            .child(line(
                "final-status",
                format!(
                    "{} {} · {}",
                    resp.status,
                    resp.reason,
                    mask.text(&resp.final_url)
                ),
            ))
            .child(line(
                "total-time",
                format!("Total · {} ms", resp.elapsed.as_millis()),
            ))
        })
        .when_some(result.sent.as_ref(), |el, sent| {
            el.child(heading("Request as sent"))
                .child(div().font_family(mono.clone()).child(line(
                    "sent-request",
                    format!("{} {}", sent.method, mask.text(&sent.url)),
                )))
                .children(sent.headers.iter().enumerate().map(|(ix, (name, value))| {
                    h_flex().font_family(mono.clone()).child(line(
                        ("sent-header", ix),
                        format!("{name}: {}", mask.header_value(name, value)),
                    ))
                }))
        })
        .into_any_element()
}
