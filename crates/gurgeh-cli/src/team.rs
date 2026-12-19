use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use gurgeh_feed::carrier::Carrier;
use gurgeh_feed::entry::{kind, next_entry, SignedEntry};
use gurgeh_feed::invite::{invite_id, new_invite_code, safety_code, Invite, SignedJoinRequest};
use gurgeh_feed::keys::DeviceKeys;
use gurgeh_feed::member::{MemberOp, Policy, Role};
use gurgeh_feed::roster::Roster;
use gurgeh_feed::seal::{open, seal};
use gurgeh_storage::team_store::TeamStore;
use gurgeh_storage::StorageLayout;
use serde::{Deserialize, Serialize};

use crate::keystore::KeyStore;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub struct TeamCtx {
    pub layout: StorageLayout,
    pub keystore: Box<dyn KeyStore>,
}

impl std::fmt::Debug for TeamCtx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TeamCtx")
            .field("layout", &self.layout)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TeamConfig {
    pub team_id: String,
    pub team_name: String,
    pub member_name: String,
    pub device_id: String,
    pub carrier_root: PathBuf,
}

/// Create a team using a fresh device identity and a sealed genesis entry.
pub fn init(
    ctx: &TeamCtx,
    team_name: &str,
    member_name: &str,
    carrier_root: &Path,
) -> Result<TeamConfig> {
    if team_name.trim().is_empty() || member_name.trim().is_empty() {
        return Err("team and member names must not be empty".into());
    }
    std::fs::create_dir_all(carrier_root)?;
    let carrier_root = std::fs::canonicalize(carrier_root)?;
    let keys = DeviceKeys::generate()?;
    let op = MemberOp::Genesis {
        team_name: team_name.to_owned(),
        member: member_name.to_owned(),
        device: keys.public(),
        policy: Policy::default(),
    };
    let entry = next_entry(
        None,
        "",
        &keys.public().device_id,
        BTreeMap::new(),
        kind::MEMBER,
        serde_json::to_value(op)?,
    )?;
    let signed = SignedEntry::sign(entry, &keys)?;
    let roster = Roster::from_genesis(&signed)?;
    let cfg = TeamConfig {
        team_id: roster.team_id.clone(),
        team_name: team_name.to_owned(),
        member_name: member_name.to_owned(),
        device_id: keys.public().device_id,
        carrier_root,
    };
    let team_dir = cfg
        .team_id
        .strip_prefix("sha256:")
        .ok_or("invalid team id")?;
    let store = TeamStore::new(ctx.layout.clone(), team_dir)?;
    let ciphertext = seal(&serde_json::to_vec(&signed)?, &roster.recipients()?)?;
    ctx.keystore.save(&cfg.team_id, &keys)?;
    store.save_outbox("genesis.age", &ciphertext)?;
    store.save_own(0, &serde_json::to_value(&signed)?)?;
    let carrier = Carrier::new(&cfg.carrier_root, &cfg.team_id)?;
    carrier.write_entry(&cfg.device_id, 0, &signed.entry_hash, &ciphertext)?;
    let config_path = ctx.layout.team_config_path(team_dir);
    let parent = config_path.parent().ok_or("invalid config path")?;
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&serde_json::to_vec(&cfg)?)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(config_path)?;
    Ok(cfg)
}

pub(crate) fn team_dir(team_id: &str) -> Result<&str> {
    let digest = team_id.strip_prefix("sha256:").ok_or("invalid team id")?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err("invalid team id".into());
    }
    Ok(digest)
}

pub fn load_config(ctx: &TeamCtx, team_id: &str) -> Result<TeamConfig> {
    let cfg: TeamConfig = serde_json::from_slice(&std::fs::read(
        ctx.layout.team_config_path(team_dir(team_id)?),
    )?)?;
    if cfg.team_id != team_id {
        return Err("team config does not match team id".into());
    }
    Ok(cfg)
}

pub(crate) fn verified_history(
    ctx: &TeamCtx,
    cfg: &TeamConfig,
) -> Result<gurgeh_feed::import::ImportOutcome> {
    let store = TeamStore::new(ctx.layout.clone(), team_dir(&cfg.team_id)?)?;
    let mut entries = store
        .all_own()?
        .into_iter()
        .chain(store.all_peers()?)
        .map(serde_json::from_value::<SignedEntry>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let quarantine = ctx.layout.team_quarantine_dir(team_dir(&cfg.team_id)?);
    if let Ok(files) = std::fs::read_dir(quarantine) {
        for file in files {
            let path = file?.path();
            if !path.to_string_lossy().ends_with(".reason.txt") {
                continue;
            }
            let reason = std::fs::read_to_string(&path)?;
            if !reason.contains("equivocation") {
                continue;
            }
            let entry_path = PathBuf::from(path.to_string_lossy().trim_end_matches(".reason.txt"));
            let Ok(bytes) = std::fs::read(entry_path) else {
                continue;
            };
            let Ok(entry) = serde_json::from_slice::<SignedEntry>(&bytes) else {
                continue;
            };
            if entry.entry.device_id == cfg.device_id {
                entries.push(entry);
            }
        }
    }
    let outcome = gurgeh_feed::import::import(&cfg.team_id, entries);
    if outcome.quarantined.iter().any(|(entry, reason)| {
        entry.entry.device_id == cfg.device_id && reason.contains("equivocation")
    }) {
        return Err("verified fork in this device's feed requires investigation".into());
    }
    if !outcome.pending.is_empty() || !outcome.quarantined.is_empty() || outcome.roster.is_none() {
        return Err("team history is incomplete or invalid; synchronize before writing".into());
    }
    Ok(outcome)
}

fn own_roster(ctx: &TeamCtx, cfg: &TeamConfig) -> Result<Roster> {
    verified_history(ctx, cfg)?
        .roster
        .ok_or_else(|| "missing genesis".into())
}

/// Show the verified roster and feed heads currently stored on this device.
pub fn status(ctx: &TeamCtx, team_id: &str) -> Result<Vec<String>> {
    let cfg = load_config(ctx, team_id)?;
    let store = TeamStore::new(ctx.layout.clone(), team_dir(team_id)?)?;
    let mut lines = vec![format!("quarantined files: {}", store.quarantine_count()?)];
    let history = match verified_history(ctx, &cfg) {
        Ok(history) => history,
        Err(error) => {
            lines.push(format!("team history unavailable: {error}"));
            return Ok(lines);
        }
    };
    let roster = history.roster.ok_or("missing genesis")?;
    for (name, member) in roster.members() {
        lines.push(format!(
            "{}  {:?}  {} device(s)",
            name,
            member.role,
            member.devices.len()
        ));
    }
    if roster.admin_devices().len() == 1 {
        lines.push("warning: add a second admin before relying on this team".into());
    }
    let mut heads = BTreeMap::new();
    for ((device, seq), entry) in history.accepted {
        heads.insert(device, (seq, entry.entry_hash));
    }
    for (device, (seq, hash)) in heads {
        lines.push(format!("{device}  {seq}  {hash}"));
    }
    Ok(lines)
}

/// Issue a single-use invitation; the private invitation record stays local.
pub fn invite(
    ctx: &TeamCtx,
    team_id: &str,
    name: &str,
    role: Role,
    expires_at: chrono::DateTime<chrono::Utc>,
    syncthing_device_id: Option<String>,
) -> Result<String> {
    if name.trim().is_empty() || expires_at <= chrono::Utc::now() {
        return Err("name and future expiry are required".into());
    }
    let cfg = load_config(ctx, team_id)?;
    let roster = own_roster(ctx, &cfg)?;
    if roster.role_of_device(&cfg.device_id) != Some(Role::Admin) {
        return Err("only an admin can invite".into());
    }
    if roster.members().any(|(member, _)| member == name) {
        return Err("member already exists".into());
    }
    let code = new_invite_code()?;
    let mut admins = roster.admin_devices();
    admins.sort_by_key(|device| device.device_id != cfg.device_id);
    let inv = Invite {
        v: 1,
        team_id: team_id.to_owned(),
        team_name: cfg.team_name,
        admins,
        carrier_hint: None,
        syncthing_device_id,
        code,
        name: name.to_owned(),
        role,
        expires_at,
    };
    let dir = ctx.layout.team_dir(team_dir(team_id)?).join("invites");
    std::fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(&serde_json::to_vec(&inv)?)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(dir.join(invite_id(&inv.code).replace(':', "-")))?;
    Ok(inv.encode()?)
}

/// Invitations that can still be used: unexpired, issued within `window`, and
/// not yet turned into a roster member.
pub fn open_invites(ctx: &TeamCtx, team_id: &str, window: chrono::Duration) -> Result<usize> {
    let cfg = load_config(ctx, team_id)?;
    let roster = own_roster(ctx, &cfg)?;
    let dir = ctx.layout.team_dir(team_dir(team_id)?).join("invites");
    let files = match std::fs::read_dir(&dir) {
        Ok(files) => files,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    let now = chrono::Utc::now();
    let mut open = 0usize;
    for file in files {
        let file = file?;
        let Ok(invite) = serde_json::from_slice::<Invite>(&std::fs::read(file.path())?) else {
            continue;
        };
        let issued: chrono::DateTime<chrono::Utc> = file.metadata()?.modified()?.into();
        let fresh = issued
            .checked_add_signed(window)
            .is_some_and(|end| now < end);
        let joined = roster.members().any(|(name, _)| *name == invite.name);
        if fresh && invite.expires_at > now && !joined {
            open = open.saturating_add(1);
        }
    }
    Ok(open)
}

/// Open invitations across every team this computer hosts: Syncthing's
/// pending devices belong to the computer, not to one team.
pub fn open_invites_anywhere(ctx: &TeamCtx, window: chrono::Duration) -> usize {
    let Ok(teams) = std::fs::read_dir(ctx.layout.teams_dir()) else {
        return 0;
    };
    teams
        .flatten()
        .filter_map(|dir| {
            let id = format!("sha256:{}", dir.file_name().to_string_lossy());
            open_invites(ctx, &id, window).ok()
        })
        .fold(0, usize::saturating_add)
}

fn paired_file(ctx: &TeamCtx) -> std::path::PathBuf {
    ctx.layout.root().join("syncthing-paired.json")
}

/// Syncthing devices this computer added for a join and has not yet admitted.
pub fn paired_syncthing(ctx: &TeamCtx) -> Result<std::collections::BTreeSet<String>> {
    match std::fs::read(paired_file(ctx)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(std::collections::BTreeSet::default())
        }
        Err(e) => Err(e.into()),
    }
}

/// Hold the exclusive lock over the pairing record until the file drops;
/// every read-modify-write of it must happen under this lock, because the
/// readers of every team on the computer share it.
pub fn lock_paired_syncthing(ctx: &TeamCtx) -> Result<std::fs::File> {
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(ctx.layout.root().join("syncthing-paired.lock"))?;
    file.lock()?;
    Ok(file)
}

/// Replace the pairing record; unchanged records are not rewritten.
///
/// # Errors
/// The storage root cannot be written.
pub fn set_paired_syncthing(
    ctx: &TeamCtx,
    peers: &std::collections::BTreeSet<String>,
) -> Result<()> {
    if &paired_syncthing(ctx)? == peers {
        return Ok(());
    }
    let path = paired_file(ctx);
    let dir = path.parent().ok_or("the storage root has no folder")?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec(peers)?)?;
    file.persist(path)?;
    Ok(())
}

/// Write a signed, sealed request without granting access to team history.
pub fn join(
    ctx: &TeamCtx,
    token: &str,
    carrier_root: &Path,
    syncthing_device_id: Option<String>,
) -> Result<String> {
    let invite = Invite::decode(token)?;
    if invite.expires_at <= chrono::Utc::now() {
        return Err("invite has expired".into());
    }
    let admin = invite.admins.first().ok_or("invite has no admin")?;
    admin.check_id()?;
    let keys = DeviceKeys::generate()?;
    let request = SignedJoinRequest::create(&invite, &invite.name, &keys, syncthing_device_id)?;
    let recipients = invite
        .admins
        .iter()
        .map(|d| {
            d.check_id()?;
            d.recipient()
        })
        .collect::<gurgeh_feed::Result<Vec<_>>>()?;
    let ciphertext = seal(&serde_json::to_vec(&request)?, &recipients)?;
    std::fs::create_dir_all(carrier_root)?;
    let carrier_root = std::fs::canonicalize(carrier_root)?;
    let cfg = TeamConfig {
        team_id: invite.team_id.clone(),
        team_name: invite.team_name,
        member_name: invite.name,
        device_id: keys.public().device_id,
        carrier_root,
    };
    let team = team_dir(&cfg.team_id)?;
    let store = TeamStore::new(ctx.layout.clone(), team)?;
    let dir = ctx.layout.team_dir(team);
    std::fs::create_dir_all(&dir)?;
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("writer.lock"))?;
    lock.lock()?;
    if ctx.layout.team_config_path(team).exists() {
        return Err("this device already has a configuration for the team".into());
    }
    ctx.keystore.save(&cfg.team_id, &keys)?;
    store.save_outbox("join.age", &ciphertext)?;
    let path = ctx.layout.team_config_path(team);
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("invalid config path")?)?;
    file.write_all(&serde_json::to_vec(&cfg)?)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    if let Err(error) = crate::share::recover_outbox(ctx, &cfg) {
        eprintln!("join request not delivered; sync will retry: {error}");
    }
    Ok(safety_code(&cfg.team_id, admin, &keys.public()))
}

#[derive(Debug)]
pub struct JoinRequestInfo {
    pub device_id: String,
    pub name: String,
    pub safety_code: String,
    pub syncthing_device_id: Option<String>,
}

fn read_request(
    ctx: &TeamCtx,
    cfg: &TeamConfig,
    device_id: &str,
) -> Result<(SignedJoinRequest, Invite)> {
    if !device_id.starts_with("ed25519:")
        || !device_id.strip_prefix("ed25519:").is_some_and(|s| {
            s.len() == 26
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
        })
    {
        return Err("invalid device id".into());
    }
    let keys = ctx
        .keystore
        .load(&cfg.team_id)?
        .ok_or("device keys not found")?;
    let carrier = Carrier::new(&cfg.carrier_root, &cfg.team_id)?;
    let path = carrier
        .join_root()
        .join("requests")
        .join(format!("join-{}.age", device_id.replace(':', "-")));
    let req: SignedJoinRequest =
        serde_json::from_slice(&open(&std::fs::read(path)?, keys.age_identity())?)?;
    req.verify()?;
    if req.request.device.device_id != device_id || req.request.team_id != cfg.team_id {
        return Err("join request identity or team mismatch".into());
    }
    let id = &req.request.invite_id;
    let suffix = id.strip_prefix("sha256:").ok_or("invalid invite id")?;
    if suffix.len() != 12
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err("invalid invite id".into());
    }
    let path = ctx
        .layout
        .team_dir(team_dir(&cfg.team_id)?)
        .join("invites")
        .join(id.replace(':', "-"));
    let inv: Invite = serde_json::from_slice(&std::fs::read(path)?)?;
    if inv.team_id != cfg.team_id
        || inv.name != req.request.name
        || inv.expires_at <= chrono::Utc::now()
        || invite_id(&inv.code) != *id
        || !req.request.proves(&inv.code)?
    {
        return Err("invite invalid, expired or mismatched".into());
    }
    Ok((req, inv))
}

/// List valid, decryptable join requests, including their comparison codes.
pub fn requests(ctx: &TeamCtx, team_id: &str) -> Result<Vec<JoinRequestInfo>> {
    let cfg = load_config(ctx, team_id)?;
    let roster = own_roster(ctx, &cfg)?;
    if roster.role_of_device(&cfg.device_id) != Some(Role::Admin) {
        return Err("only an admin can read requests".into());
    }
    let keys = ctx.keystore.load(team_id)?.ok_or("device keys not found")?;
    let carrier = Carrier::new(&cfg.carrier_root, team_id)?;
    let dir = carrier.join_root().join("requests");
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut result = Vec::new();
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let Some(id) = name
            .strip_prefix("join-ed25519-")
            .and_then(|n| n.strip_suffix(".age"))
        else {
            continue;
        };
        let device = format!("ed25519:{id}");
        if let Ok((request, _)) = read_request(ctx, &cfg, &device) {
            if roster.device(&device).is_none() {
                result.push(JoinRequestInfo {
                    device_id: device,
                    name: request.request.name,
                    safety_code: safety_code(team_id, &keys.public(), &request.request.device),
                    syncthing_device_id: request.request.syncthing_device_id,
                });
            }
        }
    }
    result.sort_by(|a, b| a.device_id.cmp(&b.device_id));
    Ok(result)
}

/// Admit an invited device after the participants compare the safety code.
pub fn accept(ctx: &TeamCtx, team_id: &str, device_id: &str) -> Result<()> {
    let cfg = load_config(ctx, team_id)?;
    let lock_path = ctx.layout.team_dir(team_dir(team_id)?).join("writer.lock");
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.lock()?;
    crate::share::recover_outbox(ctx, &cfg)?;
    let history = verified_history(ctx, &cfg)?;
    let store = TeamStore::new(ctx.layout.clone(), team_dir(team_id)?)?;
    let previous: SignedEntry =
        serde_json::from_value(store.last_own()?.ok_or("missing own feed")?)?;
    let verified_own = history
        .accepted
        .iter()
        .rfind(|((device, _), _)| device == &cfg.device_id)
        .map(|(_, entry)| entry);
    if verified_own != Some(&previous) {
        return Err(
            "local feed differs from verified device head; synchronize and recover before writing"
                .into(),
        );
    }
    let mut roster = history.roster.ok_or("missing roster")?;
    if roster.role_of_device(&cfg.device_id) != Some(Role::Admin) {
        return Err("only an admin can accept".into());
    }
    let keys = ctx.keystore.load(team_id)?.ok_or("device keys not found")?;
    let next_seq = previous
        .entry
        .seq
        .checked_add(1)
        .ok_or("sequence overflow")?;
    crate::share::ensure_carrier_has_no_future_own_entry(&cfg, &keys, next_seq)?;
    let (req, inv) = read_request(ctx, &cfg, device_id)?;
    let op = MemberOp::Add {
        member: inv.name,
        device: req.request.device.clone(),
        role: inv.role,
        invite_id: Some(req.request.invite_id),
    };
    let entry = next_entry(
        Some(&previous),
        team_id,
        &cfg.device_id,
        BTreeMap::new(),
        kind::MEMBER,
        serde_json::to_value(op)?,
    )?;
    let signed = SignedEntry::sign(entry, &keys)?;
    roster.apply(&signed)?;
    let ciphertext = seal(&serde_json::to_vec(&signed)?, &roster.recipients()?)?;
    let history: Vec<_> = store
        .all_own()?
        .into_iter()
        .chain(store.all_peers()?)
        .collect();
    let welcome = seal(
        &serde_json::to_vec(&history)?,
        &[req.request.device.recipient()?],
    )?;
    let carrier = Carrier::new(&cfg.carrier_root, team_id)?;
    store.save_outbox(&format!("{:020}.age", signed.entry.seq), &ciphertext)?;
    store.save_outbox(
        &format!("welcome-{}.age", device_id.replace(':', "-")),
        &welcome,
    )?;
    store.save_own(signed.entry.seq, &serde_json::to_value(&signed)?)?;
    for result in [
        carrier.write_entry(
            &cfg.device_id,
            signed.entry.seq,
            &signed.entry_hash,
            &ciphertext,
        ),
        carrier.write_bundle(
            &format!("welcome-{}.age", device_id.replace(':', "-")),
            &welcome,
        ),
    ] {
        match result {
            Ok(_) => {}
            Err(gurgeh_feed::FeedError::AlreadyExists(path)) => {
                eprintln!("carrier file differs from outbox: {}", path.display());
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keystore::FileKeyStore;
    use gurgeh_feed::seal::open;

    #[test]
    fn approved_join_returns_safety_code_when_delivery_must_retry() {
        let home = tempfile::tempdir().unwrap();
        let context = |name: &str| TeamCtx {
            layout: StorageLayout::new(home.path().join(name).join("local")),
            keystore: Box::new(FileKeyStore::new(home.path().join(name).join("keys"))),
        };
        let admin = context("admin");
        let joiner = context("joiner");
        let cfg = init(
            &admin,
            "payments",
            "ana",
            &home.path().join("admin-carrier"),
        )
        .unwrap();
        let token = invite(
            &admin,
            &cfg.team_id,
            "ben",
            Role::Voting,
            chrono::Utc::now() + chrono::Duration::days(7),
            None,
        )
        .unwrap();
        let root = home.path().join("join-carrier");
        let carrier = Carrier::new(&root, &cfg.team_id).unwrap();
        std::fs::create_dir_all(carrier.root()).unwrap();
        let blocked = carrier.join_root().join("requests");
        std::fs::create_dir_all(carrier.join_root()).unwrap();
        std::fs::write(&blocked, b"not a directory").unwrap();
        let code = join(&joiner, &token, &root, None).unwrap();
        assert_eq!(code.len(), 14);
        assert!(load_config(&joiner, &cfg.team_id).is_ok());
        std::fs::remove_file(blocked).unwrap();
        crate::share::sync(&joiner, &cfg.team_id).unwrap();
        let joiner_cfg = load_config(&joiner, &cfg.team_id).unwrap();
        assert!(carrier
            .join_root()
            .join("requests")
            .join(format!(
                "join-{}.age",
                joiner_cfg.device_id.replace(':', "-")
            ))
            .is_file());
    }

    #[test]
    fn approved_invite_creates_an_admin_only_signed_join_request() {
        let home = tempfile::tempdir().unwrap();
        let context = |name: &str| TeamCtx {
            layout: StorageLayout::new(home.path().join(name).join("local")),
            keystore: Box::new(FileKeyStore::new(home.path().join(name).join("keys"))),
        };
        let ana = context("ana");
        let ben = context("ben");
        let carrier_path = home.path().join("carrier");
        let cfg = init(&ana, "payments", "ana", &carrier_path).unwrap();
        let token = invite(
            &ana,
            &cfg.team_id,
            "ben",
            Role::Voting,
            chrono::Utc::now() + chrono::Duration::days(7),
            None,
        )
        .unwrap();
        let code = join(&ben, &token, &carrier_path, None).unwrap();
        let ben_cfg = load_config(&ben, &cfg.team_id).unwrap();
        let carrier = Carrier::new(&carrier_path, &cfg.team_id).unwrap();
        let path = carrier
            .join_root()
            .join("requests")
            .join(format!("join-{}.age", ben_cfg.device_id.replace(':', "-")));
        let ciphertext = std::fs::read(path).unwrap();
        let ana_keys = ana.keystore.load(&cfg.team_id).unwrap().unwrap();
        let ben_keys = ben.keystore.load(&cfg.team_id).unwrap().unwrap();
        assert!(join(&ben, &token, &carrier_path, None).is_err());
        assert_eq!(
            ben.keystore.load(&cfg.team_id).unwrap().unwrap().public(),
            ben_keys.public()
        );
        assert!(open(&ciphertext, ben_keys.age_identity()).is_err());
        let request: SignedJoinRequest =
            serde_json::from_slice(&open(&ciphertext, ana_keys.age_identity()).unwrap()).unwrap();
        request.verify().unwrap();
        assert!(request
            .request
            .proves(&Invite::decode(&token).unwrap().code)
            .unwrap());
        assert_eq!(
            code,
            safety_code(&cfg.team_id, &ana_keys.public(), &ben_keys.public())
        );
        let pending = requests(&ana, &cfg.team_id).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending.first().unwrap().safety_code, code);
        accept(&ana, &cfg.team_id, &ben_cfg.device_id).unwrap();
        assert!(accept(&ana, &cfg.team_id, &ben_cfg.device_id).is_err());
        assert!(requests(&ana, &cfg.team_id).unwrap().is_empty());
        let welcome_path = carrier.root().join("bundles").join(format!(
            "welcome-{}.age",
            ben_cfg.device_id.replace(':', "-")
        ));
        let welcome = open(
            &std::fs::read(welcome_path).unwrap(),
            ben_keys.age_identity(),
        )
        .unwrap();
        let history: Vec<SignedEntry> = serde_json::from_slice(&welcome).unwrap();
        assert_eq!(
            Roster::from_genesis(history.first().unwrap())
                .unwrap()
                .team_id,
            cfg.team_id
        );
    }

    #[test]
    fn approved_team_init_writes_a_sealed_signed_genesis() {
        let home = tempfile::tempdir().unwrap();
        let ctx = TeamCtx {
            layout: StorageLayout::new(home.path().join("local")),
            keystore: Box::new(FileKeyStore::new(home.path().join("keys"))),
        };
        let cfg = init(&ctx, "payments", "ana", &home.path().join("carrier")).unwrap();
        let status = status(&ctx, &cfg.team_id).unwrap();
        assert!(status
            .iter()
            .any(|line| line.contains("ana") && line.contains("Admin")));
        assert!(status.iter().any(|line| line.contains("second admin")));
        let store = TeamStore::new(
            ctx.layout.clone(),
            cfg.team_id.strip_prefix("sha256:").unwrap(),
        )
        .unwrap();
        let signed: SignedEntry =
            serde_json::from_value(store.last_own().unwrap().unwrap()).unwrap();
        assert_eq!(Roster::from_genesis(&signed).unwrap().team_id, cfg.team_id);
        let carrier = Carrier::new(&cfg.carrier_root, &cfg.team_id).unwrap();
        let name = format!(
            "{:012}-{}.age",
            0,
            signed
                .entry_hash
                .strip_prefix("sha256:")
                .unwrap()
                .get(..8)
                .unwrap()
        );
        let bytes = std::fs::read(
            carrier
                .root()
                .join("feeds")
                .join(cfg.device_id.replace(':', "-"))
                .join(name),
        )
        .unwrap();
        assert!(!bytes.windows(b"payments".len()).any(|w| w == b"payments"));
        let keys = ctx.keystore.load(&cfg.team_id).unwrap().unwrap();
        let opened: SignedEntry =
            serde_json::from_slice(&open(&bytes, keys.age_identity()).unwrap()).unwrap();
        assert_eq!(opened, signed);
    }
}
