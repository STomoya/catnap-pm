use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::core::store::idempotency::NewKey;
use crate::core::store::{self, Store, Tx};
use crate::core::types::{now_utc, utc_string};
use crate::core::{Actor, Ctx, Error};

const MIN_KEY_CHARS: usize = 8;
const MAX_KEY_CHARS: usize = 128;
const KEY_LIFETIME: SignedDuration = SignedDuration::from_hours(24);

/// SHA-256 hex of the tool name and the arguments in canonical form (sorted keys,
/// `idempotency_key` removed). Also used by the loop guard to recognize identical calls.
pub fn request_hash(tool: &str, args: &Value) -> String {
    let mut canonical = String::new();
    write_canonical(args, true, &mut canonical);
    let mut h = Sha256::new();
    h.update(tool.as_bytes());
    h.update(b"\n");
    h.update(canonical.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// Key order must not matter, and serde_json may preserve insertion order, so sort explicitly.
fn write_canonical(v: &Value, top: bool, out: &mut String) {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map
                .keys()
                .filter(|k| !(top && k.as_str() == "idempotency_key"))
                .collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*k).clone()).to_string());
                out.push(':');
                write_canonical(&map[k.as_str()], false, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, false, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// An idempotency key with the request it protects.
#[derive(Debug, Clone)]
pub struct Idem {
    pub tool: &'static str,
    pub key: String,
    pub request_hash: String,
}

impl Idem {
    pub fn new(tool: &'static str, key: String, args: &Value) -> Result<Idem, Error> {
        let n = key.chars().count();
        if !(MIN_KEY_CHARS..=MAX_KEY_CHARS).contains(&n) {
            return Err(Error::Validation(format!(
                "idempotency_key must be {MIN_KEY_CHARS} to {MAX_KEY_CHARS} characters"
            )));
        }
        Ok(Idem {
            tool,
            request_hash: request_hash(tool, args),
            key,
        })
    }
}

/// A fresh result, or the stored response of an earlier identical request.
#[derive(Debug)]
pub enum Replayable<T> {
    Fresh(T),
    Replayed(Value),
}

/// Runs `f` once per `(actor, key)`: replays a matching earlier response, rejects a reused key,
/// or performs the write and stores its response in the same transaction.
pub(crate) fn run<T: Serialize>(
    tx: &mut Tx,
    idem: &Idem,
    f: impl FnOnce(&mut Tx) -> Result<T, Error>,
) -> Result<Replayable<T>, Error> {
    let cutoff = cutoff()?;
    if let Some(found) = store::idempotency::find(tx.conn(), tx.actor(), &idem.key)?
        && found.created_at >= cutoff
    {
        if found.tool == idem.tool && found.request_hash == idem.request_hash {
            let stored = serde_json::from_str(&found.response)
                .map_err(|e| Error::Internal(format!("stored idempotent response: {e}")))?;
            return Ok(Replayable::Replayed(stored));
        }
        return Err(Error::IdempotencyKeyReused);
    }
    let out = f(tx)?;
    let response = serde_json::to_string(&out)
        .map_err(|e| Error::Internal(format!("serializing idempotent response: {e}")))?;
    store::idempotency::put(
        tx.conn(),
        &NewKey {
            actor: tx.actor(),
            key: &idem.key,
            tool: idem.tool,
            request_hash: &idem.request_hash,
            response: &response,
            created_at: &now_utc(),
        },
    )?;
    Ok(Replayable::Fresh(out))
}

/// Deletes keys older than 24 hours (housekeeping; writes no events).
pub async fn purge_expired(store: &Store) -> Result<usize, Error> {
    let cutoff = cutoff()?;
    let ctx = Ctx {
        user_id: 1,
        actor: Actor::Me,
    };
    store
        .write(&ctx, move |tx| {
            store::idempotency::purge_before(tx.conn(), &cutoff)
        })
        .await
}

fn cutoff() -> Result<String, Error> {
    let t = Timestamp::now()
        .checked_sub(KEY_LIFETIME)
        .map_err(|e| Error::Internal(format!("computing idempotency cutoff: {e}")))?;
    Ok(utc_string(t))
}
