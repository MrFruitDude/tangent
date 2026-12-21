//! "This computer" and "Your own server": nothing to sign in to. The wizard shows one line that
//! starts the server in Docker with its launch code (`launch/installer.rs`); the claim says it
//! started.
//!
//! Assumes: Docker on the machine, and that it can reach the launch host and Cloudflare
//! outbound. "This computer" is reachable while it is on, through its tunnel.

use super::{Action, Context};

pub fn deploy(cx: &mut Context<'_>) -> Result<Action, String> {
    let url = cx.launch_url().to_string();
    let command = crate::launch::installer::command(&url, &cx.launch.slug, &cx.code)?;
    let windows = crate::launch::installer::windows_command(&url, &cx.launch.slug, &cx.code)?;
    Ok(Action::Command { command, windows: Some(windows) })
}
