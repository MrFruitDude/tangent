//! Installed agents for the template applier tests (wave 27 fix): an agent app's user straight
//! in the database (the OAuth install is covered in agent_apps.rs), and the admin's uninstall.
//! Included with `#[path = "shared/agents.rs"] mod agents;`.
#![allow(dead_code)]

use tangent_server::Store;

fn client(name: &str) -> String {
    format!("client-{}", name.to_lowercase())
}

/// An installed agent that can be delegated issues in every team it sees; returns its user id.
pub fn install(store: &Store, owner: &str, name: &str) -> String {
    let user = store.create_user(name, None, "#777").unwrap();
    let client = client(name);
    store
        .with_conn(|c| -> rusqlite::Result<()> {
            c.execute("UPDATE users SET kind = 'system' WHERE id = ?1", [&user])?;
            c.execute(
                "INSERT INTO oauth_apps (client_id, secret_hash, name, redirect_uris, owner_id, created_at, actor_user_id) VALUES (?1, 'x', ?2, '[]', ?3, '2026-12-01', ?4)",
                rusqlite::params![client, name, owner, user],
            )?;
            c.execute(
                "INSERT INTO app_installs (client_id, actor_user_id, installer_id, scopes, team_ids, created_at, updated_at) VALUES (?1, ?2, ?3, 'read write app:assignable', '[]', '2026-12-01', '2026-12-01')",
                rusqlite::params![client, user, owner],
            )?;
            Ok(())
        })
        .unwrap();
    user
}

/// Uninstall agent `name` as an admin (`owner`) does: its sessions end, its delegations clear,
/// and its install and actor go.
pub fn uninstall(store: &Store, owner: &str, name: &str) {
    let app = tangent_server::compat::apps::app(store, &client(name)).unwrap();
    tangent_server::compat::apps::uninstall_app(store, &app, owner).unwrap();
}
