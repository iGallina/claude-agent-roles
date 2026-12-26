//! `chain cancel`: the owner stops a chain and the child it left running, also in the middle of a
//! turn. It reads the columns of
//! the chain only, so it also works for a spec that does not parse.
use super::chain_role;
use super::moves::{busy, write};
use crate::error::{ERR, Fail, Res};
use crate::leases::{self, Lease};
use crate::ledger::{Ledger, db, refuse};
use crate::runner::still_live;
use rusqlite::{OptionalExtension, params};

/// Retires and archives every child of chain `id`, closes their unread rows and marks the chain
/// `cancelled`. Only the owner of an `open` or `woken` chain may do it.
pub(super) fn cancel(l: &Ledger, id: &str, who: &Lease) -> Res<()> {
    let sessions = write(l, || {
        let chain: Option<(String, String, String)> = l
            .conn
            .query_row(
                "SELECT owner, scope, state FROM chains WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db)?;
        let Some((owner, scope, state)) = chain else {
            return Err(refuse("GEN-6", format!("there is no chain {id:?}")));
        };
        if owner != who.role_key || scope != who.scope {
            return Err(refuse("GEN-6", format!("only {owner} may cancel chain {id}")));
        }
        if state != "open" && state != "woken" {
            return Err(refuse("GEN-6", format!("chain {id} is already {state}")));
        }
        let address = chain_role(id);
        let mut sessions = Vec::new();
        for child in leases::active_children(l.conn)? {
            if child.reply_to_role.as_deref() != Some(address.as_str()) {
                continue;
            }
            leases::retire(l.conn, &child.role_key, &l.now_text())?;
            l.conn
                .execute(
                    "UPDATE messages SET status = 'closed' WHERE to_role = ?1 AND status = 'queued'",
                    [&child.role_key],
                )
                .map_err(db)?;
            sessions.extend(child.holder_session_id);
        }
        for sql in [
            "UPDATE messages SET status = 'closed' WHERE to_role = ?1 AND status = 'queued'",
            "UPDATE chain_steps SET state = 'closed', result = 'cancelled'
             WHERE 'chain+' || chain = ?1 AND state <> 'closed'",
            "UPDATE chains SET state = 'cancelled' WHERE 'chain+' || id = ?1",
        ] {
            l.conn.execute(sql, params![address]).map_err(db)?;
        }
        Ok(sessions)
    })?
    .ok_or_else(busy)?;
    // A child may be in a turn: only the forced archive stops it.
    let left: Vec<String> = sessions
        .iter()
        .filter_map(|session| still_live(session, l.runner.discard(session)))
        .collect();
    if left.is_empty() {
        return Ok(());
    }
    Err(Fail {
        code: ERR,
        msg: format!("chain {id} is cancelled, but {}", left.join("; ")),
    })
}
