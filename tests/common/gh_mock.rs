//! A hand-rolled GitHub stand-in: canned answers by path prefix, every request recorded.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;

#[derive(Debug, Clone)]
pub struct Recorded {
    pub path_and_query: String,
    pub if_none_match: Option<String>,
    pub authorization: Option<String>,
}

#[derive(Clone)]
struct Canned {
    prefix: String,
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

#[derive(Default)]
struct Inner {
    canned: Vec<Canned>,
    seen: Vec<Recorded>,
}

#[derive(Clone)]
pub struct GhMock {
    url: String,
    inner: Arc<Mutex<Inner>>,
}

impl GhMock {
    pub async fn start() -> GhMock {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let app = Router::new().fallback(answer).with_state(inner.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        GhMock { url, inner }
    }

    pub fn url(&self) -> String {
        self.url.clone()
    }

    /// Later registrations win, so a test can change an answer between cycles.
    pub fn on(&self, prefix: &str, status: u16, headers: &[(&str, &str)], body: &str) {
        self.inner.lock().unwrap().canned.push(Canned {
            prefix: prefix.to_string(),
            status,
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: body.to_string(),
        });
    }

    pub fn json(&self, prefix: &str, body: serde_json::Value) {
        self.on(prefix, 200, &[], &body.to_string());
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.inner.lock().unwrap().seen.clone()
    }

    pub fn requested(&self, prefix: &str) -> usize {
        self.requests()
            .iter()
            .filter(|r| r.path_and_query.starts_with(prefix))
            .count()
    }
}

fn header(h: &HeaderMap, name: &str) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

async fn answer(State(inner): State<Arc<Mutex<Inner>>>, req: Request) -> Response {
    let pq = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_default();
    let mut g = inner.lock().unwrap();
    g.seen.push(Recorded {
        path_and_query: pq.clone(),
        if_none_match: header(req.headers(), "if-none-match"),
        authorization: header(req.headers(), "authorization"),
    });
    let Some(c) = g
        .canned
        .iter()
        .rev()
        .find(|c| pq.starts_with(&c.prefix))
        .cloned()
    else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from(r#"{"message":"Not Found"}"#))
            .unwrap();
    };
    let mut b = Response::builder().status(c.status);
    for (k, v) in &c.headers {
        b = b.header(k, v);
    }
    b.body(Body::from(c.body)).unwrap()
}
