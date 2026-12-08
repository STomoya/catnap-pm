use rusqlite::Connection;
use serde::Serialize;
use unicode_normalization::UnicodeNormalization;

use crate::config;
use crate::core::events::Diff;
use crate::core::store::documents::{self as docs, DocRow};
use crate::core::store::{self, Store, Tx};
use crate::core::tasks::MAX_NOTE_CHARS;
use crate::core::types::{ProjectKey, now_utc};
use crate::core::{Ctx, Error};

const MAX_PATH_CHARS: usize = 200;
const RESERVED: &str = ".catnap-docs.json";

/// A document's metadata, without content.
#[derive(Debug, Clone, Serialize)]
pub struct DocInfo {
    pub path: String,
    pub size: i64,
    pub revision: i64,
    pub updated_at: String,
    pub archived_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocContent {
    #[serde(flatten)]
    pub info: DocInfo,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct WriteDoc {
    pub project: ProjectKey,
    pub path: String,
    pub content: String,
    pub expected_revision: Option<i64>,
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DeleteDoc {
    pub project: ProjectKey,
    pub path: String,
    pub expected_revision: Option<i64>,
    pub note: Option<String>,
}

/// Normalizes a document path to NFC and validates it against spec 5.12's path rules.
pub fn normalize_path(p: &str) -> Result<String, Error> {
    let path: String = p.nfc().collect();
    let bad = |why: &str| {
        Err(Error::Validation(format!(
            "invalid document path {path:?}: {why}"
        )))
    };
    let len = path.chars().count();
    if len == 0 || len > MAX_PATH_CHARS {
        return bad("must be 1 to 200 characters");
    }
    if path.contains('\\') || path.contains('\0') {
        return bad("must not contain a backslash or NUL");
    }
    if path
        .split('/')
        .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return bad("must be relative, with no empty, '.' or '..' segment");
    }
    if path == RESERVED {
        return bad("this name is reserved for `catnap docs pull`");
    }
    Ok(path)
}

/// Creates, overwrites or revives a document (spec 5.12 write rules, checked in order).
pub async fn write_document(
    store: &Store,
    ctx: &Ctx,
    limits: &config::Documents,
    w: WriteDoc,
) -> Result<DocInfo, Error> {
    let path = normalize_path(&w.path)?;
    validate_content(&w.content, limits.max_bytes)?;
    validate_note(&w.note)?;
    let limits = limits.clone();
    store
        .write(ctx, move |tx| {
            let project_id = project_id(tx.conn(), &w.project)?;
            let existing = docs::find(tx.conn(), project_id, &path)?;
            let mut op = WriteOp {
                tx,
                limits: &limits,
                project_id,
                w: &w,
                path: &path,
            };
            match existing {
                Some(d) if d.archived_at.is_none() && d.content == w.content => Ok(info(d)),
                Some(d) if d.archived_at.is_some() => op.revive(d),
                Some(d) => op.overwrite(d),
                None => op.create(),
            }
        })
        .await
}

struct WriteOp<'a, 'c> {
    tx: &'a mut Tx<'c>,
    limits: &'a config::Documents,
    project_id: i64,
    w: &'a WriteDoc,
    path: &'a str,
}

impl WriteOp<'_, '_> {
    fn create(&mut self) -> Result<DocInfo, Error> {
        if self.w.expected_revision.is_some() {
            return Err(Error::NotFound(format!(
                "document {} not found; omit expected_revision to create it",
                self.path
            )));
        }
        self.check_new_live_path()?;
        let size = byte_len(&self.w.content)?;
        let id = docs::insert(
            self.tx.conn(),
            self.project_id,
            self.path,
            &self.w.content,
            size,
        )?;
        self.enforce_project_quota()?;
        let mut diff = Diff::default();
        diff.field("revision", &None, &Some(1));
        diff.field("size", &None, &Some(size));
        self.tx.event(
            "document",
            id,
            "create",
            Some(&diff),
            self.w.note.as_deref(),
        )?;
        self.reload(id)
    }

    fn revive(&mut self, d: DocRow) -> Result<DocInfo, Error> {
        if self.w.expected_revision.is_some_and(|r| r != d.revision) {
            return Err(conflict(d));
        }
        self.check_new_live_path()?;
        docs::set_archived(self.tx.conn(), d.id, None)?;
        if d.content == self.w.content {
            self.tx
                .event("document", d.id, "revive", None, self.w.note.as_deref())?;
            return self.reload(d.id);
        }
        self.replace_content(d)
    }

    fn overwrite(&mut self, d: DocRow) -> Result<DocInfo, Error> {
        if self.w.expected_revision != Some(d.revision) {
            return Err(conflict(d));
        }
        self.replace_content(d)
    }

    fn replace_content(&mut self, d: DocRow) -> Result<DocInfo, Error> {
        let size = byte_len(&self.w.content)?;
        let revision = d.revision + 1;
        docs::insert_version(self.tx.conn(), &d, self.tx.actor())?;
        docs::set_content(
            self.tx.conn(),
            d.id,
            &self.w.content,
            size,
            revision,
            &now_utc(),
        )?;
        self.prune_document(d.id, size)?;
        self.enforce_project_quota()?;
        let mut diff = Diff::default();
        diff.field("revision", &d.revision, &revision);
        diff.field("size", &d.size, &size);
        self.tx.event(
            "document",
            d.id,
            "update",
            Some(&diff),
            self.w.note.as_deref(),
        )?;
        self.reload(d.id)
    }

    /// Path collisions and the live-document count, for a path that is about to become live.
    fn check_new_live_path(&self) -> Result<(), Error> {
        if let Some(other) = docs::colliding_path(self.tx.conn(), self.project_id, self.path)? {
            return Err(Error::Validation(format!(
                "document path {} collides with existing path {other} (letter case or file/directory clash)",
                self.path
            )));
        }
        let max = i64::from(self.limits.max_per_project);
        if docs::live_count(self.tx.conn(), self.project_id)? >= max {
            return Err(Error::Validation(format!(
                "the project already has {max} documents; delete some first"
            )));
        }
        Ok(())
    }

    /// Keeps the newest `keep_versions` versions within the per-document byte quota.
    fn prune_document(&self, doc_id: i64, current_size: i64) -> Result<(), Error> {
        let keep = self.limits.keep_versions as usize;
        let mut total = current_size;
        for (i, (vid, size)) in docs::versions(self.tx.conn(), doc_id)?
            .into_iter()
            .enumerate()
        {
            total += size;
            if i >= keep || u64::try_from(total).unwrap_or(u64::MAX) > self.limits.max_total_bytes {
                docs::delete_version(self.tx.conn(), vid)?;
            }
        }
        Ok(())
    }

    /// Drops the project's oldest versions until it fits; rejects the write if current contents alone do not.
    fn enforce_project_quota(&self) -> Result<(), Error> {
        let c = self.tx.conn();
        let max = i64::try_from(self.limits.max_project_bytes).unwrap_or(i64::MAX);
        let mut total = docs::project_bytes(c, self.project_id)?;
        while total > max {
            let Some((vid, size)) = docs::oldest_version(c, self.project_id)? else {
                return Err(Error::Validation(format!(
                    "project storage full: documents use more than {max} bytes; delete or shrink some"
                )));
            };
            docs::delete_version(c, vid)?;
            total -= size;
        }
        Ok(())
    }

    fn reload(&self, id: i64) -> Result<DocInfo, Error> {
        reload(self.tx.conn(), self.project_id, id)
    }
}

/// Reads a document, or one of its stored older revisions. Archived documents are readable.
pub async fn read_document(
    store: &Store,
    project: &ProjectKey,
    path: String,
    revision: Option<i64>,
) -> Result<DocContent, Error> {
    let path = normalize_path(&path)?;
    let project = project.clone();
    store
        .read(move |c| {
            let d = find_doc(c, &project, &path)?;
            match revision {
                Some(r) if r != d.revision => {
                    let (content, size, created_at) =
                        docs::version(c, d.id, r)?.ok_or_else(|| {
                            Error::NotFound(format!(
                                "revision {r} of {path} is not stored (never existed or pruned)"
                            ))
                        })?;
                    Ok(DocContent {
                        info: DocInfo {
                            path: d.path,
                            size,
                            revision: r,
                            updated_at: created_at,
                            archived_at: d.archived_at,
                        },
                        content,
                    })
                }
                _ => {
                    let content = d.content.clone();
                    Ok(DocContent {
                        info: info(d),
                        content,
                    })
                }
            }
        })
        .await
}

/// Lists a project's documents under an optional path prefix, ordered by path.
pub async fn list_documents(
    store: &Store,
    project: &ProjectKey,
    prefix: Option<String>,
    include_archived: bool,
) -> Result<Vec<DocInfo>, Error> {
    let prefix: String = prefix.unwrap_or_default().nfc().collect();
    let project = project.clone();
    store
        .read(move |c| {
            let pid = project_id(c, &project)?;
            Ok(docs::list(c, pid, &prefix, include_archived)?
                .into_iter()
                .map(info)
                .collect())
        })
        .await
}

/// Archives a document. Deleting an already archived document is a no-op.
pub async fn delete_document(store: &Store, ctx: &Ctx, d: DeleteDoc) -> Result<DocInfo, Error> {
    let path = normalize_path(&d.path)?;
    validate_note(&d.note)?;
    store
        .write(ctx, move |tx| {
            let doc = find_doc(tx.conn(), &d.project, &path)?;
            if doc.archived_at.is_some() {
                return Ok(info(doc));
            }
            if d.expected_revision.is_some_and(|r| r != doc.revision) {
                return Err(conflict(doc));
            }
            docs::set_archived(tx.conn(), doc.id, Some(&now_utc()))?;
            tx.event("document", doc.id, "archive", None, d.note.as_deref())?;
            let pid = project_id(tx.conn(), &d.project)?;
            reload(tx.conn(), pid, doc.id)
        })
        .await
}

fn validate_content(content: &str, max_bytes: u64) -> Result<(), Error> {
    if content.contains('\0') {
        return Err(Error::Validation(
            "document content must be text without NUL bytes".into(),
        ));
    }
    if content.len() as u64 > max_bytes {
        return Err(Error::Validation(format!(
            "document content is {} bytes, over the {max_bytes}-byte limit; split it into several documents",
            content.len()
        )));
    }
    Ok(())
}

fn validate_note(note: &Option<String>) -> Result<(), Error> {
    if note
        .as_ref()
        .is_some_and(|n| n.chars().count() > MAX_NOTE_CHARS)
    {
        return Err(Error::Validation(format!(
            "note must be at most {MAX_NOTE_CHARS} characters"
        )));
    }
    Ok(())
}

fn byte_len(content: &str) -> Result<i64, Error> {
    i64::try_from(content.len()).map_err(|e| Error::Internal(e.to_string()))
}

fn project_id(c: &Connection, key: &ProjectKey) -> Result<i64, Error> {
    store::projects::get_by_key(c, key.as_str())?
        .map(|p| p.id)
        .ok_or_else(|| {
            Error::NotFound(format!(
                "project {key} not found; call list_projects to find keys"
            ))
        })
}

fn find_doc(c: &Connection, project: &ProjectKey, path: &str) -> Result<DocRow, Error> {
    let pid = project_id(c, project)?;
    docs::find(c, pid, path)?.ok_or_else(|| {
        Error::NotFound(format!(
            "document {path} not found in {project}; call list_documents to find paths"
        ))
    })
}

fn reload(c: &Connection, project_id: i64, id: i64) -> Result<DocInfo, Error> {
    docs::by_id(c, project_id, id)?.map(info).ok_or_else(|| {
        Error::Internal(format!("document {id} vanished inside its own transaction"))
    })
}

fn info(d: DocRow) -> DocInfo {
    DocInfo {
        path: d.path,
        size: d.size,
        revision: d.revision,
        updated_at: d.updated_at,
        archived_at: d.archived_at,
    }
}

/// Decision 12: a document conflict carries the current metadata, never the content.
fn conflict(d: DocRow) -> Error {
    let current_revision = d.revision;
    let message = format!(
        "{} changed since you read it (now revision {current_revision}); re-read it and retry",
        d.path
    );
    match serde_json::to_value(info(d)) {
        Ok(current) => Error::Conflict {
            message,
            current_revision,
            current,
        },
        Err(e) => Error::Internal(e.to_string()),
    }
}

/// A stored earlier revision of a document.
#[derive(Debug, Clone, Serialize)]
pub struct DocVersion {
    pub revision: i64,
    pub size: i64,
    pub actor: String,
    pub created_at: String,
}

/// Stored earlier revisions, newest first; the current revision is not included.
pub async fn document_history(
    store: &Store,
    project: &ProjectKey,
    path: &str,
) -> Result<Vec<DocVersion>, Error> {
    let path = normalize_path(path)?;
    let project = project.clone();
    store
        .read(move |c| {
            let d = find_doc(c, &project, &path)?;
            Ok(docs::history(c, d.id)?
                .into_iter()
                .map(|(revision, size, actor, created_at)| DocVersion {
                    revision,
                    size,
                    actor,
                    created_at,
                })
                .collect())
        })
        .await
}

/// `(live documents, bytes stored)` for the project, measured the way the limits count them.
pub async fn document_usage(store: &Store, project: &ProjectKey) -> Result<(i64, i64), Error> {
    let project = project.clone();
    store
        .read(move |c| {
            let pid = project_id(c, &project)?;
            Ok((docs::live_count(c, pid)?, docs::project_bytes(c, pid)?))
        })
        .await
}
