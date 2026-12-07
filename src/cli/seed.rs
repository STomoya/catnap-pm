use jiff::civil::Date;

use crate::config::Documents;
use crate::core::calendar::add_days;
use crate::core::deps::{DepSpec, DepType};
use crate::core::documents::{WriteDoc, write_document};
use crate::core::projects::{NewProject, create_project};
use crate::core::store::Store;
use crate::core::tasks::{NewTask, TaskPatch, create_task, update_task};
use crate::core::types::{ProjectKey, TaskKey};
use crate::core::{Actor, Ctx, Error};

const PROJECT: &str = "FIX";

// Deterministic fixture for the footprint check: no clock, no randomness, so runs are comparable.
pub async fn seed(store: &Store, tasks: usize) -> Result<(), Error> {
    let ctx = Ctx {
        user_id: 1,
        actor: Actor::Me,
    };
    create_project(
        store,
        &ctx,
        NewProject {
            key: PROJECT.into(),
            name: "Footprint fixture".into(),
            description: None,
            default_repo: None,
        },
    )
    .await?;
    let project = ProjectKey::parse(PROJECT)?;
    let base = Date::constant(2026, 1, 1);
    let mut root: Option<TaskKey> = None;
    for i in 0..tasks {
        let start = add_days(base, i64::try_from(i % 365).unwrap_or(0))?;
        let mut t = NewTask::new(project.clone(), format!("Fixture task {i}"));
        t.body = Some(format!(
            "Fixture body for task {i}. {}",
            "Lorem ipsum dolor sit amet, consectetur. ".repeat(4)
        ));
        t.start_date = Some(start.to_string());
        t.due_date = Some(add_days(start, 3)?.to_string());
        t.parent = if i % 10 == 9 { root.clone() } else { None };
        let created = create_task(store, &ctx, t).await?;
        if i % 10 != 9 {
            root = Some(TaskKey::parse(&created.key)?);
        }
    }
    seed_edges(store, &ctx, &project, tasks).await?;
    seed_documents(store, &ctx, &project).await
}

const EDGES: usize = 1000;

// Chains of finish_to_start edges between neighbouring tasks, skipping a subtask and its parent.
async fn seed_edges(
    store: &Store,
    ctx: &Ctx,
    project: &ProjectKey,
    tasks: usize,
) -> Result<(), Error> {
    let mut added = 0;
    for seq in 2..=tasks {
        if added == EDGES {
            break;
        }
        // Task seq is a subtask of seq - 1 when (seq - 1) % 10 == 9 in creation order.
        if (seq - 1) % 10 == 9 {
            continue;
        }
        let key = |n: usize| TaskKey::parse(&format!("{project}-{n}"));
        let patch = TaskPatch {
            depends_on_add: vec![DepSpec {
                task: key(seq - 1)?,
                dep_type: DepType::FinishToStart,
                lag_days: 0,
            }],
            ..Default::default()
        };
        update_task(store, ctx, &key(seq)?, patch).await?;
        added += 1;
    }
    Ok(())
}

const DOCUMENTS: usize = 200;
const OVERWRITTEN: usize = 50;

async fn seed_documents(store: &Store, ctx: &Ctx, project: &ProjectKey) -> Result<(), Error> {
    let limits = Documents::default();
    let filler = "Fixture document line for the footprint check.\n".repeat(44);
    for i in 0..DOCUMENTS {
        let mut w = WriteDoc {
            project: project.clone(),
            path: format!("fixture/doc-{i:03}.md"),
            content: format!("# Fixture document {i}\n\n{filler}"),
            expected_revision: None,
            note: None,
        };
        write_document(store, ctx, &limits, w.clone()).await?;
        if i < OVERWRITTEN {
            w.content.push_str("Revised.\n");
            w.expected_revision = Some(1);
            write_document(store, ctx, &limits, w).await?;
        }
    }
    Ok(())
}
