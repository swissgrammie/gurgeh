// rust-quality-kit enforcement allow: the binary's output IS the product
// (the kit's template sanctions this exact per-crate escape for CLI
// binaries; the lib target carries the same allow in lib.rs).
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::multiple_crate_versions,
    reason = "CLI output is the product — kit-sanctioned per-crate print allow (report §4.1 item 2); supply-chain: remaining duplicates are semver-pinned host pairs — hashbrown 0.16.1 (indexmap 2.13 <- h2 <- hyper <- axum/reqwest) vs 0.17.1 (hashlink 0.12.1 <- rusqlite 0.40), getrandom 0.2.17 (ring) vs 0.4.2 (uuid/tempfile) — not dedupable without breaking pinned constraints; hashbrown 0.15.5 + foldhash 0.1.5 are wasm32-wasip2-target-only via getrandom's wasip2 dep chain; windows-sys/targets are windows-only lockfile entries; winnow/toml and hashbrown 0.14 were deduped via cargo update"
)]

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use uuid::Uuid;

use gurgeh_storage::{
    claude_project_dir_name, RunFilter, RunSortField, SessionFilter, SessionStore, SortOrder,
};

// Bring the lib's commit module, server module, and open_store helper into
// scope so the binary uses the same code path that tests exercise via the
// library.
use gurgeh_cli::{commit, ingest, open_store, server};

#[derive(Parser)]
#[command(
    name = "gurgeh",
    about = "Review and monitor agentic code changes — bare `gurgeh` ingests this project's history and opens the dashboard"
)]
#[command(version)]
#[command(args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Port to listen on (bare `gurgeh` only)
    #[arg(long, default_value = "3000")]
    port: u16,
    /// Show all projects instead of just the cwd project (bare `gurgeh` only)
    #[arg(long)]
    all: bool,
    /// Don't open the browser automatically (bare `gurgeh` only)
    #[arg(long)]
    no_open: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Ingest sessions without serving (escape hatch — bare `gurgeh` ingests automatically)
    Ingest {
        /// Ingest sessions from ALL projects (default: cwd only)
        #[arg(long, conflicts_with = "path")]
        all: bool,
        /// Ingest transcripts from an arbitrary directory instead of
        /// ~/.claude/projects (e.g. an export copied from another machine)
        path: Option<PathBuf>,
        /// Keep hook-event spools even after their events are safely in the
        /// event log (SQ3 escape hatch; also preserves full re-derivation
        /// fidelity across future redaction-policy bumps)
        #[arg(long)]
        keep_spool: bool,
        /// Explicitly re-derive events across a redaction-policy version
        /// change (SQ4: a policy boundary is never crossed implicitly)
        #[arg(long)]
        policy_bump: bool,
    },
    /// List prompts — the unit of review (default: cwd project only)
    List {
        /// List runs instead of prompts
        #[arg(long, conflicts_with = "sessions")]
        runs: bool,
        /// List individual sessions instead of prompts
        #[arg(long)]
        sessions: bool,
        /// Show all projects (default: cwd only)
        #[arg(long)]
        all: bool,
        /// Limit results
        #[arg(long, short = 'n')]
        limit: Option<u32>,
    },
    /// Show details for a prompt, run, or session
    Show {
        /// Prompt, run, or session ID — full UUID or an unambiguous prefix
        id: String,
    },
    /// Show the aggregate diff for a prompt or run
    Diff {
        /// Prompt or run ID — full UUID or an unambiguous prefix
        id: String,
    },
    /// Auto-ingest this project, then serve the dashboard (same as bare `gurgeh`)
    Serve {
        /// Port to listen on
        #[arg(long, default_value = "3000")]
        port: u16,
        /// Show all projects (default: cwd only)
        #[arg(long)]
        all: bool,
        /// Don't open browser automatically
        #[arg(long)]
        no_open: bool,
    },
    /// Explore Gurgeh on bundled sample sessions — no Claude Code history needed
    Demo {
        /// Port to listen on (default avoids colliding with `gurgeh serve`)
        #[arg(long, default_value = "3456")]
        port: u16,
        /// Don't open browser automatically
        #[arg(long)]
        no_open: bool,
    },
    /// Promote jj snapshots to a git commit
    Commit {
        /// Prompt to commit — full UUID or an unambiguous prefix
        #[arg(long, required_unless_present = "latest", conflicts_with = "latest")]
        prompt: Option<String>,
        /// Commit this project's most recent prompt (no UUID needed)
        #[arg(long)]
        latest: bool,
        /// Create one git commit per task instead of one for the whole prompt
        #[arg(long)]
        per_task: bool,
        /// Custom commit message summary (auto-generated if omitted)
        #[arg(long, short)]
        message: Option<String>,
    },
    /// Open the pre-push review surface (web UI scoped to "current uncommitted agent work")
    Review {
        /// Port for the gurgeh server (started if not already running on this port)
        #[arg(long, default_value = "3000")]
        port: u16,
        /// Show all projects (default: cwd only)
        #[arg(long)]
        all: bool,
        /// Don't open the browser automatically
        #[arg(long)]
        no_open: bool,
    },
    /// Push the Gurgeh-rendered intent into the PR (`GitHub`) or MR (`GitLab`) description for the current branch
    #[command(visible_alias = "mr")]
    Pr {
        /// Show the pending queue for this repo (don't try to update)
        #[arg(long)]
        status: bool,
        /// Drain the pending queue: retry every queued update against the forge
        #[arg(long, conflicts_with = "status")]
        retry: bool,
        /// Re-insert Gurgeh markers into a description that lost them (recovery)
        #[arg(long, conflicts_with_all = ["status", "retry"])]
        init: bool,
    },
    /// Deprecated: use `gurgeh pr` (kept as a working alias)
    #[command(hide = true)]
    MrUpdate {
        #[arg(long)]
        status: bool,
        #[arg(long, conflicts_with = "status")]
        retry: bool,
    },
    /// Deprecated: use `gurgeh pr --init` (kept as a working alias)
    #[command(hide = true)]
    MrInit,
    /// Receive one Claude Code hook payload on stdin and spool it (internal; wired by `gurgeh hooks install`)
    #[command(hide = true)]
    HookHandler {
        /// Hook event name in kebab-case (e.g. post-tool-use, stop)
        event: String,
    },
    /// Manage the Claude Code hooks that feed Gurgeh live capture (.claude/settings.json)
    Hooks {
        #[command(subcommand)]
        action: HooksAction,
    },
    /// Read or verify the append-only v3 event log (the machine-consumable surface)
    Log {
        #[command(subcommand)]
        action: LogAction,
    },
    /// Import verified entries from a shared folder
    Share {
        #[command(subcommand)]
        action: ShareAction,
    },
    /// Manage a serverless team logbook
    Team {
        #[command(subcommand)]
        action: TeamAction,
    },
    /// Print version info
    Version,
}

#[derive(Subcommand)]
enum ShareAction {
    /// Synchronize encrypted team files
    Sync { team: String },
}

#[derive(Subcommand)]
enum LinkAction {
    /// Publish one Infinitary project's bulletin and logbook to the team
    Publish {
        team: String,
        /// The trial project's key, name or id; no other project is followed
        #[arg(long)]
        project: String,
        /// Private licence list (JSON); never kept in a public repository
        #[arg(long)]
        licence_list: PathBuf,
        #[arg(long, default_value = "infinitary-axi")]
        axi: PathBuf,
        /// Publish what is waiting and stop
        #[arg(long)]
        once: bool,
    },
    /// Serve teammates' entries to Infinitary as a loopback MCP server
    Reader {
        team: String,
        #[arg(long, default_value_t = 0)]
        port: u16,
        #[arg(long, default_value_t = 5)]
        interval_secs: u64,
        /// Address for the live link (presence, pointers, pings), e.g. 0.0.0.0:7727
        #[arg(long)]
        live_bind: Option<String>,
        /// A teammate's live link address (host:port); repeat for each teammate
        #[arg(long)]
        live_peer: Vec<String>,
    },
}

#[derive(Subcommand)]
enum TeamAction {
    /// Show the verified team roster and feed heads
    Status { team: String },
    /// Create a team and its first signed, sealed entry
    Init {
        name: String,
        #[arg(long)]
        member: String,
        #[arg(long)]
        carrier: PathBuf,
    },
    /// Create a single-use invitation
    Invite {
        team: String,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "voting")]
        role: String,
        #[arg(long, default_value_t = 7)]
        expires_days: i64,
    },
    /// Show join requests and their safety codes
    Requests { team: String },
    /// Accept a request after comparing its safety code
    Accept { team: String, device: String },
    /// Send a sealed request using an invitation
    Join {
        token: String,
        #[arg(long)]
        carrier: PathBuf,
    },
    /// Share Infinitary work with the team and read teammates' work back
    Link {
        #[command(subcommand)]
        action: LinkAction,
    },
}

#[derive(Subcommand)]
enum LogAction {
    /// Stream canonical event JSONL to stdout (default: cwd project's logs)
    Emit {
        /// Only this session's log — full UUID or a prefix (≥4 hex chars)
        #[arg(long)]
        session: Option<String>,
        /// Only events with `occurred_at` at or after this RFC 3339 timestamp
        #[arg(long)]
        since: Option<String>,
        /// Every project's logs, not just the cwd project's
        #[arg(long, conflicts_with = "session")]
        all: bool,
    },
    /// Recompute event ids + the hash chain; nonzero exit on divergence (CI gate)
    Verify {
        /// Only this session's log — full UUID or a prefix (≥4 hex chars)
        #[arg(long)]
        session: Option<String>,
        /// Every project's logs, not just the cwd project's
        #[arg(long, conflicts_with = "session")]
        all: bool,
    },
}

#[derive(Subcommand)]
enum HooksAction {
    /// Install the six gurgeh hook entries into this project's .claude/settings.json
    Install {
        /// Create .claude/ (and settings.json) if this project doesn't have one yet
        #[arg(long)]
        create: bool,
    },
    /// Remove every gurgeh hook entry (other hooks are left untouched)
    Uninstall,
    /// Report which hook events are wired to gurgeh
    Status,
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            // Display (not Debug) keeps the human-readable cause+fix lines;
            // ExitCode::FAILURE is exit code 1 without process::exit.
            eprintln!("Error: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    // One-command first run (Decision #18): bare `gurgeh` is `serve` —
    // which auto-ingests the cwd project before listening.
    let Some(command) = cli.command else {
        return cmd_serve(cli.port, cli.all, cli.no_open);
    };
    match command {
        Commands::Ingest {
            all,
            path,
            keep_spool,
            policy_bump,
        } => cmd_ingest(
            all,
            path,
            ingest::IngestOptions {
                keep_spool,
                policy_bump,
            },
        ),
        Commands::List {
            runs,
            sessions,
            all,
            limit,
        } => cmd_list(runs, sessions, all, limit),
        Commands::Show { id } => cmd_show(&id),
        Commands::Diff { id } => cmd_diff(&id),
        Commands::Commit {
            prompt,
            latest,
            per_task,
            message,
        } => {
            let prompt_id = if let Some(p) = prompt {
                resolve_prompt_arg(&p)?
            } else {
                debug_assert!(latest, "clap enforces --prompt xor --latest");
                latest_prompt_id()?
            };
            commit::cmd_commit(&prompt_id, per_task, message.as_deref())
        }
        Commands::Pr {
            status,
            retry,
            init,
        } => {
            if init {
                cmd_mr_init()
            } else {
                cmd_mr_update(status, retry)
            }
        }
        Commands::Serve { port, all, no_open } => cmd_serve(port, all, no_open),
        Commands::Demo { port, no_open } => cmd_demo(port, no_open),
        Commands::Review { port, all, no_open } => cmd_review(port, all, no_open),
        Commands::MrUpdate { status, retry } => {
            eprintln!(
                "note: `gurgeh mr-update` is now `gurgeh pr` (alias: `gurgeh mr`); the old name keeps working for now."
            );
            cmd_mr_update(status, retry)
        }
        Commands::MrInit => {
            eprintln!(
                "note: `gurgeh mr-init` is now `gurgeh pr --init`; the old name keeps working for now."
            );
            cmd_mr_init()
        }
        // Observational hook path: always exits 0, never reaches the
        // generic error handler in main() (which would exit 1).
        Commands::HookHandler { event } => run_hook_handler(&event),
        Commands::Hooks { action } => cmd_hooks(action),
        Commands::Log { action } => cmd_log(action),
        Commands::Share { action } => cmd_share(action),
        Commands::Team { action } => cmd_team(action),
        Commands::Version => {
            println!("gurgeh {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
    }
}

fn cmd_share(action: ShareAction) -> Result<(), Box<dyn std::error::Error>> {
    match action {
        ShareAction::Sync { team } => {
            let ctx = gurgeh_cli::team::TeamCtx {
                layout: gurgeh_storage::StorageLayout::default_location()
                    .ok_or("home directory is unavailable")?,
                keystore: gurgeh_cli::keystore::open_keystore(),
            };
            let report = gurgeh_cli::share::sync(&ctx, &team)?;
            println!(
                "accepted {}  pending {}  quarantined {}  not for this device {}",
                report.accepted, report.pending, report.quarantined, report.not_for_us
            );
            Ok(())
        }
    }
}

fn cmd_link(action: LinkAction) -> Result<(), Box<dyn std::error::Error>> {
    match action {
        LinkAction::Publish {
            team,
            project,
            licence_list,
            axi,
            once,
        } => gurgeh_cli::link::run_publisher(&team, &project, &licence_list, axi, once),
        LinkAction::Reader {
            team,
            port,
            interval_secs,
            live_bind,
            live_peer,
        } => gurgeh_cli::link::run_reader(
            &team,
            port,
            interval_secs,
            &gurgeh_cli::link::LiveOptions {
                bind: live_bind,
                peers: live_peer,
            },
        ),
    }
}

fn cmd_team(action: TeamAction) -> Result<(), Box<dyn std::error::Error>> {
    match action {
        TeamAction::Status { team } => {
            let ctx = gurgeh_cli::team::TeamCtx {
                layout: gurgeh_storage::StorageLayout::default_location()
                    .ok_or("home directory is unavailable")?,
                keystore: gurgeh_cli::keystore::open_keystore(),
            };
            for line in gurgeh_cli::team::status(&ctx, &team)? {
                println!("{line}");
            }
            Ok(())
        }
        TeamAction::Init {
            name,
            member,
            carrier,
        } => {
            let layout = gurgeh_storage::StorageLayout::default_location()
                .ok_or("home directory is unavailable")?;
            let ctx = gurgeh_cli::team::TeamCtx {
                layout,
                keystore: gurgeh_cli::keystore::open_keystore(),
            };
            let team = gurgeh_cli::team::init(&ctx, &name, &member, &carrier)?;
            println!("created team {}  team_id {}", team.team_name, team.team_id);
            println!("this device {}  role admin", team.device_id);
            println!("warning: add a second admin before relying on this team");
            Ok(())
        }
        TeamAction::Invite {
            team,
            name,
            role,
            expires_days,
        } => {
            let role = match role.as_str() {
                "admin" => gurgeh_feed::member::Role::Admin,
                "voting" => gurgeh_feed::member::Role::Voting,
                "observer" => gurgeh_feed::member::Role::Observer,
                _ => return Err("role must be admin, voting or observer".into()),
            };
            let duration = chrono::Duration::try_days(expires_days).ok_or("invalid expiry")?;
            let expiry = chrono::Utc::now()
                .checked_add_signed(duration)
                .ok_or("invalid expiry")?;
            let ctx = gurgeh_cli::team::TeamCtx {
                layout: gurgeh_storage::StorageLayout::default_location()
                    .ok_or("home directory is unavailable")?,
                keystore: gurgeh_cli::keystore::open_keystore(),
            };
            println!(
                "{}",
                gurgeh_cli::room::invite_with_syncthing(&ctx, &team, &name, role, expiry)?
            );
            Ok(())
        }
        TeamAction::Requests { team } => {
            let ctx = gurgeh_cli::team::TeamCtx {
                layout: gurgeh_storage::StorageLayout::default_location()
                    .ok_or("home directory is unavailable")?,
                keystore: gurgeh_cli::keystore::open_keystore(),
            };
            for request in gurgeh_cli::team::requests(&ctx, &team)? {
                println!(
                    "{}  {}  safety code {}",
                    request.name, request.device_id, request.safety_code
                );
            }
            Ok(())
        }
        TeamAction::Accept { team, device } => {
            let ctx = gurgeh_cli::team::TeamCtx {
                layout: gurgeh_storage::StorageLayout::default_location()
                    .ok_or("home directory is unavailable")?,
                keystore: gurgeh_cli::keystore::open_keystore(),
            };
            gurgeh_cli::team::accept(&ctx, &team, &device)?;
            println!("device added: {device}");
            Ok(())
        }
        TeamAction::Join { token, carrier } => {
            let ctx = gurgeh_cli::team::TeamCtx {
                layout: gurgeh_storage::StorageLayout::default_location()
                    .ok_or("home directory is unavailable")?,
                keystore: gurgeh_cli::keystore::open_keystore(),
            };
            let (code, syncthing) = gurgeh_cli::room::join_with_syncthing(&ctx, &token, &carrier)?;
            println!("join request sent; compare this safety code with an admin: {code}");
            println!("{syncthing}");
            Ok(())
        }
        TeamAction::Link { action } => cmd_link(action),
    }
}

// ─── Helpers ────────────────────────────────────────────────

fn cwd_project_path() -> Result<String, Box<dyn std::error::Error>> {
    let cwd = std::env::current_dir()?;
    Ok(cwd.to_string_lossy().to_string())
}

/// Encode a project path the way Claude Code does: replace / with -
fn claude_projects_dir(project_path: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    // Use the Claude-Code-matching encoder (keeps the leading hyphen). The
    // `project_hash` encoder strips it and is for Gurgeh's OWN storage
    // under ~/.gurgeh/, not for looking up Claude Code's dirs.
    let encoded = claude_project_dir_name(project_path);
    PathBuf::from(home)
        .join(".claude")
        .join("projects")
        .join(encoded)
}

/// Find all Claude Code project directories under ~/.claude/projects/
/// Extracts the real project path from the `cwd` field in JSONL files
/// rather than trying to reverse the hash encoding (which is lossy).
fn all_project_dirs() -> Result<Vec<(String, PathBuf)>, Box<dyn std::error::Error>> {
    let home = std::env::var("HOME")?;
    let projects_dir = PathBuf::from(&home).join(".claude").join("projects");

    if !projects_dir.exists() {
        return Ok(vec![]);
    }

    let mut results = vec![];
    for entry in std::fs::read_dir(&projects_dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            // Extract real cwd from the first JSONL file in this directory
            if let Some(project_path) = extract_cwd_from_dir(&entry.path()) {
                results.push((project_path, entry.path()));
            }
        }
    }
    Ok(results)
}

/// Read the first line with a `cwd` field from any JSONL file in the directory.
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over jsonl files and lines"
)]
fn extract_cwd_from_dir(dir: &Path) -> Option<String> {
    let mut jsonl_files: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(std::result::Result::ok)
        .filter(|e| e.path().extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .collect();
    jsonl_files.sort_by_key(std::fs::DirEntry::file_name);

    for entry in jsonl_files {
        if let Ok(file) = std::fs::File::open(entry.path()) {
            use std::io::{BufRead, BufReader};
            let reader = BufReader::new(file);
            for line in reader.lines().take(20).flatten() {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                    if let Some(cwd) = v.get("cwd").and_then(|c| c.as_str()) {
                        return Some(cwd.to_string());
                    }
                }
            }
        }
    }
    None
}

// ─── Commands ───────────────────────────────────────────────

/// `gurgeh hook-handler <event>`: strictly observational. Reads the hook
/// payload from stdin, spools it under `~/.gurgeh/events/`, and returns the
/// exit code — always 0 (see `hooks::run_hook_handler` for the contract).
/// Never writes to stdout: Claude Code interprets hook stdout.
///
/// The `stop` event additionally runs synchronous single-session ingest of
/// the payload's transcript (design §Stop behavior) so the dashboard is
/// fresh the moment a turn ends. Ingest failures are logged and swallowed
/// inside `run_hook_handler` — exit stays 0.
/// The observational hook's exit path: the exit code must bypass the
/// generic error handler in `main` (which would exit 1 and break the hook
/// contract) — see the comment on `Commands::HookHandler`.
#[allow(
    clippy::disallowed_methods,
    reason = "hook contract: cmd_hook_handler's exit code must bypass the generic error handler (hooks.rs contract docs)"
)]
fn run_hook_handler(event: &str) -> ! {
    std::process::exit(cmd_hook_handler(event))
}

fn cmd_hook_handler(event: &str) -> i32 {
    let home = match std::env::var("HOME") {
        // Empty-but-set HOME would make the spool path relative and litter
        // the hook's cwd — treat it like a missing home.
        Ok(home) if !home.is_empty() => home,
        // No home dir → nowhere to spool OR log. Still observational: the
        // hook must not fail the session over gurgeh's problem.
        _ => return 0,
    };
    let events_dir = PathBuf::from(home).join(".gurgeh").join("events");
    let spool = gurgeh_cli::hooks::SpoolWriter::new(events_dir.clone());
    gurgeh_cli::hooks::run_hook_handler(event, std::io::stdin().lock(), &spool, |transcript| {
        let store = open_store()?;
        // SQ3: the hook path prunes clean ended spools by default;
        // GURGEH_KEEP_SPOOL=1 is the always-on escape hatch for hooks
        // (interactive ingest has the --keep-spool flag instead).
        let opts = ingest::IngestOptions {
            keep_spool: std::env::var("GURGEH_KEEP_SPOOL").is_ok_and(|v| !v.is_empty() && v != "0"),
            policy_bump: false,
        };
        ingest::ingest_session_file_opts(&store, transcript, &events_dir, opts)?;
        Ok(())
    })
}

/// `gurgeh hooks install|uninstall|status`: project-scope Claude Code
/// settings editing. Scope is a parameter internally (`--user` is a Phase 1
/// one-liner) but only Project is exposed on the CLI.
#[allow(
    clippy::excessive_nesting,
    clippy::needless_pass_by_value,
    reason = "sequential guard chain over the hooks action; small enum dispatched by match"
)]
fn cmd_hooks(action: HooksAction) -> Result<(), Box<dyn std::error::Error>> {
    use gurgeh_cli::hooks_config::{self, Scope};

    let cwd = std::env::current_dir()?;
    match action {
        HooksAction::Install { create } => {
            let report = hooks_config::install(&cwd, Scope::Project, create)?;
            if report.created_claude_dir {
                if let Some(settings_dir) = report.settings_path.parent() {
                    println!("Created {}", settings_dir.display());
                }
            }
            if !report.added.is_empty() {
                println!(
                    "Installed gurgeh hooks for {} events into {}:",
                    report.added.len(),
                    report.settings_path.display()
                );
                for event in &report.added {
                    println!("  + {event}");
                }
            }
            if !report.already_present.is_empty() {
                println!(
                    "{} events were already installed:",
                    report.already_present.len()
                );
                for event in &report.already_present {
                    println!("  = {event}");
                }
            }
            println!("\nVerify with `gurgeh hooks status`. Remove with `gurgeh hooks uninstall`.");
            Ok(())
        }
        HooksAction::Uninstall => {
            let report = hooks_config::uninstall(&cwd, Scope::Project)?;
            if report.removed == 0 {
                println!(
                    "No gurgeh hooks found in {} — nothing to remove.",
                    report.settings_path.display()
                );
            } else {
                println!(
                    "Removed {} gurgeh hook entries from {} (other hooks untouched).",
                    report.removed,
                    report.settings_path.display()
                );
            }
            Ok(())
        }
        HooksAction::Status => {
            let report = hooks_config::status(&cwd, Scope::Project)?;
            println!("Settings: {}", report.settings_path.display());
            if !report.settings_exists {
                println!("  (file does not exist)");
            }
            for s in &report.events {
                println!(
                    "  {:<20} {}",
                    s.event,
                    if s.installed {
                        "installed"
                    } else {
                        "not installed"
                    }
                );
            }
            let wired = report.events.iter().filter(|s| s.installed).count();
            println!(
                "\n{}/{} events wired to gurgeh hook-handler.",
                wired,
                report.events.len()
            );
            Ok(())
        }
    }
}

/// Which projects one ingest pass covers.
enum IngestScope {
    /// The cwd project's transcripts under ~/.claude/projects.
    Cwd,
    /// Every project under ~/.claude/projects.
    All,
    /// An arbitrary directory of JSONL transcripts (escape hatch).
    Path(PathBuf),
}

/// Aggregate result of one ingest pass over the selected projects.
#[derive(Default)]
struct IngestPass {
    sessions: u32,
    runs: u32,
    prompts: u32,
    unexplained: u32,
    /// SQ4: sessions skipped because the project's pinned redaction policy
    /// differs from this binary's (silent skip is the bug this fixes —
    /// audit §4.2 item 2). Never 0-and-silent: the summary prints it.
    policy_boundary_skipped: usize,
    /// Sessions whose jj attribution was skipped because their transcript
    /// timestamps were unreadable (audit §5.3 / itw18-h5). Printed for the
    /// same reason as `policy_boundary_skipped`: a feature that quietly
    /// stops working is the bug.
    jj_attribution_skipped: usize,
    /// False when no Claude Code project dir exists for the selected scope
    /// (fresh machine / never used Claude Code here).
    projects_found: bool,
    /// Projects that failed to ingest: (project path, error). A failing
    /// project never aborts the others (Decision #21).
    failures: Vec<(String, String)>,
}

/// Ingest each project independently, isolating per-project errors so one
/// broken project can't abort the rest. `verbose` gates human output.
// pass counters accumulate bounded per-project results.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "accumulated per-project counts bounded by the project list"
)]
fn ingest_projects(
    store: &gurgeh_storage::LocalStore,
    projects: &[(String, PathBuf)],
    events_dir: &Path,
    verbose: bool,
    opts: ingest::IngestOptions,
) -> IngestPass {
    let mut pass = IngestPass {
        projects_found: true,
        ..IngestPass::default()
    };

    // jj probe results for projects that actually had sessions; feeds the
    // one-per-invocation jj-less nudge after the loop.
    let mut jj_statuses: Vec<gurgeh_reader::JjStatus> = Vec::new();

    for (project_path, project_dir) in projects {
        let result =
            match ingest::ingest_project_opts(store, project_path, project_dir, events_dir, opts) {
                Ok(r) => r,
                Err(e) => {
                    pass.failures.push((project_path.clone(), e.to_string()));
                    continue;
                }
            };
        pass.sessions += result.sessions;
        pass.runs += result.runs;
        pass.prompts += result.prompts;
        pass.unexplained += result.unexplained;
        pass.policy_boundary_skipped += result.policy_boundary_skipped;
        pass.jj_attribution_skipped += result.jj_attribution_skipped;

        if result.sessions > 0 {
            jj_statuses.push(result.jj_status);
            if verbose {
                println!(
                    "  {} — {} sessions → {} runs, {} prompts{}",
                    project_path,
                    result.sessions,
                    result.runs,
                    result.prompts,
                    if result.unexplained > 0 {
                        format!(". {} unexplained files", result.unexplained)
                    } else {
                        String::new()
                    }
                );
            }
        }
    }

    // jj-less golden path: name the degradation ONCE per invocation, on
    // stderr, with the fix. Interactive commands only — the Stop-hook ingest
    // path never prints (hooks are silent by contract).
    if verbose {
        if let Some(nudge) = ingest::jj_degradation_notice(&jj_statuses) {
            eprintln!("{nudge}");
        }
    }

    pass
}

/// One-line SQ4 notice for a policy-boundary skip: per-project event
/// emission freezes until an explicit `--policy-bump` (SQ4). The freeze
/// used to be completely silent — the ingest summary showed sessions/runs/
/// prompts only, so the next redaction-policy bump would have frozen every
/// project's event log with no user-visible sign (audit §4.2 item 2).
fn policy_boundary_notice(skipped: usize) -> Option<String> {
    (skipped > 0).then(|| {
        format!(
            "{skipped} session(s) skipped: the redaction policy changed since their events \
             were logged. Run `gurgeh ingest --policy-bump` to re-derive them under the new policy."
        )
    })
}

/// One-line notice for the timestamp-fallback guard: a session whose
/// transcript timestamps could not be parsed gets a fabricated time window,
/// so `merge_jj_into_sessions` skips it rather than attribute unrelated jj
/// commits to it (audit §5.3 / itw18-h5). The cost is real — no per-turn jj
/// snapshots, and unexplained changes fall back to the transcript tier — so
/// it is named here instead of degrading silently.
fn jj_attribution_notice(skipped: usize) -> Option<String> {
    (skipped > 0).then(|| {
        format!(
            "{skipped} session(s) skipped jj attribution: their transcript timestamps were \
             unreadable, so their jj snapshots and VCS-baseline unexplained changes are unavailable."
        )
    })
}

/// One ingest pass over the selected scope. Shared by `gurgeh ingest`, the
/// serve-time auto-ingest, and the background rescan (which runs silent).
fn perform_ingest(
    scope: &IngestScope,
    verbose: bool,
) -> Result<IngestPass, Box<dyn std::error::Error>> {
    perform_ingest_opts(scope, verbose, ingest::IngestOptions::default())
}

/// [`perform_ingest`] with explicit SQ3/SQ4 knobs (`gurgeh ingest` flags).
fn perform_ingest_opts(
    scope: &IngestScope,
    verbose: bool,
    opts: ingest::IngestOptions,
) -> Result<IngestPass, Box<dyn std::error::Error>> {
    let store = open_store()?;

    let projects = match scope {
        IngestScope::All => all_project_dirs()?,
        IngestScope::Cwd => {
            let pp = cwd_project_path()?;
            let dir = claude_projects_dir(&pp);
            if !dir.exists() {
                return Ok(IngestPass::default());
            }
            vec![(pp, dir)]
        }
        IngestScope::Path(dir) => {
            if !dir.is_dir() {
                return Err(format!(
                    "{} is not a directory. `gurgeh ingest [PATH]` expects a directory \
                     containing Claude Code .jsonl transcripts. \
                     Fix: point it at a transcript directory, or run plain `gurgeh ingest` \
                     for this project's own history.",
                    dir.display()
                )
                .into());
            }
            // Project identity comes from the transcripts' own `cwd` field;
            // fall back to the directory path for cwd-less exports.
            let pp = extract_cwd_from_dir(dir).unwrap_or_else(|| dir.to_string_lossy().to_string());
            vec![(pp, dir.clone())]
        }
    };

    if projects.is_empty() {
        return Ok(IngestPass::default());
    }

    // Hook-event spool location — same derivation as the hook handler, so
    // batch ingest merges the observed execution facts the hooks captured.
    let events_dir = std::env::var("HOME")
        .ok()
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".gurgeh").join("events"))
        .unwrap_or_default();

    Ok(ingest_projects(
        &store,
        &projects,
        &events_dir,
        verbose,
        opts,
    ))
}

/// `gurgeh log emit|verify` — scope resolution + dispatch into `log_cmd`.
fn cmd_log(action: LogAction) -> Result<(), Box<dyn std::error::Error>> {
    use gurgeh_cli::log_cmd::{cmd_log_emit, cmd_log_verify, LogScope};
    let store = gurgeh_cli::open_store()?;
    let scope =
        |session: Option<String>, all: bool| -> Result<LogScope, Box<dyn std::error::Error>> {
            Ok(LogScope {
                session_prefix: session,
                all,
                project_path: cwd_project_path()?,
            })
        };
    match action {
        LogAction::Emit {
            session,
            since,
            all,
        } => {
            let since = since
                .map(|s| {
                    chrono::DateTime::parse_from_rfc3339(&s)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .map_err(|e| {
                            format!("--since must be RFC 3339 (e.g. 2026-07-14T00:00:00Z): {e}")
                        })
                })
                .transpose()?;
            cmd_log_emit(&store, &scope(session, all)?, since)
        }
        LogAction::Verify { session, all } => {
            if cmd_log_verify(&store, &scope(session, all)?)? {
                Ok(())
            } else {
                // Nonzero exit is the CI policy-gate primitive (design §8).
                Err("event log verification failed — the hash chain diverges (see above)".into())
            }
        }
    }
}

fn cmd_ingest(
    all: bool,
    path: Option<PathBuf>,
    opts: ingest::IngestOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    let scope = match path {
        Some(p) => IngestScope::Path(p),
        None if all => IngestScope::All,
        None => IngestScope::Cwd,
    };
    let pass = perform_ingest_opts(&scope, true, opts)?;

    if !pass.projects_found {
        match scope {
            IngestScope::All => eprintln!(
                "No Claude Code projects found.\n\
                 Expected: ~/.claude/projects/"
            ),
            _ => eprintln!(
                "No Claude Code sessions found for this project.\n\
                 Looked in: {}\n\n\
                 Run `gurgeh ingest --all` to ingest all projects.",
                claude_projects_dir(&cwd_project_path()?).display()
            ),
        }
        return Ok(());
    }

    println!(
        "\nIngested {} sessions → {} runs, {} prompts.{}",
        pass.sessions,
        pass.runs,
        pass.prompts,
        if pass.unexplained > 0 {
            format!(" {} unexplained files.", pass.unexplained)
        } else {
            String::new()
        }
    );

    // SQ4 (audit §4.2 item 2): the policy-boundary freeze used to be silent
    // — nothing told the user that event emission stopped until an explicit
    // `--policy-bump`. Name the skip and the remedy.
    if let Some(notice) = policy_boundary_notice(pass.policy_boundary_skipped) {
        eprintln!("{notice}");
    }

    if let Some(notice) = jj_attribution_notice(pass.jj_attribution_skipped) {
        eprintln!("{notice}");
    }

    if !pass.failures.is_empty() {
        for (project, err) in &pass.failures {
            eprintln!("failed: {project} — {err}");
        }
        return Err(format!(
            "{} project(s) failed to ingest (listed above); the rest were ingested normally.",
            pass.failures.len()
        )
        .into());
    }

    Ok(())
}

// ─── ID resolution: full UUIDs or unambiguous prefixes ─────────────

#[derive(Debug, Clone, Copy, PartialEq)]
enum IdKind {
    Prompt,
    Run,
    Session,
}

/// Match `input` (lowercased hex prefix or full UUID) against known ids.
/// Pure so it's unit-testable; callers collect the candidate id lists.
fn match_id_prefix(candidates: &[(Uuid, IdKind)], input: &str) -> Vec<(Uuid, IdKind)> {
    let needle = input.to_lowercase();
    candidates
        .iter()
        .filter(|(id, _)| id.to_string().starts_with(&needle))
        .copied()
        .collect()
}

/// Resolve a user-supplied id (full UUID or prefix) against everything in
/// the store, prompt-first. Errors name the problem and the fix.
// matches[0] is guarded by the len()==1 arm below.
#[allow(
    clippy::indexing_slicing,
    reason = "matches[0] guarded by the len()==1 match arm"
)]
fn resolve_id(
    store: &gurgeh_storage::LocalStore,
    input: &str,
) -> Result<(Uuid, IdKind), Box<dyn std::error::Error>> {
    // Full UUIDs skip the scan: try prompt (the unit of review) first.
    if let Ok(id) = Uuid::parse_str(input) {
        if store.get_prompt(id)?.is_some() {
            return Ok((id, IdKind::Prompt));
        }
        if store.get_run(id)?.is_some() {
            return Ok((id, IdKind::Run));
        }
        if store.get_session(id)?.is_some() {
            return Ok((id, IdKind::Session));
        }
        return Err(format!("Not found: {input}. Run `gurgeh list` to see what exists.").into());
    }

    if input.len() < 4 || !input.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return Err(format!(
            "{input} is not an ID. Use a full UUID or a prefix of at least 4 hex \
             characters — `gurgeh list` shows them."
        )
        .into());
    }

    let mut candidates: Vec<(Uuid, IdKind)> = Vec::new();
    for p in store.list_prompts(&gurgeh_storage::PromptFilter::default())? {
        candidates.push((p.id, IdKind::Prompt));
    }
    for r in store.list_runs(RunFilter::default())? {
        candidates.push((r.id, IdKind::Run));
    }
    for s in store.list_sessions(SessionFilter::default())? {
        candidates.push((s.id, IdKind::Session));
    }

    let matches = match_id_prefix(&candidates, input);
    match matches.len() {
        1 => Ok(matches[0]),
        0 => Err(format!("Not found: {input}. Run `gurgeh list` to see what exists.").into()),
        n => Err(format!(
            "{input} is ambiguous — {n} ids start with it:\n{}\nUse more characters.",
            matches
                .iter()
                .take(5)
                .map(|(id, kind)| format!("  {id} ({kind:?})"))
                .collect::<Vec<_>>()
                .join("\n")
        )
        .into()),
    }
}

/// Resolve a `--prompt` argument (UUID or prefix) to a prompt id string.
fn resolve_prompt_arg(input: &str) -> Result<String, Box<dyn std::error::Error>> {
    if Uuid::parse_str(input).is_ok() {
        return Ok(input.to_string());
    }
    let store = open_store()?;
    match resolve_id(&store, input)? {
        (id, IdKind::Prompt) => Ok(id.to_string()),
        (id, kind) => Err(format!(
            "{input} resolves to a {kind:?} ({id}), but `gurgeh commit` takes a prompt. \
             Run `gurgeh list` to find the prompt."
        )
        .into()),
    }
}

/// The cwd project's most recent prompt — powers `gurgeh commit --latest`.
fn latest_prompt_id() -> Result<String, Box<dyn std::error::Error>> {
    let store = open_store()?;
    let prompts = store.list_prompts(&gurgeh_storage::PromptFilter {
        project_path: Some(cwd_project_path()?),
        sort_by: Some(gurgeh_storage::PromptSortField::StartedAt),
        sort_order: Some(SortOrder::Desc),
        limit: Some(1),
        ..Default::default()
    })?;
    prompts.first().map(|p| p.id.to_string()).ok_or_else(|| {
        "No prompts ingested for this project yet. Fix: run `gurgeh` (or `gurgeh ingest`) \
         first, then retry `gurgeh commit --latest`."
            .into()
    })
}

fn cmd_list(
    runs: bool,
    sessions: bool,
    all: bool,
    limit: Option<u32>,
) -> Result<(), Box<dyn std::error::Error>> {
    let store = open_store()?;

    let project_filter = if all { None } else { Some(cwd_project_path()?) };

    if !runs && !sessions {
        // Default: prompts — the unit of review.
        let entries = store.list_prompts(&gurgeh_storage::PromptFilter {
            project_path: project_filter,
            sort_by: Some(gurgeh_storage::PromptSortField::StartedAt),
            sort_order: Some(SortOrder::Desc),
            limit,
            ..Default::default()
        })?;

        if entries.is_empty() {
            println!("No prompts found. Run `gurgeh` (or `gurgeh ingest`) first.");
            return Ok(());
        }

        println!(
            "{:<38} {:<12} {:<6} {:<12} {:<10} MESSAGE",
            "ID", "TYPE", "SESS", "OUTCOME", "REVIEW"
        );
        println!("{}", "-".repeat(120));

        for e in &entries {
            let msg: String = e.user_message.chars().take(48).collect();
            println!(
                "{:<38} {:<12} {:<6} {:<12} {:<10} {}",
                e.id, e.prompt_type, e.session_count, e.outcome, e.review_status, msg,
            );
        }

        println!("\n{} prompts", entries.len());
        return Ok(());
    }

    if sessions {
        let filter = SessionFilter {
            project_path: project_filter,
            limit,
            ..Default::default()
        };
        let entries = store.list_sessions(filter)?;

        if entries.is_empty() {
            println!("No sessions found. Run `gurgeh ingest` first.");
            return Ok(());
        }

        println!(
            "{:<38} {:<12} {:<10} {:<8} {:<6} STARTED",
            "ID", "OUTCOME", "REVIEW", "FILES", "MSGS"
        );
        println!("{}", "-".repeat(100));

        for e in &entries {
            println!(
                "{:<38} {:<12} {:<10} {:<8} {:<6} {}",
                e.id,
                e.outcome,
                e.review_status,
                e.files_changed_count,
                e.message_count,
                &e.started_at[..19],
            );
        }

        println!("\n{} sessions", entries.len());
    } else {
        let filter = RunFilter {
            project_path: project_filter,
            limit,
            sort_by: Some(RunSortField::StartedAt),
            sort_order: Some(SortOrder::Desc),
            ..Default::default()
        };
        let entries = store.list_runs(filter)?;

        if entries.is_empty() {
            println!("No runs found. Run `gurgeh ingest` first.");
            return Ok(());
        }

        println!(
            "{:<38} {:<14} {:<8} {:<14} {:<10} STARTED",
            "ID", "TYPE", "SESS", "OUTCOME", "REVIEW"
        );
        println!("{}", "-".repeat(100));

        for e in &entries {
            let outcome_display = format_outcome(&e.outcome, e.sessions_passed, e.sessions_failed);
            println!(
                "{:<38} {:<14} {:<8} {:<14} {:<10} {}",
                e.id,
                e.run_type,
                e.session_count,
                outcome_display,
                e.review_status,
                &e.started_at[..19],
            );
        }

        println!("\n{} runs", entries.len());
    }

    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "one render pass over the resolved id; decomposition would scatter the kind dispatch"
)]
fn cmd_show(id_str: &str) -> Result<(), Box<dyn std::error::Error>> {
    let store = open_store()?;
    let (id, kind) = resolve_id(&store, id_str)?;

    // Prompt — the unit of review — prints first-class.
    if kind == IdKind::Prompt {
        let prompt = store
            .get_prompt(id)?
            .ok_or_else(|| format!("Prompt vanished during lookup: {id}"))?;
        println!("Prompt: {}", prompt.id);
        println!("Message: {}", prompt.user_message);
        println!("Type: {:?}", prompt.prompt_type);
        println!("Project: {}", prompt.project_path);
        if let Some(line) = format_repos_line(&prompt.repo_roots) {
            println!("{line}");
        }
        println!(
            "Time: {} → {}",
            prompt.started_at.format("%Y-%m-%d %H:%M:%S"),
            prompt.ended_at.format("%H:%M:%S")
        );
        println!("Duration: {}s", prompt.duration_seconds);
        println!();
        println!("Sessions: {}", prompt.session_ids.len());
        println!("Outcome: {:?}", prompt.outcome);
        println!(
            "Files changed: {} ({} unexplained)",
            prompt.files_changed.len(),
            prompt.unexplained_files.len()
        );
        for f in &prompt.unexplained_files {
            println!("  ⚑ {f} — changed but never mentioned");
        }
        if !prompt.tasks.is_empty() {
            println!("\nTasks ({}):", prompt.tasks.len());
            for t in &prompt.tasks {
                println!("  [{:?}] {}", t.status, t.name);
            }
        }
        println!("\nReview: {:?}", prompt.review.status);
        return Ok(());
    }

    // Run
    if let Some(run) = store.get_run(id)? {
        println!("Run: {}", run.id);
        println!("Type: {:?}", run.run_type);
        println!("Project: {}", run.project_path);
        println!(
            "Time: {} → {}",
            run.started_at.format("%Y-%m-%d %H:%M:%S"),
            run.ended_at.format("%H:%M:%S")
        );
        println!("Duration: {}s", run.duration_seconds);
        println!();

        println!("Sessions: {}", run.session_ids.len());
        println!(
            "Outcome: {} (passed: {}, failed: {}, incomplete: {})",
            format_run_outcome(&run.outcome),
            run.stats.sessions_passed,
            run.stats.sessions_failed,
            run.stats.sessions_incomplete
        );
        println!(
            "Files changed: {} ({} unexplained)",
            run.stats.total_files_changed,
            run.unexplained_files.len()
        );
        println!(
            "Lines: +{} -{}",
            run.stats.total_lines_added, run.stats.total_lines_removed
        );
        println!(
            "Tokens: {} in / {} out",
            run.stats.total_tokens_in, run.stats.total_tokens_out
        );
        println!("Review: {:?}", run.review.status);

        if let Some(prompt) = &run.ralph_prompt {
            println!(
                "\nRalph prompt: {}",
                prompt.lines().next().unwrap_or("(empty)")
            );
        }

        if !run.unexplained_files.is_empty() {
            println!("\nUnexplained files:");
            for f in &run.unexplained_files {
                println!("  ! {f}");
            }
        }

        // List sessions in this run
        let sessions = store.get_run_sessions(run.id)?;
        if !sessions.is_empty() {
            println!("\nSessions:");
            for (i, s) in sessions.iter().enumerate() {
                let idx_label = match s.ralph_iteration_index {
                    Some(idx) => format!("#{idx}"),
                    None => format!("#{i}"),
                };
                println!(
                    "  {} {} {:?} — {} files, {} msgs",
                    idx_label,
                    s.id,
                    s.outcome,
                    s.files_changed.len(),
                    s.conversation.len()
                );
            }
        }

        return Ok(());
    }

    // Try as session
    if let Some(session) = store.get_session(id)? {
        println!("Session: {}", session.id);
        println!(
            "Source: {} ({})",
            session.source_session_id,
            session.slug.as_deref().unwrap_or("no slug")
        );
        println!("Project: {}", session.project_path);
        println!(
            "Time: {} → {}",
            session.started_at.format("%Y-%m-%d %H:%M:%S"),
            session.ended_at.format("%H:%M:%S")
        );
        println!("Duration: {}s", session.duration_seconds);
        println!("Outcome: {:?}", session.outcome);
        println!("Review: {:?}", session.review.status);
        println!("Messages: {}", session.conversation.len());
        println!("Files changed: {}", session.files_changed.len());
        println!("Commands: {}", session.commands.len());
        println!("jj changes: {}", session.jj_changes.len());

        if let Some(run_id) = session.run_id {
            println!("Run: {run_id}");
        }

        if !session.files_changed.is_empty() {
            println!("\nFiles changed:");
            for f in &session.files_changed {
                let discussed = match f.discussed_in_conversation {
                    Some(true) => "",
                    Some(false) => " [unexplained]",
                    None => " [?]",
                };
                println!(
                    "  {:?} {} +{} -{}{}",
                    f.change_type, f.path, f.lines_added, f.lines_removed, discussed
                );
            }
        }

        return Ok(());
    }

    Err(format!("session not found: {id_str}").into())
}

use gurgeh_reader::repo_display_name;

/// Render per-repo diff groups (ITW-63). One root → exactly the legacy
/// output; several → a `═ <repo> ═` section per repo, in sorted root order.
fn render_diff_groups(groups: &[(String, Vec<gurgeh_schema::DiffHunk>)]) -> String {
    let mut out = String::new();
    let multi = groups.len() > 1;
    for (root, hunks) in groups {
        if multi {
            out.push_str("════ ");
            out.push_str(repo_display_name(root));
            out.push_str(" ════\n");
        }
        for hunk in hunks {
            out.push_str("--- ");
            out.push_str(&hunk.path);
            out.push('\n');
            out.push_str(&hunk.diff);
            out.push('\n');
        }
    }
    out
}

/// "Repos: a, b" for multi-repo prompts; None when there's nothing worth
/// saying (zero or one root — the single-repo case stays visually unchanged).
fn format_repos_line(repo_roots: &[String]) -> Option<String> {
    if repo_roots.len() < 2 {
        return None;
    }
    let names: Vec<&str> = repo_roots.iter().map(|r| repo_display_name(r)).collect();
    Some(format!("Repos: {}", names.join(", ")))
}

fn cmd_diff(id_str: &str) -> Result<(), Box<dyn std::error::Error>> {
    let store = open_store()?;
    let (id, kind) = resolve_id(&store, id_str)?;

    // Prompt: aggregate its jj snapshots (the prompt-centric default).
    if kind == IdKind::Prompt {
        let prompt = store
            .get_prompt(id)?
            .ok_or_else(|| format!("Prompt vanished during lookup: {id}"))?;
        let repo_path = prompt.repo_root.as_deref().unwrap_or(&prompt.project_path);

        if prompt.jj_snapshots.is_empty() {
            println!("No jj snapshots for this prompt — showing file summary instead:\n");
            for f in &prompt.files_changed {
                println!(
                    "  {:?} {} +{} -{}",
                    f.change_type, f.path, f.total_lines_added, f.total_lines_removed
                );
            }
        } else {
            // Multi-root aware (ITW-63): snapshots aggregate per repo; roots
            // without jj degrade individually, not all-or-nothing.
            let groups = gurgeh_reader::aggregate_multi_root_diff(repo_path, &prompt.jj_snapshots);
            if groups.is_empty() {
                println!("No jj diff available for this prompt's time range.");
            } else {
                print!("{}", render_diff_groups(&groups));
            }
        }
        return Ok(());
    }

    if kind == IdKind::Session {
        return Err(format!(
            "{id_str} is a session. `gurgeh diff` works on prompts and runs — \
             run `gurgeh list` to find the prompt this session belongs to."
        )
        .into());
    }

    if let Some(run) = store.get_run(id)? {
        let repo_path = run.repo_root.as_deref().unwrap_or(&run.project_path);

        // Collect jj changes from all sessions in this run
        let sessions = store.get_run_sessions(run.id)?;
        let all_changes: Vec<gurgeh_schema::JjChange> = sessions
            .iter()
            .flat_map(|s| s.jj_changes.iter().cloned())
            .collect();

        if all_changes.is_empty() {
            println!("No jj snapshots for this run — showing file summary instead:\n");
            for f in &run.files_changed {
                println!(
                    "  {:?} {} +{} -{}",
                    f.change_type, f.path, f.total_lines_added, f.total_lines_removed
                );
            }
        } else {
            let groups = gurgeh_reader::aggregate_multi_root_diff(repo_path, &all_changes);
            if groups.is_empty() {
                println!("No jj diff available for this run's time range.");
            } else {
                print!("{}", render_diff_groups(&groups));
            }
        }
        return Ok(());
    }

    Err(format!("run not found: {id_str}").into())
}

/// Sleep for the rescan thread. The thread is a plain `std::thread` (not
/// tokio), so sleeping here blocks no executor — the disallowed-methods
/// ban targets async code (kit's clippy.toml reason sanctions this).
#[allow(
    clippy::disallowed_methods,
    reason = "sync rescan thread (std::thread::spawn), not async — blocks no executor; audit Check 5 confirmed the correct pattern"
)]
fn rescan_sleep(interval: std::time::Duration) {
    std::thread::sleep(interval);
}

/// How often the serving process rescans `~/.claude/projects` for sessions
/// that landed on disk after startup. Interval polling was chosen over a
/// file watcher deliberately: it needs no new dependency, the Stop hook
/// already ingests live sessions the moment a turn ends on hook-installed
/// machines, and a rescan is only the fallback for hook-less installs —
/// where a sub-minute cadence is far below the human review loop anyway.
fn rescan_interval() -> std::time::Duration {
    let secs = std::env::var("GURGEH_RESCAN_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60)
        .max(1);
    std::time::Duration::from_secs(secs)
}

/// Probe `port` before printing a URL or opening a browser, so a busy port
/// fails with a fix instead of a bare bind error (Decision #20).
fn probe_port(port: u16, command: &str) -> Result<(), Box<dyn std::error::Error>> {
    let addr = format!("127.0.0.1:{port}");
    match std::net::TcpListener::bind(&addr) {
        Ok(probe) => {
            drop(probe);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Err(format!(
            "Port {port} is already in use: another program (perhaps a running \
             `gurgeh serve` or `gurgeh demo`) is listening on {addr}. \
             Fix: stop that process, or pick a free port with \
             `gurgeh {command} --port {}`.",
            port.saturating_add(1)
        )
        .into()),
        Err(e) => Err(format!(
            "Could not listen on {addr}: {e}. \
             Fix: pick another port with `gurgeh {command} --port <p>`."
        )
        .into()),
    }
}

fn cmd_serve(port: u16, all: bool, no_open: bool) -> Result<(), Box<dyn std::error::Error>> {
    // Fail fast on a busy port — before ingest work, before any browser opens.
    probe_port(port, "serve")?;

    // One-command first run (Decision #18): ingest before serving so the
    // dashboard has data on first paint; keep serving even if ingest fails.
    let scope = if all {
        IngestScope::All
    } else {
        IngestScope::Cwd
    };
    match perform_ingest(&scope, true) {
        Ok(pass) if !pass.projects_found => {
            let scope_desc = if all {
                "any project".to_string()
            } else {
                cwd_project_path().unwrap_or_else(|_| "this directory".to_string())
            };
            println!(
                "No Claude Code history found for {scope_desc} yet — the dashboard starts empty.\n\
                 What to do:\n\
                 \x20 - work with Claude Code here, then refresh (Gurgeh rescans every {}s)\n\
                 \x20 - install live capture so sessions appear as they happen: gurgeh hooks install\n\
                 \x20 - or explore Gurgeh on bundled sample sessions right now: gurgeh demo",
                rescan_interval().as_secs()
            );
        }
        Ok(pass) => {
            for (project, err) in &pass.failures {
                eprintln!("note: could not ingest {project} ({err}); serving the rest");
            }
            // SQ4 (audit §4.2 item 2): the policy-boundary freeze must be
            // visible on the serve-time auto-ingest too — a silent event-log
            // freeze is exactly the bug this fixes.
            if let Some(notice) = policy_boundary_notice(pass.policy_boundary_skipped) {
                eprintln!("{notice}");
            }
            if let Some(notice) = jj_attribution_notice(pass.jj_attribution_skipped) {
                eprintln!("{notice}");
            }
        }
        Err(e) => eprintln!("note: initial ingest failed ({e}); serving existing data"),
    }

    // Background rescan: keeps the store fresh while serving. Errors are
    // deliberately swallowed — a transient ingest failure must never take
    // the dashboard down, and the next tick retries anyway.
    let interval = rescan_interval();
    std::thread::spawn(move || loop {
        rescan_sleep(interval);
        let scope = if all {
            IngestScope::All
        } else {
            IngestScope::Cwd
        };
        if let Err(e) = perform_ingest(&scope, false) {
            eprintln!("note: rescan ingest failed ({e}); next tick retries");
        }
    });

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let project_path = if all { None } else { Some(cwd_project_path()?) };

        let addr = format!("127.0.0.1:{port}");
        let token = uuid::Uuid::new_v4().simple().to_string();
        let url = format!("http://{addr}/?token={token}");

        println!("Gurgeh server starting at {url}");
        if let Some(project) = project_path.as_deref() {
            println!("Scoped to: {project}");
        } else {
            println!("Showing all projects");
        }

        if !no_open {
            if let Err(e) = open_browser(&url) {
                eprintln!("note: could not open a browser ({e}); open {url} manually");
            }
        }

        server::run_server(&addr, project_path, token).await
    })
}

/// `gurgeh demo`: ingest the bundled sample sessions into the ISOLATED demo
/// store (`~/.gurgeh/demo` — never the real store) and serve the normal
/// dashboard over it. Works on a machine with no Claude Code history and no
/// pre-existing `~/.gurgeh`.
fn cmd_demo(port: u16, no_open: bool) -> Result<(), Box<dyn std::error::Error>> {
    use gurgeh_cli::demo;

    let layout = gurgeh_storage::StorageLayout::default_location().ok_or(
        "Could not determine your home directory (the HOME environment variable is unset), \
         so there is nowhere to put the demo data. \
         Fix: set HOME to your home directory and re-run `gurgeh demo`.",
    )?;
    let demo_root = demo::demo_root(layout.root());

    let report = demo::prepare_demo_store(&demo_root).map_err(|e| {
        format!(
            "Could not prepare the demo data under {}: {}. \
             The demo store is isolated from your real Gurgeh data, so it is safe to reset. \
             Fix: check the directory is writable, or delete it and re-run `gurgeh demo`.",
            demo_root.display(),
            e
        )
    })?;

    println!(
        "Demo data ready ({} sessions → {} runs, {} prompts; isolated store: {}).",
        report.sessions,
        report.runs,
        report.prompts,
        demo_root.display()
    );

    let addr = format!("127.0.0.1:{port}");
    // Busy port fails with a fix instead of a bare bind error.
    probe_port(port, "demo")?;

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let url = format!("http://{addr}/?token={token}");

        println!("\nGurgeh demo dashboard: {url}");
        println!(
            "Start with the \"webhook signature verification\" prompt — the agent reported \
             \"12 passed\", but the hooks observed pytest exit 1 (TestFailure, observed)."
        );

        if !no_open {
            if let Err(e) = open_browser(&url) {
                eprintln!("note: could not open a browser ({e}); open {url} manually");
            }
        }

        server::run_server_at_root(
            &addr,
            Some(demo::DEMO_PROJECT_PATH.to_string()),
            token,
            &demo_root,
        )
        .await
    })
}

fn cmd_mr_update(status: bool, retry: bool) -> Result<(), Box<dyn std::error::Error>> {
    use gurgeh_cli::forge::Forge;
    use gurgeh_cli::mr_update;
    use gurgeh_cli::remote::{resolve_backend, write_repo_config, RemoteBackend, ResolveError};

    let store = open_store()?;
    let repo_path = cwd_project_path()?;

    // --status is read-only and forge-agnostic: doesn't need backend resolution.
    if status {
        let pending = store.list_pending_mr_updates(&repo_path)?;
        print!("{}", mr_update::format_pending_queue(&pending));
        return Ok(());
    }

    // Both the default update flow and --retry need a forge.
    let backend = match resolve_backend(&repo_path) {
        Ok(b) => b,
        Err(ResolveError::Ambiguous(reason)) => {
            // Local-only repo OR unrecognized remote: prompt the user.
            let chosen = prompt_user_for_backend(&reason)?;
            write_repo_config(&repo_path, chosen)?;
            println!("Saved backend choice to {repo_path}/.gurgeh/config.toml");
            chosen
        }
        Err(e) => return Err(format!("backend resolution failed: {e}").into()),
    };

    let forge = match backend {
        RemoteBackend::GitHub => Forge::github_from_env()?,
        RemoteBackend::GitLab => Forge::gitlab_from_env()?,
    };

    let rt = tokio::runtime::Runtime::new()?;

    if retry {
        let report = rt.block_on(mr_update::retry_pending(&repo_path, &forge, &store))?;
        for line in report.format_for_cli() {
            println!("{line}");
        }
        return Ok(());
    }

    // Default flow: apply Gurgeh intent to this branch's MR/PR.
    let outcome = rt.block_on(mr_update::run_mr_update(&repo_path, &forge, &store))?;
    for line in outcome.format_for_cli() {
        println!("{line}");
    }

    Ok(())
}

fn cmd_review(port: u16, all: bool, no_open: bool) -> Result<(), Box<dyn std::error::Error>> {
    // Fail fast on a busy port — before printing a URL or opening a browser.
    probe_port(port, "review")?;

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let project_path = if all { None } else { Some(cwd_project_path()?) };

        let addr = format!("127.0.0.1:{port}");
        let token = uuid::Uuid::new_v4().simple().to_string();
        let url = format!("http://{addr}/review/current?token={token}");

        println!("Gurgeh review starting at {url}");
        if let Some(project) = project_path.as_deref() {
            println!("Scoped to: {project}");
        } else {
            println!("Showing all projects");
        }

        if !no_open {
            if let Err(e) = open_browser(&url) {
                eprintln!("note: could not open a browser ({e}); open {url} manually");
            }
        }

        server::run_server(&addr, project_path, token).await
    })
}

fn cmd_mr_init() -> Result<(), Box<dyn std::error::Error>> {
    use gurgeh_cli::forge::Forge;
    use gurgeh_cli::remote::{resolve_backend, RemoteBackend, ResolveError};

    let repo_path = cwd_project_path()?;
    let backend = match resolve_backend(&repo_path) {
        Ok(b) => b,
        Err(ResolveError::Ambiguous(_)) => {
            return Err(
                "Cannot determine forge backend. Run `gurgeh pr` first to set it up.".into(),
            );
        }
        Err(e) => return Err(format!("backend resolution failed: {e}").into()),
    };
    let forge = match backend {
        RemoteBackend::GitHub => Forge::github_from_env()?,
        RemoteBackend::GitLab => Forge::gitlab_from_env()?,
    };

    let rt = tokio::runtime::Runtime::new()?;
    let outcome = rt.block_on(gurgeh_cli::mr_init::run_mr_init(&repo_path, &forge))?;
    for line in outcome.format_for_cli() {
        println!("{line}");
    }
    Ok(())
}

/// Interactive prompt asking the user which forge to use for this repo.
/// Called when `resolve_backend` can't decide automatically (local-only
/// repo or unrecognized remote host).
fn prompt_user_for_backend(
    reason: &gurgeh_cli::remote::AmbiguousReason,
) -> Result<gurgeh_cli::remote::RemoteBackend, Box<dyn std::error::Error>> {
    use gurgeh_cli::remote::{AmbiguousReason, RemoteBackend};
    use std::io::{BufRead, Write};

    match reason {
        AmbiguousReason::NoRemote => {
            eprintln!("This repo has no `origin` remote, so Gurgeh can't auto-detect");
            eprintln!("the forge backend. Which forge would you like Gurgeh to target?");
        }
        AmbiguousReason::UnrecognizedRemote { url } => {
            eprintln!("Gurgeh didn't recognize the `origin` remote `{url}` as GitHub or GitLab.");
            eprintln!("Which forge would you like Gurgeh to target?");
        }
    }

    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        eprint!("Type `github` or `gitlab`: ");
        std::io::stderr().flush().ok();
        let Some(Ok(line)) = lines.next() else {
            return Err("aborted: could not read from stdin".into());
        };
        match line.trim().to_ascii_lowercase().as_str() {
            "github" | "gh" => return Ok(RemoteBackend::GitHub),
            "gitlab" | "gl" => return Ok(RemoteBackend::GitLab),
            other => eprintln!("Unrecognized choice `{other}`. Type `github` or `gitlab`."),
        }
    }
}

fn open_browser(url: &str) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn()?;
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open").arg(url).spawn()?;
    }
    Ok(())
}

// ─── Formatting helpers ─────────────────────────────────────

// passed+failed is bounded by the counts from the store.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "outcome counts bounded by real store sizes"
)]
fn format_outcome(outcome: &str, passed: i64, failed: i64) -> String {
    match outcome {
        "all_passed" => "all passed".to_string(),
        "all_failed" => "all failed".to_string(),
        "partial_failure" => format!("{}/{} failed", failed, passed + failed),
        _ => outcome.to_string(),
    }
}

fn format_run_outcome(outcome: &gurgeh_schema::RunOutcome) -> String {
    match outcome {
        gurgeh_schema::RunOutcome::AllPassed => "All Passed".to_string(),
        gurgeh_schema::RunOutcome::AllFailed => "All Failed".to_string(),
        gurgeh_schema::RunOutcome::PartialFailure { passed, failed } => {
            format!("Partial Failure ({passed} passed, {failed} failed)")
        }
        gurgeh_schema::RunOutcome::Unknown => "Unknown".to_string(),
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional assertion idiom"
)]
mod tests {
    use super::*;

    // ── multi-repo diff rendering (ITW-63) ──────────────────────────

    fn hunk(path: &str) -> gurgeh_schema::DiffHunk {
        gurgeh_schema::DiffHunk {
            path: path.to_string(),
            diff: format!("diff --git a/{path} b/{path}\n+x\n"),
            source: gurgeh_schema::DiffSource::Jj,
        }
    }

    #[test]
    fn render_diff_groups_single_root_has_no_section_chrome() {
        let groups = vec![("/ws/repo-a".to_string(), vec![hunk("src/lib.rs")])];
        let out = render_diff_groups(&groups);
        assert!(
            out.contains("--- src/lib.rs"),
            "legacy per-hunk header kept"
        );
        assert!(
            !out.contains("repo-a"),
            "single-root prompts render exactly as today: {out}"
        );
    }

    #[test]
    fn render_diff_groups_multi_root_sections_by_repo_name() {
        let groups = vec![
            ("/ws/repo-a".to_string(), vec![hunk("src/lib.rs")]),
            ("/ws/repo-b".to_string(), vec![hunk("README.md")]),
        ];
        let out = render_diff_groups(&groups);
        let a_pos = out.find("═ repo-a ═").expect("repo-a section header");
        let b_pos = out.find("═ repo-b ═").expect("repo-b section header");
        assert!(a_pos < b_pos, "sections in sorted root order");
        assert!(out.find("--- src/lib.rs").unwrap() > a_pos);
        assert!(out.find("--- README.md").unwrap() > b_pos);
        assert!(
            !out.contains("/ws/repo-a"),
            "repo shown by name, not full path noise: {out}"
        );
    }

    #[test]
    fn format_repos_line_only_appears_for_multi_repo_prompts() {
        assert_eq!(format_repos_line(&[]), None);
        assert_eq!(format_repos_line(&["/ws/solo".to_string()]), None);
        assert_eq!(
            format_repos_line(&["/ws/repo-a".to_string(), "/ws/repo-b".to_string()]),
            Some("Repos: repo-a, repo-b".to_string())
        );
    }

    /// Decision #21: one broken project must not abort the others.
    #[cfg(unix)]
    #[test]
    fn ingest_projects_continues_past_failing_project() {
        use std::os::unix::fs::PermissionsExt;

        let store_dir = tempfile::tempdir().unwrap();
        let store = gurgeh_storage::LocalStore::open_with_memory_index(store_dir.path()).unwrap();
        let events = tempfile::tempdir().unwrap();

        // An unreadable project dir: listing its transcripts fails hard.
        let bad_dir = tempfile::tempdir().unwrap();
        let mut perms = std::fs::metadata(bad_dir.path()).unwrap().permissions();
        perms.set_mode(0o000);
        std::fs::set_permissions(bad_dir.path(), perms).unwrap();

        let good_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            good_dir.path().join("good-1.jsonl"),
            concat!(
                r#"{"type":"user","sessionId":"good-1","cwd":"/proj/good","timestamp":"2026-03-17T10:00:00.000Z","uuid":"good-1-u1","parentUuid":null,"message":{"role":"user","content":"hi"}}"#,
                "\n",
                r#"{"type":"assistant","sessionId":"good-1","cwd":"/proj/good","timestamp":"2026-03-17T10:00:30.000Z","uuid":"good-1-a1","parentUuid":"good-1-u1","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#,
                "\n",
            ),
        )
        .unwrap();

        // Failing project FIRST, to prove the loop keeps going.
        let projects = vec![
            ("/proj/bad".to_string(), bad_dir.path().to_path_buf()),
            ("/proj/good".to_string(), good_dir.path().to_path_buf()),
        ];

        let pass = ingest_projects(
            &store,
            &projects,
            events.path(),
            false,
            ingest::IngestOptions::default(),
        );

        // Restore permissions so TempDir can clean up.
        let mut perms = std::fs::metadata(bad_dir.path()).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(bad_dir.path(), perms).unwrap();

        assert_eq!(pass.sessions, 1, "good project still ingested");
        assert_eq!(pass.failures.len(), 1, "bad project recorded as failure");
        assert!(
            pass.failures[0].0.contains("/proj/bad"),
            "failure names the project: {:?}",
            pass.failures
        );
    }

    /// Prefix resolution is prompt-first and refuses ambiguity rather than
    /// guessing (Decision #19).
    #[test]
    fn match_id_prefix_finds_unique_and_flags_ambiguous() {
        let a = Uuid::parse_str("aaaa1111-0000-4000-8000-000000000001").unwrap();
        let b = Uuid::parse_str("aaaa2222-0000-4000-8000-000000000002").unwrap();
        let c = Uuid::parse_str("bbbb3333-0000-4000-8000-000000000003").unwrap();
        let candidates = vec![(a, IdKind::Prompt), (b, IdKind::Run), (c, IdKind::Session)];

        // Unique prefix → exactly one match.
        let hits = match_id_prefix(&candidates, "bbbb");
        assert_eq!(hits, vec![(c, IdKind::Session)]);

        // Shared prefix → both surface, caller must refuse to guess.
        assert_eq!(match_id_prefix(&candidates, "aaaa").len(), 2);

        // Longer prefix disambiguates.
        assert_eq!(match_id_prefix(&candidates, "aaaa1").len(), 1);

        // Case-insensitive.
        assert_eq!(match_id_prefix(&candidates, "BBBB").len(), 1);
    }

    /// Decision #20: a busy port is a named problem with a fix, not a bare
    /// bind error after the browser already opened.
    #[test]
    fn probe_port_names_the_fix_when_busy() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let err = probe_port(port, "serve").expect_err("busy port must error");
        let msg = err.to_string();
        assert!(msg.contains("already in use"), "names the problem: {msg}");
        assert!(
            msg.contains(&format!("gurgeh serve --port {}", port.saturating_add(1))),
            "offers a concrete fix: {msg}"
        );
    }

    #[test]
    fn probe_port_passes_on_a_free_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert!(probe_port(port, "serve").is_ok());
    }

    // ── SQ4 policy-boundary notice (audit §4.2 item 2) ───────────────

    #[test]
    fn policy_boundary_notice_is_silent_when_nothing_was_skipped() {
        assert_eq!(policy_boundary_notice(0), None);
    }

    #[test]
    fn policy_boundary_notice_names_the_count_and_the_remedy() {
        let notice = policy_boundary_notice(3).expect("skip > 0 must produce a notice");
        assert!(notice.contains("3 session(s) skipped"), "got: {notice}");
        assert!(
            notice.contains("gurgeh ingest --policy-bump"),
            "must offer the remedy: {notice}"
        );
    }

    // ── Timestamp-fallback guard notice (audit §5.3 / itw18-h5) ──────

    #[test]
    fn jj_attribution_notice_is_silent_when_nothing_was_skipped() {
        assert_eq!(jj_attribution_notice(0), None);
    }

    #[test]
    fn jj_attribution_notice_names_the_count_and_what_was_lost() {
        let notice = jj_attribution_notice(2).expect("skip > 0 must produce a notice");
        assert!(
            notice.contains("2 session(s) skipped jj attribution"),
            "got: {notice}"
        );
        assert!(
            notice.contains("timestamps were unreadable"),
            "must name the cause: {notice}"
        );
        assert!(
            notice.contains("unexplained changes"),
            "must name what the user loses: {notice}"
        );
    }
}
