mod cli;

use anyhow::{Context, Result};
use clap::Parser;
use cli::{AssetCommand, AuthCommand, Cli, Command};
use hyctl::{auth, config, download, launch, session, BIN_NAME};
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::builder()
                .with_default_directive(format!("{BIN_NAME}=info").parse().unwrap())
                .from_env_lossy(),
        )
        .init();

    let cli = Cli::parse();

    if cli.no_color {
        // SAFETY: called once before any threads are spawned.
        unsafe { std::env::set_var("NO_COLOR", "1") };
    }

    if let Err(e) = run(cli).await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Launch { profile, version, background, server, world, extra_args } => {
            handle_launch(profile, version, background, server, world, &extra_args).await
        }
        Command::Serve { profile, dir, version, background, assets, extra_args } => {
            handle_serve(profile, dir, version, background, assets, &extra_args).await
        }
        Command::Auth { sub } => handle_auth(sub).await,
        Command::Asset { sub } => handle_asset(sub).await,
    }
}

// ── Launch ────────────────────────────────────────────────────────────────

async fn handle_launch(
    profile: Option<String>,
    version: Option<String>,
    background: bool,
    server: Option<String>,
    world: Option<String>,
    extra_args: &[String],

) -> Result<()> {
    let config = config::load_full_config();

    let (acct, prof) = if let Some(p) = profile.as_deref() {
        config
            .find_account_for_profile(p)
            .with_context(|| format!("profile '{p}' not found in any account"))?
    } else {
        let acct = config.resolve_account(None)?;
        let prof = config.resolve_profile(acct, None)?;
        (acct, prof)
    };

    let spec = version
        .as_deref()
        .or(config.default_version.as_deref())
        .context("no version specified and no default version set")?;

    // Try local cache first — avoids unnecessary API call.
    if let Some(v) = config.versions.iter().find(|v| {
        v.build == spec && v.install_path.join("Client").join("HytaleClient").exists()
    }) {
        let access_token = ensure_valid_token(&acct.label).await?;
        return launch::launch_game(
            &access_token,
            acct,
            prof,
            &launch::LaunchOptions {
                install_dir: &v.install_path,
                server: server.as_deref(),
                world: world.as_deref(),
                extra_args,
                background,
            },
            &v.build,
        )
        .await;
    }

    let access_token = ensure_valid_token(&acct.label).await?;
    let (channel, build, build_num) = resolve_build(&access_token, spec).await?;

    let install_dir = match config.versions.iter().find(|v| {
        v.build == build && v.install_path.join("Client").join("HytaleClient").exists()
    }) {
        Some(v) => v.install_path.clone(),
        None => {
            let num = build_num.with_context(|| {
                format!(
                    "version '{spec}' is not the latest and cannot be installed.\n\
                     Use a channel name (release, pre-release) to get the latest, or\n\
                     reinstall the version that was previously downloaded."
                )
            })?;
            let dir = config::data_dir().join("versions").join(&channel).join(&build);
            println!("Version '{build}' not installed, installing...");
            download::install_client(&access_token, &channel, num, &dir).await?;
            let mut cfg = config::load_config();
            cfg.versions.retain(|v| v.build != build);
            cfg.versions.push(config::Version {
                channel: channel.clone(),
                build: build.clone(),
                install_path: dir.clone(),
            });
            if cfg.default_version.is_none() {
                cfg.default_version = Some(build.clone());
            }
            config::save_config(&cfg)?;
            dir
        }
    };

    launch::launch_game(
        &access_token,
        acct,
        prof,
        &launch::LaunchOptions {
            install_dir: &install_dir,
            server: server.as_deref(),
            world: world.as_deref(),
            extra_args,
            background,
        },
        &build,
    ).await
}

// ── Serve ─────────────────────────────────────────────────────────────────

async fn handle_serve(
    profile: Option<String>,
    dir: String,
    version: Option<String>,
    background: bool,
    assets: Option<String>,
    extra_args: &[String],
) -> Result<()> {
    let assets = match assets {
        Some(p) => {
            let path = std::path::PathBuf::from(&p);
            anyhow::ensure!(path.exists(), "assets path does not exist: {p}");
            Some(
                path.canonicalize()
                    .with_context(|| format!("failed to resolve assets path: {p}"))?,
            )
        }
        None => None,
    };

    let config = config::load_full_config();

    let (acct, prof) = if let Some(p) = profile.as_deref() {
        config
            .find_account_for_profile(p)
            .with_context(|| format!("profile '{p}' not found in any account"))?
    } else if let Some(acct) = config.resolve_server_account() {
        let prof = config.resolve_profile(acct, None)?;
        (acct, prof)
    } else {
        anyhow::bail!(
            "no dedicated server account found. Run `{BIN_NAME} auth add --server` to add one.\n\
             The `hytale-launcher` account cannot run a dedicated server — it lacks the `auth:server` scope."
        );
    };

    let spec = version
        .as_deref()
        .or(config.default_version.as_deref())
        .context("no version specified and no default version set")?;

    let access_token = ensure_valid_token(&acct.label).await?;
    let (channel, build, build_num) = resolve_build(&access_token, spec).await?;

    let install_dir = match config.versions.iter().find(|v| v.build == build) {
        Some(v) => v.install_path.clone(),
        None => {
            let num = build_num.with_context(|| {
                format!(
                    "version '{spec}' is not the latest and cannot be installed.\n\
                     Use a channel name (release, pre-release) to get the latest."
                )
            })?;
            let dir_path = config::data_dir().join("versions").join(&channel).join(&build);
            println!("Version '{build}' not installed, installing...");
            download::install_client(&access_token, &channel, num, &dir_path).await?;
            let mut cfg = config::load_config();
            cfg.versions.retain(|v| v.build != build);
            cfg.versions.push(config::Version {
                channel: channel.clone(),
                build: build.clone(),
                install_path: dir_path.clone(),
            });
            if cfg.default_version.is_none() {
                cfg.default_version = Some(build.clone());
            }
            config::save_config(&cfg)?;
            dir_path
        }
    };

    let data_dir = std::path::PathBuf::from(&dir);
    std::fs::create_dir_all(&data_dir)
        .with_context(|| format!("failed to create server directory: {dir}"))?;

    // Create a game session from our auth tokens and inject it into the
    // server args — the server accepts --session-token / --identity-token
    // (see Options.java), the same tokens the client uses for mutual auth.
    info!("Creating game session for {} ({})", prof.username, prof.uuid);
    let session_tokens = session::create_session(&access_token, &prof.uuid).await?;
    let mut server_args = Vec::with_capacity(4 + extra_args.len());
    server_args.push("--session-token".to_string());
    server_args.push(session_tokens.session_token);
    server_args.push("--identity-token".to_string());
    server_args.push(session_tokens.identity_token);
    server_args.extend_from_slice(extra_args);

    let jre = launch::ensure_jre(&install_dir).await?;
    launch::launch_server(&install_dir, &jre, &data_dir, assets.as_deref(), &server_args, background)
}

// ── Auth ──────────────────────────────────────────────────────────────────

async fn handle_auth(cmd: AuthCommand) -> Result<()> {
    match cmd {
        AuthCommand::List => {
            let config = config::load_full_config();
            if config.accounts.is_empty() {
                println!("No accounts. Run `{BIN_NAME} auth add` to add one.");
                return Ok(());
            }
            for (label, acct) in &config.accounts {
                let default_mark = if config.default_account.as_deref() == Some(label) {
                    " (default)"
                } else {
                    ""
                };
                let kind = if acct.client_id == "hytale-server" {
                    " (server)"
                } else {
                    ""
                };
                println!("{label}{kind}{default_mark}");
                for p in &acct.profiles {
                    let mark = if acct.default_profile.as_deref() == Some(&p.uuid) {
                        " (default)"
                    } else {
                        ""
                    };
                    println!("  {} ({}){mark}", p.username, p.uuid);
                }
            }
            Ok(())
        }

        AuthCommand::Add { server } => {
            let (tokens, client_id) = if server {
                println!("Starting device code flow for the hytale-server client...");
                println!("This grants the `auth:server` scope required to run a dedicated server.\n");
                (
                    auth::device_login("hytale-server", "openid offline auth:server").await?,
                    "hytale-server",
                )
            } else {
                (auth::launcher_login().await?, "hytale-launcher")
            };

            println!("Authenticated. Fetching profiles...");
            let (profiles, owner) = if server {
                match auth::fetch_profiles(&tokens.access_token).await {
                    Ok((profiles, owner)) => (profiles, owner),
                    Err(e) => {
                        eprintln!("warning: failed to fetch profiles: {e:#}");
                        eprintln!("Re-run `{BIN_NAME} auth add --server` to retry.");
                        (Vec::new(), None)
                    }
                }
            } else {
                match auth::fetch_launcher_data(&tokens.access_token, tokens.id_token.as_deref())
                    .await
                {
                    Ok(profiles) => (profiles, None),
                    Err(e) => {
                        eprintln!("warning: failed to fetch profiles: {e:#}");
                        eprintln!("Re-run `{BIN_NAME} auth add` to retry.");
                        (Vec::new(), None)
                    }
                }
            };

            let mut cfg = config::load_full_config();

            let base_label = tokens
                .id_token
                .as_deref()
                .and_then(auth::decode_id_token_claims)
                .map(|(sub, email)| email.unwrap_or(sub))
                .or(owner)
                .unwrap_or_else(|| client_id.to_string());

            let suffixed = format!("{base_label}#server");

            // Decide the label for the new account, without clobbering a
            // different-kind account that already exists under the same label.
            //
            //   - Launcher accounts always claim the bare label. If a server
            //     account currently occupies it, move that server account to
            //     `<label>#server` first.
            //   - Server accounts use `<label>#server` when the bare label is held
            //     by a launcher account; otherwise they take the bare label
            //     (refreshing an existing server account in place).
            let account_label = if server {
                match cfg.accounts.get(&base_label) {
                    Some(acct) if acct.client_id != "hytale-server" => {
                        if cfg.accounts.contains_key(&suffixed) {
                            anyhow::bail!(
                                "account '{base_label}' (launcher) and '{suffixed}' (server) both already exist; \
                             remove one first with `{BIN_NAME} auth remove`"
                            );
                        }
                        suffixed
                    }
                    _ => base_label, // no conflict or existing server account — refresh in place
                }
            } else {
                // Launcher: claim the bare label, relocating any server account.
                if let Some(acct) = cfg.accounts.get(&base_label).cloned()
                    && acct.client_id == "hytale-server"
                {
                    if cfg.accounts.contains_key(&suffixed) {
                        anyhow::bail!(
                            "account '{base_label}' (server) and '{suffixed}' (server) both already exist; \
                             remove one first with `{BIN_NAME} auth remove`"
                        );
                    }
                    // Move the existing server account to #server.
                    let mut moved = acct;
                    moved.label = suffixed.clone();
                    cfg.accounts.remove(&base_label);
                    cfg.accounts.insert(suffixed.clone(), moved);
                }
                base_label
            };

            if !profiles.is_empty() {
                println!("Found {} profile(s):", profiles.len());
                for p in &profiles {
                    println!("  {} ({})", p.username, p.uuid);
                }
            }

            let default_profile = profiles.first().map(|p| p.uuid.clone());

            let account = config::Account {
                label: account_label.clone(),
                tokens,
                client_id: client_id.to_string(),
                profiles,
                default_profile,
            };

            cfg.accounts.insert(account_label.clone(), account);
            // Only auto-set the default account for launcher accounts; server
            // accounts are selected automatically by `hyctl serve`.
            if cfg.default_account.is_none() && !server {
                cfg.default_account = Some(account_label.clone());
            }
            config::save_full_config(&cfg)?;

            println!("Account '{account_label}' added.");
            Ok(())
        }

        AuthCommand::Remove { account } => {
            let mut cfg = config::load_full_config();
            if !cfg.accounts.contains_key(&account) {
                anyhow::bail!("account '{account}' not found");
            }
            config::remove_account(&mut cfg, &account)?;
            println!("Account '{account}' removed.");
            Ok(())
        }

        AuthCommand::Default { account } => {
            let mut cfg = config::load_config();
            if !cfg.accounts.contains_key(&account) {
                anyhow::bail!("account '{account}' not found");
            }
            cfg.default_account = Some(account.clone());
            config::save_config(&cfg)?;
            println!("Default account set to '{account}'.");
            Ok(())
        }

        AuthCommand::Status { account } => handle_auth_status(account),
        AuthCommand::Refresh { account, all } => handle_auth_refresh(account, all).await,
        AuthCommand::Token { account, profile, refresh, access, json, env, quiet } => {
            handle_auth_token(account, profile, refresh, access, json, env, quiet).await
        }
    }
}

// ── Auth: token status / refresh / mint ─────────────────────────────────

fn handle_auth_status(account: Option<String>) -> Result<()> {
    let config = config::load_full_config();
    let now = now_unix();

    let accounts: Vec<(&String, &config::Account)> = match account.as_deref() {
        Some(label) => vec![config
            .accounts
            .get_key_value(label)
            .with_context(|| format!("account '{label}' not found"))?],
        None => {
            if config.accounts.is_empty() {
                println!("No accounts. Run `{BIN_NAME} auth add` to add one.");
                return Ok(());
            }
            let mut all: Vec<_> = config.accounts.iter().collect();
            all.sort_by_key(|(label, _)| label.as_str());
            all
        }
    };

    for (i, (label, acct)) in accounts.iter().enumerate() {
        if i > 0 {
            println!();
        }

        let kind = if acct.client_id == "hytale-server" {
            "server"
        } else {
            "launcher"
        };
        let default_mark = if config.default_account.as_deref() == Some(label.as_str()) {
            " (default)"
        } else {
            ""
        };
        println!("{label} ({kind}){default_mark}");

        if acct.tokens.access_token.is_empty() {
            println!("  access token:  missing — re-run `{BIN_NAME} auth add`");
        } else {
            match token_expiry(acct) {
                Some(exp) => println!("  access token:  {}", describe_expiry(exp, now)),
                None => println!("  access token:  present (expiry unknown)"),
            }
        }

        match acct.tokens.refresh_token.as_deref() {
            Some(rt) => match auth::jwt_exp(rt) {
                Some(exp) if exp > now => {
                    println!("  refresh token: present (expires in {})", fmt_duration(exp - now))
                }
                Some(exp) => println!(
                    "  refresh token: EXPIRED {} ago — re-run `{BIN_NAME} auth add`",
                    fmt_duration(now - exp)
                ),
                None => println!("  refresh token: present"),
            },
            None => println!(
                "  refresh token: none — cannot refresh, re-run `{BIN_NAME} auth add`"
            ),
        }

        if let Some(scope) = &acct.tokens.scope {
            println!("  scope:         {scope}");
        }

        for p in &acct.profiles {
            let mark = if acct.default_profile.as_deref() == Some(&p.uuid) {
                " (default)"
            } else {
                ""
            };
            println!("  profile:       {} ({}){mark}", p.username, p.uuid);
        }
    }

    Ok(())
}

async fn handle_auth_refresh(account: Option<String>, all: bool) -> Result<()> {
    let mut config = config::load_full_config();

    let labels: Vec<String> = if all {
        if config.accounts.is_empty() {
            println!("No accounts to refresh.");
            return Ok(());
        }
        let mut labels: Vec<_> = config.accounts.keys().cloned().collect();
        labels.sort();
        labels
    } else {
        vec![match account {
            Some(label) => {
                if !config.accounts.contains_key(&label) {
                    anyhow::bail!("account '{label}' not found");
                }
                label
            }
            None => config.resolve_account(None)?.label.clone(),
        }]
    };

    let now = now_unix();
    let mut failures = 0usize;

    for label in &labels {
        match refresh_account(&mut config, label).await {
            Ok(()) => match config.accounts.get(label).and_then(token_expiry) {
                Some(exp) => println!(
                    "{label}: refreshed (access token {})",
                    describe_expiry(exp, now)
                ),
                None => println!("{label}: refreshed"),
            },
            Err(e) => {
                failures += 1;
                eprintln!("{label}: refresh failed: {e:#}");
            }
        }
    }

    config::save_full_config(&config)?;

    if failures > 0 {
        anyhow::bail!("failed to refresh {failures} account(s)");
    }
    Ok(())
}

async fn handle_auth_token(
    account: Option<String>,
    profile: Option<String>,
    force_refresh: bool,
    access: bool,
    json: bool,
    env: bool,
    quiet: bool,
) -> Result<()> {
    let config = config::load_full_config();
    let (label, prof) =
        resolve_auth_target(&config, account.as_deref(), profile.as_deref(), !access)?;
    let prof = prof.cloned();

    let access_token = ensure_access_token(&label, force_refresh).await?;

    // Reload so the printed expiry reflects a refresh we may have just done.
    let config = config::load_full_config();
    let acct = config
        .accounts
        .get(&label)
        .with_context(|| format!("account '{label}' not found"))?;
    let access_exp = token_expiry(acct);

    if access {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "account": label,
                    "clientId": acct.client_id,
                    "accessToken": access_token,
                    "expiresAt": access_exp,
                }))?
            );
        } else if env {
            println!("HYTALE_ACCOUNT={}", shell_quote(&label));
            println!("HYTALE_ACCESS_TOKEN={}", shell_quote(&access_token));
            if let Some(exp) = access_exp {
                println!("HYTALE_ACCESS_TOKEN_EXPIRES_AT={exp}");
            }
        } else if quiet {
            println!("{access_token}");
        } else {
            println!("Account:  {label} ({})", acct.client_id);
            if let Some(exp) = access_exp {
                println!("  access token: {}", describe_expiry(exp, now_unix()));
            }
            println!("\nAccess token:\n  {access_token}");
        }
        return Ok(());
    }

    let prof = prof.context("a profile is required to mint a game session")?;
    let session_tokens = session::create_session(&access_token, &prof.uuid).await?;

    if json {
        let mut obj = serde_json::json!({
            "account": label,
            "clientId": acct.client_id,
            "profileUuid": prof.uuid,
            "profileName": prof.username,
            "accessTokenExpiresAt": access_exp,
            "sessionToken": session_tokens.session_token,
            "identityToken": session_tokens.identity_token,
            "sessionExpiresAt": session_tokens.expires_at,
        });
        if let Some(exp) = access_exp {
            obj["accessTokenExpiresIn"] = serde_json::json!(fmt_duration(exp - now_unix()));
        }
        println!("{}", serde_json::to_string_pretty(&obj)?);
    } else if env {
        println!("HYTALE_ACCOUNT={}", shell_quote(&label));
        println!("HYTALE_PROFILE_UUID={}", shell_quote(&prof.uuid));
        println!("HYTALE_PROFILE_NAME={}", shell_quote(&prof.username));
        println!("HYTALE_SESSION_TOKEN={}", shell_quote(&session_tokens.session_token));
        println!(
            "HYTALE_IDENTITY_TOKEN={}",
            shell_quote(&session_tokens.identity_token)
        );
        if let Some(exp) = &session_tokens.expires_at {
            println!("HYTALE_SESSION_EXPIRES_AT={}", shell_quote(exp));
        }
    } else if quiet {
        println!("{}", session_tokens.session_token);
    } else {
        println!("Account:  {label} ({})", acct.client_id);
        println!("Profile:  {} ({})", prof.username, prof.uuid);
        if let Some(exp) = access_exp {
            println!("Access:   {}", describe_expiry(exp, now_unix()));
        }
        println!("\nSession token:\n  {}", session_tokens.session_token);
        println!("\nIdentity token:\n  {}", session_tokens.identity_token);
        if let Some(exp) = &session_tokens.expires_at {
            println!("\nSession expires: {exp}");
        }
    }

    Ok(())
}

/// Resolve the account (and optionally profile) targeted by a token command.
fn resolve_auth_target<'a>(
    config: &'a config::Config,
    account: Option<&str>,
    profile: Option<&str>,
    require_profile: bool,
) -> Result<(String, Option<&'a config::Profile>)> {
    // A profile name without an account may live in any account.
    if account.is_none()
        && let Some(name) = profile
    {
        let (acct, prof) = config
            .find_account_for_profile(name)
            .with_context(|| format!("profile '{name}' not found in any account"))?;
        return Ok((acct.label.clone(), Some(prof)));
    }

    let (label, acct) = match account {
        Some(label) => (
            label.to_string(),
            config
                .accounts
                .get(label)
                .with_context(|| format!("account '{label}' not found"))?,
        ),
        None => {
            let acct = config.resolve_account(None)?;
            (acct.label.clone(), acct)
        }
    };

    if let Some(name) = profile {
        return Ok((label, Some(config.resolve_profile(acct, Some(name))?)));
    }

    if require_profile {
        Ok((label, Some(config.resolve_profile(acct, None)?)))
    } else {
        Ok((label, config.resolve_profile(acct, None).ok()))
    }
}

// ── Asset ─────────────────────────────────────────────────────────────────

async fn handle_asset(cmd: AssetCommand) -> Result<()> {
    match cmd {
        AssetCommand::List => {
            let cfg = config::load_config();
            if cfg.versions.is_empty() {
                println!("No versions installed. Run `{BIN_NAME} asset install` to download one.");
                return Ok(());
            }
            println!("Installed versions:");
            for v in &cfg.versions {
                let mark = if cfg.default_version.as_deref() == Some(&v.build) {
                    " (default)"
                } else {
                    ""
                };
                println!(
                    "  {} ({}) at {}{}",
                    v.build,
                    v.channel,
                    v.install_path.display(),
                    mark
                );
            }
            Ok(())
        }

        AssetCommand::Install { version, force } => {
            let config = config::load_full_config();
            let acct = config.resolve_account(None)?;
            let access_token = ensure_valid_token(&acct.label).await?;

            let spec = version.as_deref().unwrap_or("release");
            let (channel, build, build_num) = resolve_build(&access_token, spec).await?;

            if !force {
                if let Some(v) = config.versions.iter().find(|v| {
                    v.build == build && v.install_path.join("Client").join("HytaleClient").exists()
                }) {
                    println!(
                        "{build} already installed at {}. Use --force to reinstall.",
                        v.install_path.display()
                    );
                    return Ok(());
                }
            }

            let install_dir =
                config::data_dir().join("versions").join(&channel).join(&build);

            println!("Installing {build} to {}...", install_dir.display());
            let num = build_num.with_context(|| {
                format!(
                    "version '{spec}' is not the latest and cannot be installed.\n\
                     Use a channel name (release, pre-release) to get the latest."
                )
            })?;
            download::install_client(&access_token, &channel, num, &install_dir).await?;

            let mut cfg = config::load_config();
            cfg.versions.retain(|v| v.build != build);
            cfg.versions.push(config::Version {
                channel,
                build: build.clone(),
                install_path: install_dir,
            });
            if cfg.default_version.is_none() {
                cfg.default_version = Some(build);
            }
            config::save_config(&cfg)?;
            println!("Done. Run `{BIN_NAME} launch` to play.");
            Ok(())
        }

        AssetCommand::Remove { version } => {
            let mut cfg = config::load_config();
            if !cfg.versions.iter().any(|v| v.build == version) {
                anyhow::bail!("version '{version}' is not installed");
            }
            cfg.versions.retain(|v| v.build != version);
            if cfg.default_version.as_deref() == Some(&version) {
                cfg.default_version = None;
            }
            config::save_config(&cfg)?;
            println!("Version '{version}' removed from tracking. Files still exist on disk.");
            Ok(())
        }

        AssetCommand::Verify { version } => {
            let cfg = config::load_config();
            let v = cfg
                .versions
                .iter()
                .find(|v| v.build == version)
                .with_context(|| format!("version '{version}' is not installed"))?;

            println!("Verifying {}...", v.build);

            if !v.install_path.exists() {
                anyhow::bail!("install path missing: {}", v.install_path.display());
            }

            let client_bin = v.install_path.join("Client").join("HytaleClient");
            let server_jar = v.install_path.join("Server").join("HytaleServer.jar");

            let client_ok = client_bin.exists();
            let server_ok = server_jar.exists();

            println!(
                "  client binary: {}",
                if client_ok { "OK" } else { "MISSING" }
            );
            println!(
                "  server jar:    {}",
                if server_ok { "OK" } else { "MISSING" }
            );

            if !client_ok && !server_ok {
                anyhow::bail!("version '{version}' is missing both client and server files");
            }

            println!("OK");
            Ok(())
        }

        AssetCommand::Prune => {
            let mut cfg = config::load_config();
            if cfg.versions.len() <= 1 {
                println!("Nothing to prune.");
                return Ok(());
            }

            // Keep the most recently installed version; remove the rest.
            let keep = cfg.versions.last().unwrap().clone();
            let to_remove: Vec<_> = cfg.versions[..cfg.versions.len() - 1].to_vec();

            for v in &to_remove {
                print!("Removing {} ({})... ", v.build, v.channel);
                if v.install_path.exists() {
                    std::fs::remove_dir_all(&v.install_path).with_context(|| {
                        format!("failed to remove {}", v.install_path.display())
                    })?;
                    println!("done.");
                } else {
                    println!("path not found, skipping.");
                }
            }

            if cfg
                .default_version
                .as_ref()
                .map(|d| to_remove.iter().any(|v| &v.build == d))
                .unwrap_or(false)
            {
                cfg.default_version = Some(keep.build.clone());
            }
            cfg.versions = vec![keep.clone()];
            config::save_config(&cfg)?;
            println!("Kept version '{}'.", keep.build);
            Ok(())
        }
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────

fn is_channel(s: &str) -> bool {
    matches!(s, "release" | "pre-release")
}

fn infer_channel(version: &str) -> &'static str {
    if version.contains("-pre") {
        "pre-release"
    } else {
        "release"
    }
}

async fn resolve_build(
    access_token: &str,
    spec: &str,
) -> Result<(String, String, Option<u32>)> {
    if is_channel(spec) {
        let (build, num, _) = download::fetch_build_info(access_token, spec).await?;
        let clean = build
            .strip_prefix(&format!("{spec}@"))
            .unwrap_or(&build)
            .to_string();
        Ok((spec.to_string(), clean, Some(num)))
    } else {
        let channel = infer_channel(spec);
        let clean = spec
            .strip_prefix(&format!("{channel}@"))
            .unwrap_or(spec)
            .to_string();
        let num = match download::fetch_build_info(access_token, channel).await {
            Ok((latest, n, _))
                if latest
                    .strip_prefix(&format!("{channel}@"))
                    .unwrap_or(&latest)
                    == clean =>
            {
                Some(n)
            }
            _ => None,
        };
        Ok((channel.to_string(), clean, num))
    }
}

async fn ensure_valid_token(account_label: &str) -> Result<String> {
    ensure_access_token(account_label, false).await
}

/// Return a valid access token for an account, refreshing it when it is within
/// 60 seconds of expiry or when `force` is set.
async fn ensure_access_token(account_label: &str, force: bool) -> Result<String> {
    let mut config = config::load_full_config();

    let needs_refresh = {
        let acct = config
            .accounts
            .get(account_label)
            .with_context(|| format!("account '{account_label}' not found"))?;
        force
            || token_expiry(acct)
                .map(|exp| exp - now_unix() < 60)
                .unwrap_or(false)
    };

    if needs_refresh {
        eprintln!("Access token refreshing...");
        refresh_account(&mut config, account_label).await?;
        config::save_full_config(&config)?;
    }

    let acct = config
        .accounts
        .get(account_label)
        .with_context(|| format!("account '{account_label}' not found"))?;
    Ok(acct.tokens.access_token.clone())
}

/// Exchange the stored refresh token for a fresh access token.
async fn refresh_account(config: &mut config::Config, label: &str) -> Result<()> {
    let (client_id, refresh_token) = {
        let acct = config
            .accounts
            .get(label)
            .with_context(|| format!("account '{label}' not found"))?;
        let rt = acct.tokens.refresh_token.clone().context(
            "no refresh token stored; re-run `hyctl auth add` to authenticate again",
        )?;
        (acct.client_id.clone(), rt)
    };

    let new_tokens = auth::refresh_token(&client_id, &refresh_token).await?;
    config
        .accounts
        .get_mut(label)
        .expect("account exists")
        .tokens = new_tokens;
    Ok(())
}

/// Access-token expiry: the stored value, or the JWT `exp` claim as a fallback.
fn token_expiry(acct: &config::Account) -> Option<i64> {
    acct.tokens
        .expires_at
        .or_else(|| auth::jwt_exp(&acct.tokens.access_token))
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Human-readable “expires in …” or “EXPIRED … ago”.
fn describe_expiry(exp: i64, now: i64) -> String {
    if exp <= now {
        format!(
            "EXPIRED {} ago ({})",
            fmt_duration(now - exp),
            fmt_unix_utc(exp)
        )
    } else {
        format!(
            "expires in {} ({})",
            fmt_duration(exp - now),
            fmt_unix_utc(exp)
        )
    }
}

fn fmt_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        return format!("{secs}s");
    }

    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins}m");
    }

    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 48 {
        return if rem_mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {rem_mins}m")
        };
    }

    let days = hours / 24;
    let rem_hours = hours % 24;
    if rem_hours == 0 {
        format!("{days}d")
    } else {
        format!("{days}d {rem_hours}h")
    }
}

/// Format a unix timestamp as UTC without pulling in a date/time dependency.
fn fmt_unix_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let time = secs.rem_euclid(86_400);
    let (hour, min, sec) = (time / 3_600, (time % 3_600) / 60, time % 60);

    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02} UTC")
}

/// Quote a value for POSIX shells (`KEY='value'`).
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_human_readable() {
        assert_eq!(fmt_duration(0), "0s");
        assert_eq!(fmt_duration(45), "45s");
        assert_eq!(fmt_duration(60), "1m");
        assert_eq!(fmt_duration(3_599), "59m");
        assert_eq!(fmt_duration(3_600), "1h");
        assert_eq!(fmt_duration(5_400), "1h 30m");
        assert_eq!(fmt_duration(172_800), "2d");
        assert_eq!(fmt_duration(180_000), "2d 2h");
        assert_eq!(fmt_duration(-5), "0s");
    }

    #[test]
    fn unix_timestamps_format_as_utc() {
        assert_eq!(fmt_unix_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(fmt_unix_utc(1_796_117_971), "2026-12-01 09:39:31 UTC");
        // Leap day.
        assert_eq!(fmt_unix_utc(1_709_164_800), "2024-02-29 00:00:00 UTC");
    }

    #[test]
    fn expiry_description_covers_both_sides() {
        let now = 1_000_000;
        assert_eq!(describe_expiry(1_003_600, now), "expires in 1h (1970-01-12 14:46:40 UTC)");
        assert_eq!(describe_expiry(996_400, now), "EXPIRED 1h ago (1970-01-12 12:46:40 UTC)");
    }

    #[test]
    fn shell_quoting_escapes_single_quotes() {
        assert_eq!(shell_quote("abc"), "'abc'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }
}
