//! The one-line installer for "This computer" and "Your own server": Docker starts the team
//! server with its launch code, the server claims it, and its tunnel gives it its address, so
//! the machine needs no open port. A nightly job pulls the newest image and starts it again on
//! the same data.
//!
//! ```text
//! curl -fsSL https://<launch host>/launch/run.sh | sh -s -- <name> <code>
//! $env:TANGENT_NAME='<name>'; $env:TANGENT_CODE='<code>'; irm https://<launch host>/launch/run.ps1 | iex
//! ```
//!
//! The scripts are the same for every launch; what differs is in the two arguments, and the code
//! is good once.

/// A name a container can take: lowercase letters, digits and dashes.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 41 && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn valid_code(code: &str) -> bool {
    !code.is_empty() && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The command the wizard shows, for a machine with a POSIX shell.
pub fn command(launch_url: &str, name: &str, code: &str) -> Result<String, String> {
    if !valid_name(name) || !valid_code(code) {
        return Err(format!("not a name a container can take: {name}"));
    }
    Ok(format!("curl -fsSL {launch_url}/launch/run.sh | sh -s -- {name} {code}"))
}

pub fn windows_command(launch_url: &str, name: &str, code: &str) -> Result<String, String> {
    if !valid_name(name) || !valid_code(code) {
        return Err(format!("not a name a container can take: {name}"));
    }
    Ok(format!("$env:TANGENT_NAME='{name}'; $env:TANGENT_CODE='{code}'; irm {launch_url}/launch/run.ps1 | iex"))
}

/// The POSIX script: checks for Docker, starts the server, and adds a nightly update where cron is.
pub fn script(launch_url: &str, image: &str) -> String {
    format!(
        r#"#!/bin/sh
# Starts a Tangent team server that a launch at {launch_url} prepared. Run with: sh -s -- <name> <code>
set -eu

name="${{1:-}}"
code="${{2:-}}"
case "$name" in ''|*[!a-z0-9-]*) echo "usage: run.sh <name> <code>" >&2; exit 2 ;; esac
case "$code" in ''|*[!A-Za-z0-9_-]*) echo "usage: run.sh <name> <code>" >&2; exit 2 ;; esac

if ! command -v docker >/dev/null 2>&1; then
  echo "Tangent runs in Docker, which is not installed here."
  echo "Install Docker Desktop (macOS, Windows) or Docker Engine (Linux), then run this line again:"
  echo "  https://docs.docker.com/get-docker/"
  exit 1
fi
if ! docker info >/dev/null 2>&1; then
  echo "Docker is installed but not running (or this user may not use it). Start Docker, then run this line again."
  exit 1
fi

container="tangent-$name"
volume="tangent-$name-data"
image="{image}"

echo "Getting Tangent…"
docker pull "$image" >/dev/null

if docker ps -a --format '{{{{.Names}}}}' | grep -qx "$container"; then
  echo "$container is already here: starting it."
  docker start "$container" >/dev/null
else
  docker run -d --name "$container" --restart unless-stopped \
    -v "$volume:/data" \
    -e TANGENT_LAUNCH_URL="{launch_url}" \
    -e TANGENT_LAUNCH_CODE="$code" \
    "$image" >/dev/null
fi

# A nightly update: the newest image, started with the same data (only where cron can run it).
# After the first start the server reads everything from /data/instance.env, so the spent code
# it was started with does no harm.
updater="$HOME/.tangent/update-$name.sh"
mkdir -p "$HOME/.tangent"
cat > "$updater" <<UPDATE
#!/bin/sh
set -eu
old=\$(docker inspect --format '{{{{.Image}}}}' "$container")
docker pull "$image" >/dev/null
new=\$(docker image inspect --format '{{{{.Id}}}}' "$image")
[ "\$old" = "\$new" ] && exit 0
docker rm -f "$container" >/dev/null
docker run -d --name "$container" --restart unless-stopped -v "$volume:/data" \\
  -e TANGENT_LAUNCH_URL="{launch_url}" "$image" >/dev/null
UPDATE
chmod 700 "$updater"
if command -v crontab >/dev/null 2>&1; then
  ( crontab -l 2>/dev/null | grep -v "$updater" || true; echo "17 3 * * * $updater >/dev/null 2>&1" ) | crontab -
fi

echo "Tangent is starting. Go back to the launch page: it moves on by itself."
"#
    )
}

/// The PowerShell script for Windows: the same start, with the name and code in `TANGENT_NAME`
/// and `TANGENT_CODE`.
pub fn powershell(launch_url: &str, image: &str) -> String {
    format!(
        r#"# Starts a Tangent team server that a launch at {launch_url} prepared.
$ErrorActionPreference = 'Stop'
$name = $env:TANGENT_NAME
$code = $env:TANGENT_CODE
if ($name -notmatch '^[a-z0-9-]+$' -or $code -notmatch '^[A-Za-z0-9_-]+$') {{ throw 'Set TANGENT_NAME and TANGENT_CODE first, as the launch page shows.' }}
if (-not (Get-Command docker -ErrorAction SilentlyContinue)) {{
  Write-Host 'Tangent runs in Docker, which is not installed here. Install Docker Desktop, then run this line again:'
  Write-Host '  https://docs.docker.com/desktop/setup/install/windows-install/'
  exit 1
}}
docker info *> $null
if ($LASTEXITCODE -ne 0) {{ Write-Host 'Docker is installed but not running. Start Docker Desktop, then run this line again.'; exit 1 }}
$container = "tangent-$name"
docker pull '{image}' | Out-Null
$existing = docker ps -a --format '{{{{.Names}}}}' | Where-Object {{ $_ -eq $container }}
if ($existing) {{ docker start $container | Out-Null }}
else {{
  docker run -d --name $container --restart unless-stopped -v "tangent-$name-data:/data" `
    -e "TANGENT_LAUNCH_URL={launch_url}" -e "TANGENT_LAUNCH_CODE=$code" '{image}' | Out-Null
}}
Write-Host 'Tangent is starting. Go back to the launch page: it moves on by itself.'
"#
    )
}
