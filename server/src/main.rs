use tangent_server::{Store, compat, router_with, seed};
use std::sync::Arc;

const HELP: &str = "tangent-server: self-hostable sync server for Tangent

USAGE:
  tangent-server [serve] [--db PATH] [--addr HOST:PORT] [--demo] [--demo-scale N]
  tangent-server token [--db PATH] [--label NAME]
  tangent-server api-key [--db PATH] [--label NAME] [--user EMAIL]   (default: the first user)
  tangent-server import-csv FILE --team KEY [--db PATH] [--user EMAIL] [--keep-numbers]
  tangent-server import-csv --template      print the CSV template to fill in
  tangent-server mark-agent-posts [--db PATH] [--user EMAIL]   show what came in through
                      this person's MCP connections and API keys as an agent's
  tangent-server health                     exit 0 when the server answers /api/health
  tangent-server encrypt-db --db PLAIN --out ENCRYPTED   (SQLCipher builds; uses TANGENT_DB_KEY)

ENVIRONMENT:
  TANGENT_DB      database path (default ./tangent.db)
  TANGENT_ADDR    listen address (default 127.0.0.1:7878)
  TANGENT_TOKEN   if set on first start, this becomes the admin token
  TANGENT_ADMIN   admin display name on first start (default Admin)
  TANGENT_PUBLIC_URL  base URL used in issue links, webhooks and OAuth pages
                      (default http://ADDR)
  TANGENT_FILES_DIR   where uploaded files are stored (default: DB-files/ next
                      to the database, e.g. tangent-files/)
  TANGENT_MAX_UPLOAD_MB  largest accepted upload in MB (default 25)
  TANGENT_GITHUB_WEBHOOK_SECRET  secret of your GitHub App's webhook; without it
                      POST /api/github/webhook refuses every delivery
  TANGENT_SLACK_CLIENT_ID, TANGENT_SLACK_CLIENT_SECRET  your Slack app's OAuth
                      credentials (install and personal linking)
  TANGENT_SLACK_SIGNING_SECRET  your Slack app's signing secret; without it the
                      Slack callbacks refuse every request
  TANGENT_SLACK_API_URL  Slack Web API base (default https://slack.com/api)
  TANGENT_ADMIN_EMAIL admin email on first start, so the admin can sign in by email

SECURITY (docs/security.md):
  TANGENT_TLS_CERT, TANGENT_TLS_KEY  PEM certificate chain and private key: serve
                      HTTPS (HTTP/1.1 and HTTP/2) instead of plain HTTP; also
                      --tls-cert PATH --tls-key PATH. Re-read on SIGHUP and when
                      either file changes (checked every 30 s)
  TANGENT_DB_KEY, TANGENT_DB_KEY_FILE  open the database encrypted with this key
                      (needs a build with --features sqlcipher); uploaded files are
                      then encrypted too
  TANGENT_GOOGLE_CLIENT_ID, TANGENT_GOOGLE_CLIENT_SECRET  Google sign-in; the
                      redirect URI is PUBLIC_URL/auth/google/callback
  TANGENT_TRUSTED_PROXIES  addresses or CIDR ranges of your reverse proxies, e.g.
                      127.0.0.1,::1 for a proxy on the same machine. Only from these
                      are X-Forwarded-For/-Host/-Proto and X-Real-IP believed (for the
                      IP allowlist, session addresses and the audit log). Default: none

MEMBERSHIP AND SIGN-IN (docs/auth.md):
  TANGENT_SMTP_URL    SMTP server for invite and sign-in email,
                      e.g. smtps://user:pass@host:465
  TANGENT_MAIL_FROM   sender address (default Tangent <tangent@localhost>)
  TANGENT_DEV_MAIL_DIR  without SMTP: write each email as a .eml file here

NOTIFICATIONS AND INTAKE EMAIL:
  Notification email (per alert or digest) goes out through TANGENT_SMTP_URL.
  TANGENT_SMTP_LISTEN   built-in SMTP listener for intake email, e.g.
                        0.0.0.0:2525 (only takes mail for intake addresses)
  TANGENT_INBOUND_EMAIL_DOMAIN  domain of team and template intake addresses
  TANGENT_APNS_KEY_FILE, TANGENT_APNS_KEY_ID, TANGENT_APNS_TEAM_ID  APNs auth
                        key (.p8) for iPhone push; TANGENT_APNS_TOPIC is the
                        iOS bundle id (default org.tangent.Tangent)
  TANGENT_SERVER_NAME   name shown on invite and sign-in pages (default Tangent)

LAUNCH A TEAM SERVER (docs/self-hosting.md):
  TANGENT_KEYLESS=1   make missing secrets on first start and keep them in
                      instance.env beside the database (the image sets it)
  TANGENT_LAUNCH_URL, TANGENT_LAUNCH_CODE  a team server a launch host started:
                      claims its settings once on first start
  TANGENT_LAUNCH_HOST=true  serve the launch wizard at /launch; with
                      TANGENT_LAUNCH_CLOUDFLARE_TOKEN, _ACCOUNT_ID, _ZONE_ID,
                      TANGENT_LAUNCH_SHARED_DOMAIN, TANGENT_LAUNCH_NAME_SUFFIX
                      (default -tangent), TANGENT_LAUNCH_IMAGE,
                      TANGENT_LAUNCH_AWS_TEMPLATE_URL,
                      TANGENT_LAUNCH_RAILWAY_CLIENT_ID and _SECRET, and the
                      TANGENT_GOOGLE_* client
  TANGENT_LAUNCHER_URL  the launch host the apps open for a new team

GRAPHQL API:
  POST /graphql serves the GraphQL API. Mint a personal API key with
  `tangent-server api-key` and point @linear/sdk at it:
  new LinearClient({ apiKey, apiUrl: 'http://ADDR/graphql' })

INTEGRATIONS (docs/integrations/):
  POST /mcp                    MCP endpoint for AI agents (Bearer API key)
  POST /api/github/webhook     GitHub App webhooks (signed)
  POST /api/inbound/TOKEN      create an issue from JSON; tokens via /api/inbound-tokens
  POST /api/slack/events       Slack Events API (signed); /api/slack/interactions too
";

fn arg(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

fn health(addr: &str) -> anyhow::Result<()> {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    stream.write_all(b"GET /api/health HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut head = [0u8; 16];
    let n = stream.read(&mut head)?;
    anyhow::ensure!(String::from_utf8_lossy(&head[..n]).contains(" 200"), "the server did not answer 200");
    Ok(())
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{HELP}");
        return Ok(());
    }
    // `tangent-server health`: the container's healthcheck (Dockerfile), with no curl in the image.
    if args.first().map(String::as_str) == Some("health") {
        let addr = std::env::var("TANGENT_ADDR").unwrap_or_else(|_| "127.0.0.1:7878".into()).replace("0.0.0.0", "127.0.0.1");
        return health(&addr);
    }
    let db = arg(&args, "--db").or_else(|| std::env::var("TANGENT_DB").ok()).unwrap_or_else(|| "tangent.db".into());
    // Keyless first start and the launch claim (launch/bootstrap.rs), while this process is
    // still one thread: what it returns goes into the environment before anything reads it.
    let serving = args.first().is_none_or(|a| a == "serve" || a.starts_with("--"));
    let mut from_file: Vec<String> = vec![];
    if serving {
        let once = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let outcome = once.block_on(tangent_server::launch::bootstrap::run(tangent_server::launch::bootstrap::Inputs::from_process(&db)))?;
        drop(once);
        if outcome.claimed {
            tracing::info!("claimed this server's launch; its settings are in {}", outcome.file.as_ref().map(|f| f.display().to_string()).unwrap_or_default());
        }
        if !outcome.made.is_empty() {
            tracing::info!("made {} and kept them in {}", outcome.made.join(", "), outcome.file.as_ref().map(|f| f.display().to_string()).unwrap_or_default());
        }
        for (k, v) in outcome.vars {
            // SAFETY: no other thread exists yet; the runtime below starts after this.
            unsafe { std::env::set_var(&k, v) };
            from_file.push(k);
        }
    } else if !args.iter().any(|a| a == "--template") {
        // These work on a database that is there. Opening another path would make an empty one.
        anyhow::ensure!(std::path::Path::new(&db).is_file(), "there is no Tangent database at {db}. Say where it is with --db PATH or TANGENT_DB");
        // Its key may be in the server's own file beside it.
        let file = std::path::Path::new(&db).with_file_name(tangent_server::launch::bootstrap::FILE);
        for (k, v) in tangent_server::launch::bootstrap::read(&file) {
            if std::env::var_os(&k).is_none_or(|v| v.is_empty()) {
                // SAFETY: no other thread exists yet, as above.
                unsafe { std::env::set_var(&k, v) };
            }
        }
    }
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(serve(args, db, from_file))
}

async fn serve(args: Vec<String>, db: String, from_file: Vec<String>) -> anyhow::Result<()> {
    if args.first().map(String::as_str) == Some("import-csv") && args.iter().any(|a| a == "--template") {
        print!("{}", tangent_server::imports::csv::template());
        return Ok(());
    }
    let db_key = tangent_server::security::encryption::key_from_env()?;
    if args.first().map(String::as_str) == Some("encrypt-db") {
        let out = arg(&args, "--out").ok_or_else(|| anyhow::anyhow!("usage: tangent-server encrypt-db --db PLAIN --out ENCRYPTED (with TANGENT_DB_KEY)"))?;
        let key = db_key.ok_or_else(|| anyhow::anyhow!("set TANGENT_DB_KEY (or TANGENT_DB_KEY_FILE) to the new key"))?;
        tangent_server::security::encryption::encrypt_copy(&db, &out, &key)?;
        println!("encrypted copy written to {out}; start the server with --db {out} and the same key");
        return Ok(());
    }
    let store = Store::open_keyed(&db, db_key.as_deref())?;
    if let Ok(dir) = std::env::var("TANGENT_FILES_DIR")
        && !dir.is_empty()
    {
        store.set_files_dir(Some(dir.into()));
    }
    // Reverse proxies whose forwarding headers are believed (audit::resolve_client).
    store.set_trusted_proxies(tangent_server::audit::trusted_proxies_from_env()?);
    if let Some(mb) = std::env::var("TANGENT_MAX_UPLOAD_MB").ok().and_then(|v| v.parse::<usize>().ok()) {
        store.set_max_upload(mb.max(1) * 1024 * 1024);
    }

    if args.first().map(String::as_str) == Some("token") {
        let user = store.first_user().ok_or_else(|| anyhow::anyhow!("no users yet; start the server once first"))?;
        let label = arg(&args, "--label").unwrap_or_else(|| "cli".into());
        println!("{}", store.create_token(&user, &label)?);
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("api-key") {
        let user = match arg(&args, "--user") {
            Some(email) => store.user_by_email(&email).ok_or_else(|| anyhow::anyhow!("no user with email {email}. Without --user the key is for the first user"))?,
            None => store.first_user().ok_or_else(|| anyhow::anyhow!("no users yet; start the server once first"))?,
        };
        let label = arg(&args, "--label").unwrap_or_else(|| "cli".into());
        println!("{}", compat::create_personal_key(&store, &user, &label)?);
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("mark-agent-posts") {
        let user = match arg(&args, "--user") {
            Some(email) => store.user_by_email(&email).ok_or_else(|| anyhow::anyhow!("no user with email {email}. Without --user it is the first user"))?,
            None => store.first_user().ok_or_else(|| anyhow::anyhow!("no users yet; start the server once first"))?,
        };
        let n = tangent_server::agent_identity::mark_earlier(&store, &user, &["mcp", "linear-api"])?;
        println!("{n} earlier posts now show as written by an unnamed agent");
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("import-csv") {
        let file = args.get(1).filter(|f| !f.starts_with("--")).ok_or_else(|| anyhow::anyhow!("usage: tangent-server import-csv FILE --team KEY"))?;
        let team = arg(&args, "--team").ok_or_else(|| anyhow::anyhow!("say which team with --team KEY (a new team is created if none has that key)"))?;
        let user = match arg(&args, "--user") {
            Some(email) => store.user_by_email(&email).ok_or_else(|| anyhow::anyhow!("no user with email {email}"))?,
            None => store.first_user().ok_or_else(|| anyhow::anyhow!("no users yet; start the server once first"))?,
        };
        let text = std::fs::read_to_string(file)?;
        let name = std::path::Path::new(file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let out = tangent_server::imports::import_csv(&store, &user, &team, &text, &name, args.iter().any(|a| a == "--keep-numbers")).map_err(|(_, e)| anyhow::anyhow!(e))?;
        println!("{}", tangent_server::imports::summary_line(&out, &team));
        return Ok(());
    }

    if store.user_count() == 0 {
        let name = std::env::var("TANGENT_ADMIN").unwrap_or_else(|_| "Admin".into());
        let admin = store.create_user(&name, std::env::var("TANGENT_ADMIN_EMAIL").ok().filter(|e| !e.is_empty()).as_deref(), "#6E79D6")?;
        tangent_server::auth::set_role(&store, &admin, "owner")?;
        let token = match std::env::var("TANGENT_TOKEN") {
            Ok(t) if !t.is_empty() => {
                store.add_token(&admin, &t, "env")?;
                t
            }
            _ => store.create_token(&admin, "first-run")?,
        };
        let launched = std::env::var("TANGENT_LAUNCH_CLAIMED").is_ok_and(|v| !v.is_empty());
        if args.iter().any(|a| a == "--demo") {
            seed::demo(&store, &admin)?;
        } else if launched {
            // A launched team's first team carries its name (launch/team.rs).
            let name = std::env::var("TANGENT_SERVER_NAME").unwrap_or_else(|_| "My Team".into());
            seed::create_team(&store, &admin, &tangent_server::launch::team::team_key(&name), &name, "#6E79D6")?;
        } else {
            seed::create_team(&store, &admin, "TEAM", "My Team", "#6E79D6")?;
        }
        if from_file.iter().any(|k| k == "TANGENT_TOKEN") {
            // Made by a keyless first start: it stays in the file, never in a log.
            println!("\n  Tangent workspace created at {db}\n  The admin token is in instance.env beside the database.\n");
        } else {
            println!("\n  Tangent workspace created at {db}\n  Admin token (keep it safe): {token}\n");
        }
        if let Some(n) = arg(&args, "--demo-scale").and_then(|n| n.parse::<usize>().ok()) {
            let t = std::time::Instant::now();
            seed::scale(&store, &admin, n)?;
            println!("  Seeded {n} extra issues in {:?}", t.elapsed());
        }
    }

    // A launched team server: its launch's workspace settings, once, and its tunnel (launch/team.rs).
    if let Some(claimed) = tangent_server::launch::team::Claimed::from_env()
        && tangent_server::launch::team::apply(&store, &claimed)?
    {
        tracing::info!("applied this server's launch settings");
    }
    let addr = arg(&args, "--addr").or_else(|| std::env::var("TANGENT_ADDR").ok()).unwrap_or_else(|| "127.0.0.1:7878".into());
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    // A bundled helper serves only a loopback address and exits with the desktop app.
    if args.iter().any(|a| a == "--desktop-parent") {
        anyhow::ensure!(listener.local_addr()?.ip().is_loopback(), "desktop helpers require loopback");
        std::thread::spawn(|| {
            let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
            std::process::exit(0);
        });
        eprintln!("TANGENT_BOUND");
    }
    // Built-in HTTPS (security/tls.rs).
    let cert = arg(&args, "--tls-cert").or_else(|| std::env::var("TANGENT_TLS_CERT").ok()).filter(|s| !s.is_empty());
    let key = arg(&args, "--tls-key").or_else(|| std::env::var("TANGENT_TLS_KEY").ok()).filter(|s| !s.is_empty());
    let tls = match (cert, key) {
        (Some(c), Some(k)) => Some(tangent_server::security::tls::Reloading::load(c.as_ref(), k.as_ref())?),
        (None, None) => None,
        _ => anyhow::bail!("set both TANGENT_TLS_CERT and TANGENT_TLS_KEY (or --tls-cert and --tls-key)"),
    };
    tracing::info!("tangent-server listening on {}://{addr}", if tls.is_some() { "https" } else { "http" });
    let store = Arc::new(store);
    let mut config = compat::Config::from_env(&addr);
    if tls.is_some() && std::env::var("TANGENT_PUBLIC_URL").map_or(true, |u| u.is_empty()) {
        config.public_url = format!("https://{}", compat::reachable(&addr));
    }
    let local = addr.parse::<std::net::SocketAddr>().map_or_else(|_| addr.starts_with("localhost:"), |a| a.ip().is_loopback());
    if !local && std::env::var("TANGENT_PUBLIC_URL").map_or(true, |u| u.is_empty()) {
        tracing::warn!("TANGENT_PUBLIC_URL is not set, so assistants cannot sign in from other computers and links point to {}. Set it to the address people use, such as https://tangent.example.com", config.public_url);
    }
    tracing::info!("open {}/ to see how to connect Claude Code, Codex or the app", config.public_url);
    compat::webhooks::spawn(store.clone(), Arc::new(config.clone()));
    // cloudflared, when a launch handed this server a tunnel (launch/team.rs).
    tangent_server::launch::team::spawn_tunnel();
    // A launch host follows its launches in flight (launch/orchestrator.rs).
    if let Some(setup) = tangent_server::launch::HostSetup::from_env(&config.public_url) {
        tracing::info!("launch host: the wizard is at {}/launch{}", config.public_url, if setup.config.enabled() { "" } else { " (off: set the Cloudflare and Google settings)" });
        tangent_server::launch::spawn_ticker(tangent_server::launch::LaunchHost::new(store.clone(), setup));
    }
    // Agent session events to installed agent apps (agent_apps/events.rs).
    tangent_server::agent_apps::events::spawn(store.clone(), Arc::new(config.clone()));
    // Agent session timing: unresponsive after 10 s, stale after 30 minutes (agent_apps/).
    tangent_server::agent_apps::spawn_timing(store.clone());
    // Automation triggers and runs (automations/runs.rs).
    tangent_server::automations::spawn(store.clone(), config.public_url.clone());
    tangent_server::audit::spawn_stream(store.clone(), config.webhook_timeout);
    // Chat connectors post synced comments, close-outs and channel activity (chat/notify.rs).
    tangent_server::chat::notify::spawn(store.clone(), Arc::new(config.clone()));
    // GitHub linkbacks, closing PRs of canceled issues and AI drafts (github_app.rs).
    tangent_server::github_app::spawn(store.clone(), config.public_url.clone());
    // GitHub Issues sync: Tangent edits, new two-way issues and synced-thread replies (github_issues.rs).
    tangent_server::github_issues::spawn(store.clone());
    // GitLab and Origin linkbacks (codehost_out.rs).
    tangent_server::codehost_out::spawn(store.clone(), config.public_url.clone());
    // Drop link previews whose link is no longer used anywhere (embeds.rs).
    tangent_server::embeds::spawn(store.clone());
    // GitLab deliveries recorded before a restart.
    tangent_server::gitlab::spawn(store.clone());
    // Reviews: backfills, permission checks, team members and auto-ready (reviews.rs).
    tangent_server::reviews::spawn(store.clone());
    tangent_server::triage_ai::spawn(store.clone());
    // Recaps of resolved threads, for teams that ask for them (thread_summaries.rs, ISS-30).
    tangent_server::thread_summaries::spawn(store.clone());
    // Release notes the agent writes when a release completes (ai_writing/release_notes.rs, RLS-13).
    tangent_server::ai_writing::release_notes::spawn(store.clone());
    tangent_server::clockify::spawn(store.clone());
    tangent_server::gong::spawn(store.clone());
    // The hourly Google Sheets update (google_sheets.rs).
    tangent_server::google_sheets::spawn(store.clone(), Arc::new(config.clone()));
    // Notes and reopens for linked Zendesk, Intercom and Front tickets (support/poster.rs).
    tangent_server::support::poster::spawn(store.clone(), config.public_url.clone());
    tangent_server::support::attributes::spawn(store.clone());
    // Status, comments and Sentry assignee/link sync for linked monitoring records (monitoring/writeback.rs).
    tangent_server::monitoring::writeback::spawn(store.clone(), config.public_url.clone());
    // Jira sync: Tangent edits, new issues and comments to Jira (jira_sync/outbound.rs).
    tangent_server::jira_sync::outbound::spawn(store.clone(), config.public_url.clone());
    // Email and push for new notifications (notify_delivery.rs).
    tangent_server::notify_delivery::spawn(tangent_server::notify_delivery::Dispatcher {
        store: store.clone(),
        mailer: Arc::new(tangent_server::auth::Mailer::from_env()),
        push: Arc::new(tangent_server::apns::Push::from_env()),
        public_url: config.public_url.clone(),
    });
    // Asks email: auto-replies, synced thread replies and portal confirmations (ask_email.rs).
    tangent_server::ask_email::spawn(store.clone(), Arc::new(config.clone()), tangent_server::ask_email::AskMailer::from_env());
    // Intake email straight from an MX or relay (smtp_intake.rs).
    if let Some(listen) = std::env::var("TANGENT_SMTP_LISTEN").ok().filter(|s| !s.trim().is_empty()) {
        let at = tangent_server::smtp_intake::spawn(listen.trim(), store.clone(), Arc::new(config.clone())).await?;
        tracing::info!("intake SMTP listening on {at}");
    }
    // Pull requests matched to issues by meaning through the AI provider (codehost.rs, GIT-18).
    tangent_server::codehost::spawn_semantic(store.clone());
    // Cycle generation and rollover: once at start, then every minute.
    let ticker = store.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            every.tick().await;
            let s = ticker.clone();
            match tokio::task::spawn_blocking(move || s.tick()).await {
                Ok(Err(e)) => tracing::warn!("cycle tick failed: {e}"),
                Err(e) => tracing::warn!("cycle tick panicked: {e}"),
                Ok(Ok(_)) => {}
            }
        }
    });
    // The socket peer address feeds the audit log (`audit::stamp_peer`).
    if let Some(tls) = tls {
        // Renewed certificates: re-read on SIGHUP and when the files change (security/tls.rs).
        tls.watch(Some(std::time::Duration::from_secs(30)));
        tangent_server::security::tls::serve_reloading(listener, router_with(store, config), tls).await?;
        return Ok(());
    }
    axum::serve(listener, router_with(store, config).into_make_service_with_connect_info::<std::net::SocketAddr>()).await?;
    Ok(())
}
