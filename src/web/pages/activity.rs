use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::Value;

use crate::core::Error;
use crate::core::events::{EventQuery, EventRow, list_events};
use crate::core::types::TaskKey;
use crate::core::undo::undo;
use crate::web::AppState;
use crate::web::error::UiError;
use crate::web::pages::{Chrome, non_empty, page};
use crate::web::session::{Hx, Session, pct};

const FEED: u32 = 50;
/// Longest value shown inline in a change line; bodies are cut here.
const SHOWN_CHARS: usize = 80;

/// One feed line, with its diff already rendered as `field: old → new` strings.
pub struct Entry {
    pub id: i64,
    pub actor: String,
    pub action: String,
    pub key: Option<String>,
    pub href: Option<String>,
    pub changes: Vec<String>,
    pub note: Option<String>,
    pub at: String,
    pub undoable: bool,
}

impl From<EventRow> for Entry {
    fn from(e: EventRow) -> Entry {
        let href = match (e.entity_type.as_str(), &e.entity_key) {
            ("task" | "comment", Some(k)) => Some(format!("/t/{k}")),
            ("project", Some(k)) => Some(format!("/p/{k}/board")),
            ("document", Some(k)) => k
                .split_once(':')
                .map(|(p, path)| format!("/p/{p}/docs?path={}", pct(path))),
            _ => None,
        };
        Entry {
            undoable: e.entity_type == "task",
            changes: e.diff.as_ref().map(changes).unwrap_or_default(),
            id: e.id,
            actor: e.actor,
            action: e.action,
            key: e.entity_key,
            href,
            note: e.note,
            at: e.at,
        }
    }
}

fn shown(v: &Value) -> String {
    let s = match v {
        Value::Null => "∅".to_string(),
        Value::String(s) if s.is_empty() => "∅".to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let one_line: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > SHOWN_CHARS {
        format!(
            "{}…",
            one_line.chars().take(SHOWN_CHARS).collect::<String>()
        )
    } else {
        one_line
    }
}

fn changes(diff: &Value) -> Vec<String> {
    let Some(fields) = diff.as_object() else {
        return Vec::new();
    };
    fields
        .iter()
        .filter(|(name, _)| name.as_str() != "revision")
        .map(|(name, v)| {
            if v.get("added").is_some() || v.get("removed").is_some() {
                let list = |k: &str, sign: &str| -> Vec<String> {
                    v[k].as_array()
                        .into_iter()
                        .flatten()
                        .map(|x| match x.get("task") {
                            Some(t) => format!("{sign}{} {}", shown(t), shown(&x["type"])),
                            None => format!("{sign}{}", shown(x)),
                        })
                        .collect()
                };
                let mut parts = list("added", "+");
                parts.extend(list("removed", "−"));
                format!("{name}: {}", parts.join(" "))
            } else {
                format!("{name}: {} → {}", shown(&v["old"]), shown(&v["new"]))
            }
        })
        .collect()
}

#[derive(Template)]
#[template(path = "_feed.html")]
pub struct Feed {
    pub entries: Vec<Entry>,
    pub older: Option<String>,
    pub csrf: String,
}

#[derive(Template)]
#[template(path = "activity.html")]
struct ActivityPage {
    chrome: Chrome,
    actor: String,
    task: String,
    feed: Feed,
}

#[derive(Deserialize, Default)]
pub struct FeedQuery {
    actor: Option<String>,
    task: Option<String>,
    before: Option<i64>,
    project: Option<String>,
}

impl FeedQuery {
    pub fn for_task(key: &str) -> FeedQuery {
        FeedQuery {
            task: Some(key.to_string()),
            ..FeedQuery::default()
        }
    }
}

/// The feed for a filter; the "older" link keeps the filter and pages by event id.
pub async fn feed(st: &AppState, s: &Session, q: &FeedQuery) -> Result<Feed, Error> {
    let actor = non_empty(&q.actor);
    let task = non_empty(&q.task);
    let events = list_events(
        &st.store,
        EventQuery {
            actor: actor.clone(),
            task: task.as_deref().map(TaskKey::parse).transpose()?,
            before_id: q.before,
            limit: FEED,
        },
    )
    .await?;
    let older = (events.len() == FEED as usize)
        .then(|| events.last().map(|e| e.id))
        .flatten()
        .map(|id| {
            let mut url = format!("/activity?before={id}");
            if let Some(a) = &actor {
                url.push_str(&format!("&actor={}", pct(a)));
            }
            if let Some(t) = &task {
                url.push_str(&format!("&task={}", pct(t)));
            }
            url
        });
    Ok(Feed {
        entries: events.into_iter().map(Entry::from).collect(),
        older,
        csrf: s.csrf.clone(),
    })
}

pub async fn activity(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Query(q): Query<FeedQuery>,
) -> Response {
    let run = async {
        let mut chrome = Chrome::load(&st, &s, &headers, "activity", uri.to_string(), None).await?;
        chrome.keep(q.project.clone());
        Ok::<_, Error>(ActivityPage {
            chrome,
            actor: non_empty(&q.actor).unwrap_or_default(),
            task: non_empty(&q.task).unwrap_or_default(),
            feed: feed(&st, &s, &q).await?,
        })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

/// Undoes the event's whole transaction and answers with the unfiltered feed.
/// On a task page the task's own fields change too, so the page reloads instead.
pub async fn undo_event(
    State(st): State<AppState>,
    s: Session,
    Hx(hx): Hx,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let run = async {
        undo(&st.store, &s.ctx(), id).await?;
        feed(&st, &s, &FeedQuery::default()).await
    };
    let on_task_page = headers
        .get("hx-current-url")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|u| u.contains("/t/"));
    match run.await {
        Ok(_) if on_task_page => ([("hx-refresh", "true")], "").into_response(),
        Ok(f) => page(&f),
        Err(e) => UiError::new(e, hx).into_response(),
    }
}
