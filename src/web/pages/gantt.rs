use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Form, Json};
use serde::{Deserialize, Serialize};

use crate::core::Error;
use crate::core::gantt::{Gantt, gantt};
use crate::core::projects::get_project;
use crate::core::schedule::Violation;
use crate::core::tasks::{Reschedule, reschedule, set_baseline};
use crate::core::types::{ProjectKey, TaskKey};
use crate::web::AppState;
use crate::web::error::{UiError, json_error};
use crate::web::pages::{Chrome, page};
use crate::web::session::Session;

#[derive(Template)]
#[template(path = "gantt.html")]
struct GanttPage {
    chrome: Chrome,
    project: String,
    project_name: String,
    g: Gantt,
}

pub async fn gantt_page(
    State(st): State<AppState>,
    s: Session,
    headers: HeaderMap,
    uri: Uri,
    Path(key): Path<String>,
) -> Response {
    let run = async {
        let key = ProjectKey::parse(&key)?;
        let project = get_project(&st.store, &key).await?;
        let chrome = Chrome::load(
            &st,
            &s,
            &headers,
            "gantt",
            uri.to_string(),
            Some(key.to_string()),
        )
        .await?;
        Ok::<_, Error>(GanttPage {
            chrome,
            project: key.to_string(),
            project_name: project.name,
            g: gantt(&st.store, &s.ctx(), &key).await?,
        })
    };
    match run.await {
        Ok(p) => page(&p),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ProjectQuery {
    project: String,
}

/// One bar in the shape Frappe Gantt reads.
#[derive(Serialize)]
struct Bar {
    id: String,
    /// Frappe inserts the name with `innerHTML`, so it is escaped here.
    name_html: String,
    start: String,
    end: String,
    progress: u8,
    dependencies: String,
    custom_class: &'static str,
    revision: i64,
    has_start: bool,
    has_due: bool,
    baseline_start: Option<String>,
    baseline_end: Option<String>,
}

#[derive(Serialize)]
struct GanttJson {
    today: String,
    tasks: Vec<Bar>,
    /// Redrawn after each drag so the text list matches the red bars.
    violations: Vec<Violation>,
}

/// Gantt data for `gantt.js` (spec 8: `GET /ui/gantt?project=`).
pub async fn data(
    State(st): State<AppState>,
    s: Session,
    Query(q): Query<ProjectQuery>,
) -> Response {
    let run = async {
        let key = ProjectKey::parse(&q.project)?;
        gantt(&st.store, &s.ctx(), &key).await
    };
    match run.await {
        Ok(g) => Json(GanttJson {
            today: g.today.to_string(),
            violations: g.violations,
            tasks: g
                .tasks
                .into_iter()
                .map(|t| Bar {
                    name_html: escape_html(&t.title),
                    id: t.key,
                    start: t.start.to_string(),
                    end: t.end.to_string(),
                    progress: t.progress,
                    dependencies: t.dependencies.join(","),
                    custom_class: if t.violated { "violated" } else { "" },
                    revision: t.revision,
                    has_start: t.has_start,
                    has_due: t.has_due,
                    baseline_start: t.baseline_start.map(|d| d.to_string()),
                    baseline_end: t.baseline_end.map(|d| d.to_string()),
                })
                .collect(),
        })
        .into_response(),
        Err(e) => json_error(e),
    }
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[derive(Deserialize)]
pub struct DragJson {
    revision: i64,
    start: String,
    end: String,
    shift: bool,
}

#[derive(Serialize)]
struct DragResult {
    revision: i64,
    changed: Vec<String>,
}

/// A bar dragged or resized; moves only the dates the task already has.
pub async fn drag(
    State(st): State<AppState>,
    s: Session,
    Path(key): Path<String>,
    Json(j): Json<DragJson>,
) -> Response {
    let run = async {
        let key = TaskKey::parse(&key)?;
        let r = Reschedule {
            revision: j.revision,
            start: j.start,
            end: j.end,
            shift: j.shift,
        };
        reschedule(&st.store, &s.ctx(), &key, r).await
    };
    match run.await {
        Ok(w) => Json(DragResult {
            revision: w.task.revision,
            changed: w.changed.into_iter().map(|c| c.key).collect(),
        })
        .into_response(),
        Err(e) => json_error(e),
    }
}

#[derive(Deserialize)]
pub struct BaselineForm {
    project: String,
    action: String,
}

pub async fn baseline(
    State(st): State<AppState>,
    s: Session,
    Form(f): Form<BaselineForm>,
) -> Response {
    let run = async {
        let key = ProjectKey::parse(&f.project)?;
        let clear = match f.action.as_str() {
            "set" => false,
            "clear" => true,
            _ => return Err(Error::Validation("action must be set or clear".into())),
        };
        set_baseline(&st.store, &s.ctx(), &key, clear).await?;
        Ok(format!("/p/{key}/gantt"))
    };
    match run.await {
        Ok(to) => Redirect::to(&to).into_response(),
        Err(e) => UiError::new(e, false).into_response(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn escape_html_escapes_markup() {
        assert_eq!(
            super::escape_html(r#"<a href="x">'&'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }
}
