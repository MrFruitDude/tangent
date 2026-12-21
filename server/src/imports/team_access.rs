//! Linear team membership is independent of authorship. A person mentioned
//! in a discussion, including a former member, must not gain team access.
use super::{Bundle, Options, Refusal, Who, bad, internal, private_views};
use crate::{Store, access};
use rusqlite::{Connection, params};

/// Check every destination before creating even the first team.
pub(super) fn preflight(
    store: &Store,
    b: &Bundle,
    opts: &Options,
    actor: &str,
) -> Result<(), Refusal> {
    if b.source != "linear" {
        return Ok(());
    }
    let extra = b.more_teams.iter().map(|part| {
        let key = part.team_key.as_deref().unwrap_or_default().to_uppercase();
        (
            part,
            opts.more_teams
                .get(&key)
                .and_then(|choice| choice.0.as_deref()),
        )
    });
    for (part, dest) in std::iter::once((b, opts.team_id.as_deref())).chain(extra) {
        let Some(flow) = part.workflow.as_ref().filter(|w| w.visibility.is_some()) else {
            return Err(bad(
                "Reconnect to Linear to verify team visibility before importing.",
            ));
        };
        if let Some(team) = dest {
            let (private, member) = store
                .with_conn(|c| -> rusqlite::Result<_> {
                    Ok((
                        access::team_is_private(c, team)?,
                        access::is_team_member(c, team, actor)?,
                    ))
                })
                .map_err(internal)?;
            if flow.private() && !private {
                return Err(bad(
                    "Choose a private team for private or restricted Linear work.",
                ));
            }
            if private && !member {
                return Err(bad("Choose a private team you belong to."));
            }
        }
    }
    Ok(())
}

/// Existing private destinations retain their roster. A new private team
/// accepts only source members with a unique, matching account or invitation.
pub(super) fn eligible(
    c: &Connection,
    b: &Bundle,
    team: &str,
    created: bool,
    source: &str,
    person: &Who,
) -> rusqlite::Result<bool> {
    if !created {
        return match person {
            Who::Member(user) => access::is_team_member(c, team, user),
            _ => Ok(false),
        };
    }
    if !b
        .workflow
        .as_ref()
        .is_some_and(|w| w.members.contains(source))
    {
        return Ok(false);
    }
    let Some(email) = private_views::source_email(&b.people, source) else {
        return Ok(false);
    };
    match person {
        Who::Member(user) => c.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id=?1 AND lower(email)=?2 AND active=1 AND departed_at IS NULL AND kind='person')",
            params![user, email], |r| r.get(0)),
        Who::Invited(target, _) => Ok(*target == email),
        Who::External(_) => Ok(false),
    }
}
