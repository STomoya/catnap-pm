//! Saved task filters (spec 13). They are personal settings, so writes record no events (spec 3 rule 2).

use crate::core::store::{self, Store};
use crate::core::task_list::TaskFilter;
use crate::core::{Ctx, Error};

const MAX_NAME_CHARS: usize = 60;

fn clean_name(name: &str) -> Result<String, Error> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > MAX_NAME_CHARS || n.chars().any(char::is_control) {
        return Err(Error::Validation(format!(
            "filter name must be 1 to {MAX_NAME_CHARS} characters on one line"
        )));
    }
    Ok(n.to_string())
}

/// Saves `filter` under `name` for the caller, replacing any filter with that name.
pub async fn save_filter(
    store: &Store,
    ctx: &Ctx,
    name: &str,
    filter: &TaskFilter,
) -> Result<(), Error> {
    let name = clean_name(name)?;
    if filter.saved_filter.is_some() {
        return Err(Error::Validation(
            "a saved filter cannot reference another saved filter".into(),
        ));
    }
    let query = serde_json::to_string(filter).map_err(|e| Error::Internal(e.to_string()))?;
    let user_id = ctx.user_id;
    store
        .write(ctx, move |tx| {
            store::filters::upsert(tx.conn(), user_id, &name, &query)
        })
        .await
}

/// The user's saved filters by name; a stored filter that no longer parses is skipped.
pub async fn list_filters(store: &Store, user_id: i64) -> Result<Vec<(String, TaskFilter)>, Error> {
    let rows = store
        .read(move |c| store::filters::list(c, user_id))
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(name, q)| match serde_json::from_str(&q) {
            Ok(f) => Some((name, f)),
            Err(e) => {
                tracing::warn!(error = %e, "skipping a saved filter that no longer parses");
                None
            }
        })
        .collect())
}

pub async fn delete_filter(store: &Store, ctx: &Ctx, name: &str) -> Result<(), Error> {
    let name = name.trim().to_string();
    let user_id = ctx.user_id;
    store
        .write(ctx, move |tx| {
            if store::filters::delete(tx.conn(), user_id, &name)? {
                Ok(())
            } else {
                Err(Error::NotFound(format!("saved filter {name:?} not found")))
            }
        })
        .await
}
