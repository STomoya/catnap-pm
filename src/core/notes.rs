//! Notes and the Clipboard (spec 5.13). They are personal data, so writes record no events (spec 3 rule 2).

use rusqlite::Connection;
use serde::Serialize;

use crate::config;
use crate::core::store::notes::NoteRow;
use crate::core::store::{self, Store, fts};
use crate::core::types::now_utc;
use crate::core::{Ctx, Error, secrets};

const MAX_TITLE_CHARS: usize = 200;
const MAX_TAGS: usize = 10;
const MAX_TAG_CHARS: usize = 32;

#[derive(Debug, Clone, Serialize)]
pub struct NoteInfo {
    pub id: i64,
    pub title: String,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub revision: i64,
    pub size: i64,
    pub updated_at: String,
    pub archived_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Note {
    #[serde(flatten)]
    pub info: NoteInfo,
    pub body: String,
}

/// A note save. `expected_revision` is required for updates; `confirm_secret` accepts a credential-looking body once.
#[derive(Debug, Clone, Default)]
pub struct SaveNote {
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub expected_revision: Option<i64>,
    pub confirm_secret: bool,
}

/// A stored earlier revision.
#[derive(Debug, Clone, Serialize)]
pub struct NoteVersion {
    pub revision: i64,
    pub title: String,
    pub size: i64,
    pub created_at: String,
}

fn clean_title(t: &str) -> Result<String, Error> {
    let t = t.trim();
    if t.is_empty() || t.chars().count() > MAX_TITLE_CHARS || t.chars().any(char::is_control) {
        return Err(Error::Validation(format!(
            "title must be 1 to {MAX_TITLE_CHARS} characters on one line"
        )));
    }
    Ok(t.to_string())
}

/// Lowercased, deduplicated and sorted; each `[a-z0-9][a-z0-9_-]*`, at most 32 characters, at most 10.
fn clean_tags(tags: &[String]) -> Result<Vec<String>, Error> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.trim().to_lowercase();
        if t.is_empty() {
            continue;
        }
        let ok = t.len() <= MAX_TAG_CHARS
            && t.bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && t.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !ok {
            return Err(Error::Validation(format!(
                "invalid tag {t:?}: use up to {MAX_TAG_CHARS} of a-z, 0-9, _ and -, starting with a letter or digit"
            )));
        }
        if !out.contains(&t) {
            out.push(t);
        }
    }
    if out.len() > MAX_TAGS {
        return Err(Error::Validation(format!(
            "a note can have at most {MAX_TAGS} tags"
        )));
    }
    out.sort();
    Ok(out)
}

fn check_body(body: &str, cfg: &config::Notes) -> Result<(), Error> {
    if body.contains('\0') {
        return Err(Error::Validation(
            "the text must not contain NUL characters".into(),
        ));
    }
    if body.len() as u64 > cfg.max_bytes {
        return Err(Error::Validation(format!(
            "the text must be at most {} bytes",
            cfg.max_bytes
        )));
    }
    Ok(())
}

fn check_secrets(body: &str, cfg: &config::Notes, confirm: bool) -> Result<(), Error> {
    if !cfg.secret_warning || confirm {
        return Ok(());
    }
    let patterns = secrets::scan(body);
    if patterns.is_empty() {
        Ok(())
    } else {
        Err(Error::SecretSuspected { patterns })
    }
}

fn info(c: &Connection, r: &NoteRow) -> Result<NoteInfo, Error> {
    Ok(NoteInfo {
        id: r.id,
        title: r.title.clone(),
        tags: store::notes::tags(c, r.id)?,
        pinned: r.pinned,
        revision: r.revision,
        size: r.size,
        updated_at: r.updated_at.clone(),
        archived_at: r.archived_at.clone(),
    })
}

fn full(c: &Connection, r: NoteRow) -> Result<Note, Error> {
    Ok(Note {
        info: info(c, &r)?,
        body: r.body,
    })
}

fn reload(c: &Connection, user_id: i64, id: i64) -> Result<Note, Error> {
    let r = store::notes::get(c, user_id, id)?
        .ok_or_else(|| Error::Internal(format!("note {id} vanished")))?;
    full(c, r)
}

fn not_found(id: i64) -> Error {
    Error::NotFound(format!("note {id} not found"))
}

/// A regular note of this user; the Clipboard is not one.
fn find_note(c: &Connection, user_id: i64, id: i64) -> Result<NoteRow, Error> {
    store::notes::get(c, user_id, id)?
        .filter(|r| r.kind == "note")
        .ok_or_else(|| not_found(id))
}

fn find_clipboard(c: &Connection, user_id: i64) -> Result<NoteRow, Error> {
    store::notes::clipboard(c, user_id)?
        .ok_or_else(|| Error::NotFound("the clipboard note is missing".into()))
}

fn conflict(c: &Connection, r: NoteRow) -> Result<Error, Error> {
    let revision = r.revision;
    let current = serde_json::to_value(full(c, r)?).map_err(|e| Error::Internal(e.to_string()))?;
    Ok(Error::Conflict {
        message: format!(
            "the note changed elsewhere and is now at revision {revision}; reload and re-apply your edit"
        ),
        current_revision: revision,
        current,
    })
}

/// Fails when another note of this user (live or archived, or the Clipboard) already has the title.
fn check_title_free(
    c: &Connection,
    user_id: i64,
    title: &str,
    own_id: Option<i64>,
) -> Result<(), Error> {
    match store::notes::by_title(c, user_id, title)? {
        Some(r) if Some(r.id) != own_id => {
            if r.kind == "note" && r.archived_at.is_some() {
                Err(Error::Validation(
                    "an archived note has this title; restore it instead".into(),
                ))
            } else {
                Err(Error::Validation("a note with this title exists".into()))
            }
        }
        _ => Ok(()),
    }
}

fn check_note_count(c: &Connection, user_id: i64, cfg: &config::Notes) -> Result<(), Error> {
    if store::notes::live_count(c, user_id)? >= i64::from(cfg.max_notes) {
        return Err(Error::Validation(format!(
            "at most {} notes; archive or delete some first",
            cfg.max_notes
        )));
    }
    Ok(())
}

/// Replaces a note's content, keeping the replaced title and body as a version, then applies the quotas.
fn overwrite(
    c: &Connection,
    cfg: &config::Notes,
    r: &NoteRow,
    title: &str,
    body: &str,
    pinned: bool,
) -> Result<(), Error> {
    if title != r.title || body != r.body {
        store::notes::insert_version(c, r)?;
    }
    if !store::notes::update(c, r.id, r.revision, title, body, pinned)? {
        return Err(Error::Internal(format!(
            "note {} changed inside its own transaction",
            r.id
        )));
    }
    store::notes::keep_newest(c, r.id, cfg.keep_versions)?;
    while store::notes::note_bytes(c, r.id)? as u64 > cfg.max_total_bytes
        && store::notes::delete_oldest(c, Some(r.id))?
    {}
    enforce_store(c, cfg)
}

/// Deletes the oldest versions anywhere until everything fits; fails if current bodies alone do not.
fn enforce_store(c: &Connection, cfg: &config::Notes) -> Result<(), Error> {
    loop {
        let (current, versions) = store::notes::store_bytes(c)?;
        if current as u64 > cfg.max_store_bytes {
            return Err(Error::Validation(format!(
                "notes storage is full ({} bytes); archive is not enough, shorten or remove notes",
                cfg.max_store_bytes
            )));
        }
        if (current + versions) as u64 <= cfg.max_store_bytes
            || !store::notes::delete_oldest(c, None)?
        {
            return Ok(());
        }
    }
}

pub async fn create_note(
    store: &Store,
    cfg: &config::Notes,
    ctx: &Ctx,
    s: SaveNote,
) -> Result<Note, Error> {
    let title = clean_title(&s.title)?;
    let tags = clean_tags(&s.tags)?;
    check_body(&s.body, cfg)?;
    check_secrets(&s.body, cfg, s.confirm_secret)?;
    let (cfg, user_id) = (cfg.clone(), ctx.user_id);
    store
        .write(ctx, move |tx| {
            let c = tx.conn();
            check_title_free(c, user_id, &title, None)?;
            check_note_count(c, user_id, &cfg)?;
            let id = store::notes::insert(c, user_id, &title, &s.body, s.pinned)?;
            store::notes::set_tags(c, id, &tags)?;
            enforce_store(c, &cfg)?;
            reload(c, user_id, id)
        })
        .await
}

/// Saves an edit against `expected_revision`; identical content is a no-op. Archived notes must be restored first.
pub async fn update_note(
    store: &Store,
    cfg: &config::Notes,
    ctx: &Ctx,
    id: i64,
    s: SaveNote,
) -> Result<Note, Error> {
    let expected = s
        .expected_revision
        .ok_or_else(|| Error::Validation("saving a note requires its revision".into()))?;
    let title = clean_title(&s.title)?;
    let tags = clean_tags(&s.tags)?;
    check_body(&s.body, cfg)?;
    let (cfg, user_id) = (cfg.clone(), ctx.user_id);
    store
        .write(ctx, move |tx| {
            let c = tx.conn();
            let r = find_note(c, user_id, id)?;
            if r.revision != expected {
                return Err(conflict(c, r)?);
            }
            if r.archived_at.is_some() {
                return Err(Error::Validation(
                    "this note is in the Trash; restore it before editing".into(),
                ));
            }
            let old_tags = store::notes::tags(c, id)?;
            if title == r.title && s.body == r.body && tags == old_tags && s.pinned == r.pinned {
                return full(c, r);
            }
            check_title_free(c, user_id, &title, Some(id))?;
            // A body accepted before (possibly with confirmation) is not re-checked when only other fields change.
            if s.body != r.body {
                check_secrets(&s.body, &cfg, s.confirm_secret)?;
            }
            overwrite(c, &cfg, &r, &title, &s.body, s.pinned)?;
            store::notes::set_tags(c, id, &tags)?;
            reload(c, user_id, id)
        })
        .await
}

pub async fn get_note(store: &Store, ctx: &Ctx, id: i64) -> Result<Note, Error> {
    let user_id = ctx.user_id;
    store
        .read(move |c| full(c, find_note(c, user_id, id)?))
        .await
}

/// The user's notes or Trash, pinned first then most recently updated; `q` is full-text, `tag` exact.
pub async fn list_notes(
    store: &Store,
    ctx: &Ctx,
    q: Option<&str>,
    tag: Option<&str>,
    archived: bool,
) -> Result<Vec<NoteInfo>, Error> {
    let user_id = ctx.user_id;
    let q = q
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_owned);
    let tag = tag
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty());
    store
        .read(move |c| {
            let hits = match &q {
                Some(q) => Some(fts::match_with_fallback(q, |t| {
                    store::notes::search_ids(c, user_id, t)
                })?),
                None => None,
            };
            store::notes::list(c, user_id, archived, tag.as_deref())?
                .into_iter()
                .filter(|r| hits.as_ref().is_none_or(|h| h.contains(&r.id)))
                .map(|r| info(c, &r))
                .collect()
        })
        .await
}

/// Moves a note to the Trash; already archived is a no-op.
pub async fn archive_note(store: &Store, ctx: &Ctx, id: i64) -> Result<NoteInfo, Error> {
    let user_id = ctx.user_id;
    store
        .write(ctx, move |tx| {
            let c = tx.conn();
            let r = find_note(c, user_id, id)?;
            if r.archived_at.is_none() {
                store::notes::set_archived(c, id, Some(&now_utc()))?;
            }
            info(c, &find_note(c, user_id, id)?)
        })
        .await
}

pub async fn restore_note(
    store: &Store,
    cfg: &config::Notes,
    ctx: &Ctx,
    id: i64,
) -> Result<NoteInfo, Error> {
    let (cfg, user_id) = (cfg.clone(), ctx.user_id);
    store
        .write(ctx, move |tx| {
            let c = tx.conn();
            let r = find_note(c, user_id, id)?;
            if r.archived_at.is_some() {
                check_note_count(c, user_id, &cfg)?;
                store::notes::set_archived(c, id, None)?;
            }
            info(c, &find_note(c, user_id, id)?)
        })
        .await
}

/// Stored earlier revisions of a note or the Clipboard, newest first.
pub async fn note_history(store: &Store, ctx: &Ctx, id: i64) -> Result<Vec<NoteVersion>, Error> {
    let user_id = ctx.user_id;
    store
        .read(move |c| {
            store::notes::get(c, user_id, id)?.ok_or_else(|| not_found(id))?;
            Ok(store::notes::versions(c, id)?
                .into_iter()
                .map(|(revision, title, size, created_at)| NoteVersion {
                    revision,
                    title,
                    size,
                    created_at,
                })
                .collect())
        })
        .await
}

/// Writes an earlier revision back as a new one. Restored text was accepted once, so it is not re-scanned.
pub async fn restore_note_version(
    store: &Store,
    cfg: &config::Notes,
    ctx: &Ctx,
    id: i64,
    revision: i64,
    expected_revision: i64,
) -> Result<Note, Error> {
    let (cfg, user_id) = (cfg.clone(), ctx.user_id);
    store
        .write(ctx, move |tx| {
            let c = tx.conn();
            let r = store::notes::get(c, user_id, id)?.ok_or_else(|| not_found(id))?;
            if r.revision != expected_revision {
                return Err(conflict(c, r)?);
            }
            if r.archived_at.is_some() {
                return Err(Error::Validation(
                    "this note is in the Trash; restore it before restoring a version".into(),
                ));
            }
            let (old_title, body) = store::notes::version(c, id, revision)?.ok_or_else(|| {
                Error::NotFound(format!("revision {revision} of note {id} is not stored"))
            })?;
            // The Clipboard keeps its fixed title whatever a version says.
            let title = if r.kind == "clipboard" {
                r.title.clone()
            } else {
                old_title
            };
            check_title_free(c, user_id, &title, Some(id))?;
            overwrite(c, &cfg, &r, &title, &body, r.pinned)?;
            reload(c, user_id, id)
        })
        .await
}

pub async fn get_clipboard(store: &Store, ctx: &Ctx) -> Result<Note, Error> {
    let user_id = ctx.user_id;
    store
        .read(move |c| full(c, find_clipboard(c, user_id)?))
        .await
}

/// Overwrites the Clipboard without a revision check (last write wins); the text is stored exactly as given.
pub async fn save_clipboard(
    store: &Store,
    cfg: &config::Notes,
    ctx: &Ctx,
    body: String,
    confirm_secret: bool,
) -> Result<Note, Error> {
    check_body(&body, cfg)?;
    let (cfg, user_id) = (cfg.clone(), ctx.user_id);
    store
        .write(ctx, move |tx| {
            let c = tx.conn();
            let r = find_clipboard(c, user_id)?;
            if r.body == body {
                return full(c, r);
            }
            check_secrets(&body, &cfg, confirm_secret)?;
            overwrite(c, &cfg, &r, &r.title.clone(), &body, false)?;
            full(c, find_clipboard(c, user_id)?)
        })
        .await
}

/// Empties the Clipboard. Unless `keep_history`, its stored versions are permanently deleted too,
/// so something pasted by mistake is really gone.
pub async fn clear_clipboard(
    store: &Store,
    cfg: &config::Notes,
    ctx: &Ctx,
    keep_history: bool,
) -> Result<Note, Error> {
    let (cfg, user_id) = (cfg.clone(), ctx.user_id);
    store
        .write(ctx, move |tx| {
            let c = tx.conn();
            let r = find_clipboard(c, user_id)?;
            if keep_history {
                if !r.body.is_empty() {
                    overwrite(c, &cfg, &r, &r.title.clone(), "", false)?;
                }
            } else {
                store::notes::delete_versions(c, r.id)?;
                if !r.body.is_empty()
                    && !store::notes::update(c, r.id, r.revision, &r.title, "", false)?
                {
                    return Err(Error::Internal(
                        "the clipboard changed inside its own transaction".into(),
                    ));
                }
            }
            full(c, find_clipboard(c, user_id)?)
        })
        .await
}
