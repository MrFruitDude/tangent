//! Personal views never pass through the importing admin's replica.
//! The first synced row must already have its final owner. Keep invitations
//! outside the views table until the account has joined and has team access.
use super::{Who, model::Person};
use crate::{
    auth::normalize_email,
    schema::VIEWS,
    store::{Ctx, record},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value as Json;
use std::collections::HashMap;

pub(super) struct Plan {
    pub view_id: String,
    pub external_id: String,
    pub data: Json,
    pub teams: Vec<String>,
    pub email: String,
    pub recipient: Recipient,
}

pub(super) enum Recipient {
    Member(String),
    Invitation(String),
}

pub(super) fn source_email(people: &[Person], id: &str) -> Option<String> {
    let mut matches = people.iter().filter(|p| p.id == id);
    let email = normalize_email(matches.next()?.email.as_deref()?)?;
    if matches.next().is_some()
        || people.iter().any(|p| {
            p.id != id && p.email.as_deref().and_then(normalize_email).as_ref() == Some(&email)
        })
    {
        return None;
    }
    Some(email)
}

pub(super) fn recipient(
    email: &str,
    mapped: Option<&Who>,
    invites: &HashMap<String, String>,
) -> Option<Recipient> {
    match mapped? {
        Who::Member(user) => Some(Recipient::Member(user.clone())),
        Who::Invited(target, _) if target == email => {
            Some(Recipient::Invitation(invites.get(email)?.clone()))
        }
        _ => None,
    }
}

pub(super) fn waiting(c: &Connection, id: &str, now: i64) -> rusqlite::Result<bool> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM import_pending_views p JOIN invites i ON i.id=p.invite_id
        WHERE p.id=?1 AND i.accepted_at IS NULL AND i.revoked_at IS NULL AND i.expires_ms>?2)",
        params![id, now],
        |r| r.get(0),
    )
}

pub(super) fn save(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    import: &str,
    plan: &Plan,
) -> rusqlite::Result<bool> {
    match &plan.recipient {
        Recipient::Member(user) => create(
            tx,
            ctx,
            &plan.view_id,
            user,
            &plan.email,
            &plan.teams,
            &plan.data,
        ),
        Recipient::Invitation(invite) => Ok(tx.execute(
            "INSERT INTO import_pending_views(id,import_id,invite_id,email,teams,data)
                SELECT ?1,?2,id,email,?5,?6 FROM invites WHERE id=?3 AND email=?4 AND role!='guest'
                AND accepted_at IS NULL AND revoked_at IS NULL AND expires_ms>?7",
            params![
                plan.view_id,
                import,
                invite,
                plan.email,
                serde_json::json!(plan.teams).to_string(),
                plan.data.to_string(),
                ctx.now_ms
            ],
        )? == 1),
    }
}

fn create(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    id: &str,
    user: &str,
    email: &str,
    teams: &[String],
    data: &Json,
) -> rusqlite::Result<bool> {
    let target = tx
        .query_row(
            "SELECT id FROM users WHERE kind='person' AND active=1 AND departed_at IS NULL AND role!='guest'
        AND lower(trim(email))=?1 GROUP BY lower(trim(email)) HAVING count(*)=1",
            [email],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    if target.as_deref() != Some(user) || (teams.is_empty() && data["kind"] != "initiatives") {
        return Ok(false);
    }
    let access = crate::access::Access::for_user(tx, user)?;
    for team in teams {
        if !access.sees_team(team)
            || !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM teams WHERE id=?1 AND deleted_at IS NULL AND retired_at IS NULL)",
                [team],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok(false);
        }
    }
    // A fresh UUID marks only this view's source owner in user predicates.
    let (kind, filters) = match data["kind"].as_str().unwrap_or("issues") {
        "initiatives" => {
            if !data["team_id"].is_null() || !crate::initiatives::settings(tx)?.enabled {
                return Ok(false);
            }
            let Some(filters) = super::linear::project_views::resolve_initiative(
                &data["filters"],
                |field, value| match field {
                    "owner" if value == id => Some(user.to_owned()),
                    "team" if !teams.iter().any(|team| team == value) => None,
                    _ => Some(value.to_owned()),
                },
            ) else {
                return Ok(false);
            };
            // Recheck owners named by the saved filter after sign-up.
            for c in filters["conditions"].as_array().into_iter().flatten().filter(|c| c["field"] == "owner") {
                for value in c["values"].as_array().into_iter().flatten() {
                    if !tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM users WHERE id=?1 AND active=1 AND departed_at IS NULL AND kind='person' AND role!='guest')",
                        [value.as_str().unwrap_or_default()], |r| r.get::<_, bool>(0),
                    )? {
                        return Ok(false);
                    }
                }
            }
            ("initiatives", filters)
        }
        "projects" => {
            let workspace = data["team_id"].is_null();
            if !workspace && !teams.iter().any(|team| data["team_id"] == *team) {
                return Ok(false);
            }
            let Some(filters) =
                super::linear::project_views::resolve(&data["filters"], teams, workspace, |field, value| {
                    Some(
                        if field == "lead" && value == id {
                            user
                        } else {
                            value
                        }
                        .to_owned(),
                    )
                })
            else {
                return Ok(false);
            };
            // An initiative can have been removed or made private while
            // the owner was waiting for the invitation.
            for c in filters["conditions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| c["field"] == "initiative")
            {
                for value in c["values"].as_array().into_iter().flatten() {
                    let Some(row) = crate::store::read_row(
                        tx,
                        &crate::initiatives::INITIATIVES,
                        value.as_str().unwrap_or_default(),
                    )?
                    else {
                        return Ok(false);
                    };
                    if !row["deleted_at"].is_null() || !access.sees_row(tx, "initiatives", &row)? {
                        return Ok(false);
                    }
                }
            }
            ("projects", filters)
        }
        "issues" => {
            let Some(filters) = super::linear_views::resolve(&data["filters"], |field, value| {
                use crate::viewfilter::Field;
                Some(
                    if matches!(field, Field::Assignee | Field::Creator) && value == id {
                        user
                    } else {
                        value
                    }
                    .to_owned(),
                )
            }) else {
                return Ok(false);
            };
            ("issues", filters)
        }
        _ => return Ok(false),
    };
    tx.execute(
        "INSERT INTO views(id,name,description,team_id,owner_id,shared,filters,created_at,updated_at,display,kind)
        VALUES(?1,?2,?3,?4,?5,0,?6,?7,?7,?8,?9)",
        params![
            id,
            data["name"].as_str(),
            data["description"].as_str(),
            data["team_id"].as_str(),
            user,
            filters.to_string(),
            ctx.ts,
            data["display"].as_object().map(|_| data["display"].to_string()).unwrap_or_else(|| "{}".to_string()),
            kind
        ],
    )?;
    record(tx, ctx, &VIEWS, id, None)?;
    Ok(true)
}

pub(super) fn accept(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    invite: &str,
    user: &str,
) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare(
        "SELECT p.id,p.email,p.teams,p.data FROM import_pending_views p JOIN imports i ON p.import_id=i.id
        WHERE p.invite_id=?1 AND i.status IN ('running','done')",
    )?;
    let rows = stmt.query_map([invite], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    for row in rows {
        let (id, email, teams, data) = row?;
        if let (Ok(teams), Ok(data)) = (
            serde_json::from_str::<Vec<String>>(&teams),
            serde_json::from_str::<Json>(&data),
        ) {
            create(tx, ctx, &id, user, &email, &teams, &data)?;
        }
    }
    tx.execute(
        "DELETE FROM import_pending_views WHERE invite_id=?1",
        [invite],
    )?;
    Ok(())
}
