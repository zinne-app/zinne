//! Event streams against the test server.

use std::time::Duration;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zinne_http::{
    HttpEngine, HttpError, HttpSettings, Live, LiveEvent, PreparedBody, PreparedRequest,
    ProxySetting, Sent,
};

struct Outcome {
    sent: Result<Sent, HttpError>,
    events: Vec<LiveEvent>,
}

/// Send to `path` with a 300 ms timeout, and stop after `stop_after` events.
async fn follow(path: &str, stop_after: usize) -> Outcome {
    let server = zinne_testserver::spawn().await;
    let engine = HttpEngine::new(HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    })
    .unwrap();
    let req = PreparedRequest {
        method: "GET".into(),
        url: format!("{}{path}", server.base_url),
        headers: vec![],
        body: PreparedBody::None,
        timeout: Some(Duration::from_millis(300)),
        follow_redirects: true,
        skip_tls_verify: false,
    };
    let (events, mut rx) = mpsc::channel(4);
    let stop = CancellationToken::new();
    let live = Live {
        events,
        stop: stop.clone(),
    };
    let send = async move {
        let cancel = CancellationToken::new();
        engine.send_live(req, None, cancel, Some(&live)).await
    };
    let read = async {
        let mut all = Vec::new();
        while let Some(event) = rx.recv().await {
            all.push(event);
            if all.len() == stop_after + 1 {
                stop.cancel();
            }
        }
        all
    };
    let (sent, events) = tokio::join!(send, read);
    Outcome { sent, events }
}

fn ticks(events: &[LiveEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            LiveEvent::Event(e) => {
                assert_eq!(e.event, "tick");
                assert_eq!(e.data, format!("{{\"n\":{}}}", e.id.as_ref().unwrap()));
                e.id.clone()
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn follows_a_stream_to_its_end() {
    let o = follow("/sse/3", usize::MAX - 1).await;
    let LiveEvent::Opened(head) = &o.events[0] else {
        panic!("{:?}", o.events)
    };
    assert_eq!((head.status, head.body.len()), (200, 0));
    assert_eq!(ticks(&o.events), ["1", "2", "3"]);
    assert_eq!(o.events.last(), Some(&LiveEvent::Ended { by_server: true }));
    let response = o.sent.unwrap().response;
    let body = String::from_utf8(response.body.to_vec()).unwrap();
    assert!(body.starts_with(": note\nid: 1\n") && body.ends_with("{\"n\":3}\n\n"));
    assert_eq!(response.headers, head.headers);
}

/// The timeout is for the wait until it opens: 60 events take 600 ms.
#[tokio::test]
async fn stops_when_asked_and_outlives_the_timeout() {
    let o = follow("/sse/forever", 60).await;
    assert!(ticks(&o.events).len() >= 60);
    let end = LiveEvent::Ended { by_server: false };
    assert_eq!(o.events.last(), Some(&end));
    assert!(!o.sent.unwrap().response.body.is_empty());
}

#[tokio::test]
async fn a_broken_stream_is_an_error() {
    let o = follow("/sse/cut", usize::MAX - 1).await;
    assert_eq!(ticks(&o.events), ["1", "2"]);
    assert!(matches!(o.sent, Err(HttpError::Io(_))), "{:?}", o.sent);
}

#[tokio::test]
async fn other_responses_are_not_followed() {
    let o = follow("/status/200", usize::MAX - 1).await;
    assert!(o.events.is_empty() && o.sent.is_ok());
    let o = follow("/slow/10000", usize::MAX - 1).await;
    assert_eq!(o.sent, Err(HttpError::Timeout));
}
