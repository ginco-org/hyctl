use clap::{Parser, Subcommand};

/// hyctl — Hytale launcher
#[derive(Parser)]
#[command(name = "hyctl", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,

    /// Disable ANSI color output
    #[arg(long, global = true)]
    pub no_color: bool,
}

#[derive(Subcommand)]
pub enum Command {
    /// Launch the game client
    Launch {
        /// Profile to launch with (default: default account's default profile)
        #[arg(short, long, value_name = "name")]
        profile: Option<String>,

        /// Game version to launch (default: latest)
        #[arg(short, long, value_name = "ver")]
        version: Option<String>,

        /// Run in the background; return immediately after launch
        #[arg(short, long)]
        background: bool,

        /// Connect to the specified server
        #[arg(short, long, value_name = "server")]
        server: Option<String>,

        /// Load the specified world
        #[arg(short, long, value_name = "world")]
        world: Option<String>,

        /// Extra arguments passed to the game client
        #[arg(last = true)]
        extra_args: Vec<String>,
    },

    /// Run a game server
    Serve {
        /// Profile to use (default: default account's default profile)
        #[arg(short, long, value_name = "name")]
        profile: Option<String>,

        /// Server data directory
        #[arg(short, long, value_name = "path", default_value = "./server")]
        dir: String,

        /// Game version to run (default: latest)
        #[arg(short, long, value_name = "ver")]
        version: Option<String>,

        /// Custom assets path (directory or zip) to use instead of the installed Assets.zip
        #[arg(short = 'a', long, value_name = "path")]
        assets: Option<String>,

        /// Run in the background; return immediately after the server starts
        #[arg(short, long)]
        background: bool,

        /// Arguments passed directly to the server process
        #[arg(last = true)]
        extra_args: Vec<String>,
    },

    /// Manage accounts and profiles
    Auth {
        #[command(subcommand)]
        sub: AuthCommand,
    },

    /// Manage installed game versions
    Asset {
        #[command(subcommand)]
        sub: AssetCommand,
    },
}

#[derive(Subcommand)]
pub enum AuthCommand {
    /// List saved accounts and their profiles
    List,

    /// Add an account (opens browser for login)
    Add {
        /// Authenticate as a dedicated server using the hytale-server OAuth client
        /// (device code flow; grants the `auth:server` scope required by `hyctl serve`)
        #[arg(long)]
        server: bool,
    },

    /// Remove a saved account
    Remove {
        /// Account label to remove
        account: String,
    },

    /// Set the default account
    Default {
        /// Account label to set as default
        account: String,
    },

    /// Show token expiry for saved accounts
    Status {
        /// Account label (default: all accounts)
        account: Option<String>,
    },

    /// Refresh the stored access token now
    Refresh {
        /// Account label (default: default account)
        account: Option<String>,

        /// Refresh every saved account
        #[arg(long, conflicts_with = "account")]
        all: bool,
    },

    /// Mint a game session token for use outside hyctl
    Token {
        /// Account label (default: default account)
        #[arg(long, value_name = "label")]
        account: Option<String>,

        /// Profile name or UUID (default: account's default profile)
        #[arg(short, long, value_name = "name")]
        profile: Option<String>,

        /// Refresh the access token first, even if it has not expired
        #[arg(long)]
        refresh: bool,

        /// Print the OAuth access token instead of minting a game session
        #[arg(long)]
        access: bool,

        /// Print JSON (machine-readable)
        #[arg(long, conflicts_with = "env")]
        json: bool,

        /// Print shell `KEY=value` assignments (use with eval)
        #[arg(long)]
        env: bool,

        /// Print only the primary token
        #[arg(short, long, conflicts_with_all = ["json", "env"])]
        quiet: bool,
    },
}

#[derive(Subcommand)]
pub enum AssetCommand {
    /// List installed game versions
    List,

    /// Download and install a game version
    Install {
        /// Version to install, or channel name for latest (release, pre-release)
        version: Option<String>,

        /// Reinstall even if the version is already installed
        #[arg(long)]
        force: bool,
    },

    /// Remove an installed version
    Remove {
        /// Version string to remove
        version: String,
    },

    /// Verify integrity of an installed version
    Verify {
        /// Version string to verify
        version: String,
    },

    /// Remove all versions except the latest
    Prune,
}
