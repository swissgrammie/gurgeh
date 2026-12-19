use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gurgeh_feed::canonical::sha256_prefixed;
use gurgeh_feed::carrier::Carrier;
use gurgeh_feed::entry::{kind, next_entry, Head, SignedEntry};
use gurgeh_feed::import::import;
use gurgeh_feed::seal::{open, seal};
use gurgeh_storage::index::{SqliteIndex, TeamIndexEntry};
use gurgeh_storage::team_store::TeamStore;

use crate::team::{load_config, team_dir, verified_history, TeamCtx};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
pub struct SyncReport {
    pub accepted: usize,
    pub pending: usize,
    pub quarantined: usize,
    pub not_for_us: usize,
}

fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut result = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file() && entry.path().extension().is_some_and(|ext| ext == "age")
        {
            result.push(entry.path());
        }
    }
    result.sort();
    Ok(result)
}

/// Import verified entries from a copied folder without trusting its contents.
pub fn sync(ctx: &TeamCtx, team_id: &str) -> Result<SyncReport> {
    let cfg = load_config(ctx, team_id)?;
    let lock_path = ctx.layout.team_dir(team_dir(team_id)?).join("writer.lock");
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.lock()?;
    recover_outbox(ctx, &cfg)?;
    let keys = ctx.keystore.load(team_id)?.ok_or("device keys not found")?;
    let store = TeamStore::new(ctx.layout.clone(), team_dir(team_id)?)?;
    let mut candidates = store
        .all_own()?
        .into_iter()
        .chain(store.all_peers()?)
        .map(serde_json::from_value::<SignedEntry>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let prior: BTreeSet<String> = candidates
        .iter()
        .map(|entry| entry.entry_hash.clone())
        .collect();
    let carrier = Carrier::new(&cfg.carrier_root, team_id)?;
    let paths = carrier_files(&carrier)?;
    let mut report = SyncReport::default();
    let mut seen = BTreeSet::new();
    for (path, bundle) in paths {
        if std::fs::metadata(&path)?.len() > 16 * 1024 * 1024 {
            let description = format!("oversized carrier file: {}", path.display());
            quarantine(
                &store,
                &sha256_prefixed(description.as_bytes()),
                description.as_bytes(),
                "carrier file exceeds 16 MiB",
                &mut report,
            )?;
            continue;
        }
        let bytes = std::fs::read(&path)?;
        let digest = sha256_prefixed(&bytes);
        if !seen.insert(digest.clone()) {
            continue;
        }
        match open(&bytes, keys.age_identity()) {
            Ok(plaintext) => {
                let parsed = if bundle {
                    serde_json::from_slice::<Vec<SignedEntry>>(&plaintext)
                } else {
                    serde_json::from_slice::<SignedEntry>(&plaintext).map(|entry| vec![entry])
                };
                match parsed {
                    Ok(entries) => candidates.extend(entries),
                    Err(error) => quarantine(
                        &store,
                        &digest,
                        &bytes,
                        &format!("invalid entry JSON: {error}"),
                        &mut report,
                    )?,
                }
            }
            Err(gurgeh_feed::FeedError::NotForUs) => {
                report.not_for_us = report.not_for_us.saturating_add(1);
            }
            Err(error) => quarantine(&store, &digest, &bytes, &error.to_string(), &mut report)?,
        }
    }
    let outcome = import(team_id, candidates);
    report.pending = outcome.pending.len();
    for (entry, reason) in &outcome.quarantined {
        let bytes = serde_json::to_vec(entry)?;
        quarantine(
            &store,
            &sha256_prefixed(&bytes),
            &bytes,
            reason,
            &mut report,
        )?;
    }
    restore_own_feed(&store, &cfg.device_id, &outcome)?;
    let index_entries: Vec<_> = outcome.accepted.values().map(index_entry).collect();
    for entry in outcome.accepted.values() {
        if entry.entry.device_id == cfg.device_id {
            save_verified_own_copy(&store, entry)?;
            continue;
        }
        if prior.contains(&entry.entry_hash) {
            continue;
        }
        store.save_peer(
            &entry.entry.device_id.replace(':', "-"),
            entry.entry.seq,
            &serde_json::to_value(entry)?,
        )?;
        report.accepted = report.accepted.saturating_add(1);
    }
    SqliteIndex::open(&ctx.layout.index_db_path())?
        .replace_team_entries(team_id, &index_entries)?;
    Ok(report)
}

fn save_verified_own_copy(store: &TeamStore, entry: &SignedEntry) -> Result<()> {
    match store.save_peer(
        &entry.entry.device_id.replace(':', "-"),
        entry.entry.seq,
        &serde_json::to_value(entry)?,
    ) {
        Ok(()) => Ok(()),
        Err(gurgeh_storage::StorageError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

fn restore_own_feed(
    store: &TeamStore,
    device_id: &str,
    outcome: &gurgeh_feed::import::ImportOutcome,
) -> Result<()> {
    let mut last = store
        .last_own()?
        .map(serde_json::from_value::<SignedEntry>)
        .transpose()?;
    for ((device, _), entry) in &outcome.accepted {
        if device != device_id
            || last
                .as_ref()
                .is_some_and(|head| head.entry.seq >= entry.entry.seq)
        {
            continue;
        }
        let continues = match &last {
            Some(head) => {
                head.entry.seq.checked_add(1) == Some(entry.entry.seq)
                    && entry.entry.prev_entry_hash.as_deref() == Some(head.entry_hash.as_str())
            }
            None => entry.entry.seq == 0 && entry.entry.prev_entry_hash.is_none(),
        };
        if !continues {
            break;
        }
        store.save_own(entry.entry.seq, &serde_json::to_value(entry)?)?;
        last = Some(entry.clone());
    }
    Ok(())
}

fn carrier_files(carrier: &Carrier) -> Result<Vec<(PathBuf, bool)>> {
    let feeds = carrier.root().join("feeds");
    let mut paths = Vec::new();
    match std::fs::read_dir(&feeds) {
        Ok(dirs) => {
            for dir in dirs {
                let dir = dir?;
                if dir.file_type()?.is_dir() {
                    paths.extend(files(&dir.path())?.into_iter().map(|p| (p, false)));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    for p in files(&carrier.root().join("bundles"))? {
        if p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("welcome-"))
        {
            paths.push((p, true));
        }
    }
    Ok(paths)
}

fn index_entry(signed: &SignedEntry) -> TeamIndexEntry {
    TeamIndexEntry {
        device_id: signed.entry.device_id.clone(),
        seq: signed.entry.seq,
        entry_hash: signed.entry_hash.clone(),
        kind: signed.entry.kind.clone(),
        body: signed.entry.body.clone(),
    }
}

/// Append one non-session team entry and seal it to the current roster.
pub fn append(
    ctx: &TeamCtx,
    team_id: &str,
    kind: &str,
    body: serde_json::Value,
) -> Result<SignedEntry> {
    if !matches!(
        kind,
        kind::BULLETIN | kind::LOGBOOK | kind::REVIEW | kind::PROMOTE | kind::INTENT
    ) {
        return Err(
            "only bulletin, logbook, review, promote and intent entries are supported".into(),
        );
    }
    let cfg = load_config(ctx, team_id)?;
    let lock_path = ctx.layout.team_dir(team_dir(team_id)?).join("writer.lock");
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.lock()?;
    recover_outbox(ctx, &cfg)?;
    let history = verified_history(ctx, &cfg)?;
    let roster = history.roster.ok_or("missing roster")?;
    if roster.device(&cfg.device_id).is_none() {
        return Err("device has not been admitted to the team".into());
    }
    let store = TeamStore::new(ctx.layout.clone(), team_dir(team_id)?)?;
    let last = store
        .last_own()?
        .map(serde_json::from_value::<SignedEntry>)
        .transpose()?;
    let verified_own = history
        .accepted
        .iter()
        .rfind(|((device, _), _)| device == &cfg.device_id)
        .map(|(_, entry)| entry);
    if verified_own != last.as_ref() {
        return Err(
            "local feed differs from verified device head; synchronize and recover before writing"
                .into(),
        );
    }
    let mut heads = std::collections::BTreeMap::new();
    for ((device, seq), entry) in &history.accepted {
        if device != &cfg.device_id {
            heads.insert(
                device.clone(),
                Head {
                    seq: *seq,
                    entry_hash: entry.entry_hash.clone(),
                },
            );
        }
    }
    let keys = ctx.keystore.load(team_id)?.ok_or("device keys not found")?;
    if keys.public().device_id != cfg.device_id {
        return Err("device keys do not match configuration".into());
    }
    let next_seq = last.as_ref().map_or(Ok(0), |entry| {
        entry.entry.seq.checked_add(1).ok_or("sequence overflow")
    })?;
    ensure_carrier_has_no_future_own_entry(&cfg, &keys, next_seq)?;
    let entry = next_entry(last.as_ref(), team_id, &cfg.device_id, heads, kind, body)?;
    let signed = SignedEntry::sign(entry, &keys)?;
    let ciphertext = seal(&serde_json::to_vec(&signed)?, &roster.recipients()?)?;
    store.save_outbox(&format!("entry-{:020}.age", signed.entry.seq), &ciphertext)?;
    store.save_own(signed.entry.seq, &serde_json::to_value(&signed)?)?;
    match Carrier::new(&cfg.carrier_root, team_id)?.write_entry(
        &cfg.device_id,
        signed.entry.seq,
        &signed.entry_hash,
        &ciphertext,
    ) {
        Ok(_) => {}
        Err(gurgeh_feed::FeedError::AlreadyExists(path)) => {
            eprintln!("carrier entry differs from outbox: {}", path.display());
        }
        Err(error) => return Err(error.into()),
    }
    Ok(signed)
}

pub(crate) fn ensure_carrier_has_no_future_own_entry(
    cfg: &crate::team::TeamConfig,
    keys: &gurgeh_feed::keys::DeviceKeys,
    next_seq: u64,
) -> Result<()> {
    let carrier = Carrier::new(&cfg.carrier_root, &cfg.team_id)?;
    let dir = carrier
        .root()
        .join("feeds")
        .join(cfg.device_id.replace(':', "-"));
    for path in files(&dir)? {
        let Some(seq) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.split_once('-'))
            .and_then(|(seq, _)| seq.parse::<u64>().ok())
        else {
            continue;
        };
        if seq < next_seq {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if metadata.len() > 16 * 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let Ok(plaintext) = open(&bytes, keys.age_identity()) else {
            continue;
        };
        let Ok(entry) = serde_json::from_slice::<SignedEntry>(&plaintext) else {
            continue;
        };
        if entry.entry.team_id == cfg.team_id
            && entry.entry.device_id == cfg.device_id
            && entry.entry.seq >= next_seq
            && entry.verify(&keys.public()).is_ok()
        {
            return Err("verified own carrier entry is ahead; synchronize before writing".into());
        }
    }
    Ok(())
}

pub(crate) fn recover_outbox(ctx: &TeamCtx, cfg: &crate::team::TeamConfig) -> Result<()> {
    let store = TeamStore::new(ctx.layout.clone(), team_dir(&cfg.team_id)?)?;
    let keys = ctx
        .keystore
        .load(&cfg.team_id)?
        .ok_or("device keys not found")?;
    let carrier = Carrier::new(&cfg.carrier_root, &cfg.team_id)?;
    let mut existing = store
        .all_own()?
        .into_iter()
        .map(serde_json::from_value::<SignedEntry>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for path in store.outbox_files()? {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid outbox filename")?;
        let bytes = std::fs::read(&path)?;
        if name == "join.age" || name.starts_with("welcome-") {
            let written = if name == "join.age" {
                let target = format!("join-{}.age", cfg.device_id.replace(':', "-"));
                carrier.write_join_request(&target, &bytes)
            } else {
                carrier.write_bundle(name, &bytes)
            };
            match written {
                Ok(_) => {}
                Err(gurgeh_feed::FeedError::AlreadyExists(path)) => {
                    eprintln!("carrier bundle differs from outbox: {}", path.display());
                }
                Err(error) => return Err(error.into()),
            }
            continue;
        }
        let entry: SignedEntry = serde_json::from_slice(&open(&bytes, keys.age_identity())?)?;
        entry.verify(&keys.public())?;
        if entry.entry.device_id != cfg.device_id
            || (entry.entry.team_id != cfg.team_id
                && !(entry.entry.seq == 0 && entry.entry_hash == cfg.team_id))
        {
            return Err("outbox entry does not belong to this device and team".into());
        }
        if let Ok(index) = existing.binary_search_by_key(&entry.entry.seq, |e| e.entry.seq) {
            if existing.get(index) != Some(&entry) {
                return Err("outbox conflicts with local feed".into());
            }
        } else {
            let previous = existing.last();
            match previous {
                Some(last)
                    if entry.entry.seq
                        == last.entry.seq.checked_add(1).ok_or("sequence overflow")?
                        && entry.entry.prev_entry_hash.as_deref()
                            == Some(last.entry_hash.as_str()) => {}
                None if entry.entry.seq == 0 && entry.entry.prev_entry_hash.is_none() => {}
                _ => return Err("outbox entry is not the next local feed entry".into()),
            }
            store.save_own(entry.entry.seq, &serde_json::to_value(&entry)?)?;
            existing.push(entry.clone());
        }
        match carrier.write_entry(&cfg.device_id, entry.entry.seq, &entry.entry_hash, &bytes) {
            Ok(_) => {}
            Err(gurgeh_feed::FeedError::AlreadyExists(path)) => {
                eprintln!("carrier entry differs from outbox: {}", path.display());
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn quarantine(
    store: &TeamStore,
    digest: &str,
    bytes: &[u8],
    reason: &str,
    report: &mut SyncReport,
) -> Result<()> {
    let name = digest.replace(':', "-");
    match store.quarantine(&format!("{name}.reason.txt"), reason.as_bytes()) {
        Ok(()) => {}
        Err(gurgeh_storage::StorageError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    match store.quarantine(&name, bytes) {
        Ok(()) => report.quarantined = report.quarantined.saturating_add(1),
        Err(gurgeh_storage::StorageError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keystore::FileKeyStore;
    use crate::team::{accept, init, invite, join};
    use gurgeh_feed::member::Role;
    use gurgeh_storage::StorageLayout;

    #[test]
    fn approved_single_writer_stops_on_its_own_signed_fork() {
        let home = tempfile::tempdir().unwrap();
        let ctx = TeamCtx {
            layout: StorageLayout::new(home.path().join("local")),
            keystore: Box::new(FileKeyStore::new(home.path().join("keys"))),
        };
        let cfg = init(&ctx, "payments", "ana", &home.path().join("carrier")).unwrap();
        let first = append(
            &ctx,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"first"}),
        )
        .unwrap();
        let mut fork = first.entry;
        fork.body = serde_json::json!({"title":"conflicting entry"});
        let keys = ctx.keystore.load(&cfg.team_id).unwrap().unwrap();
        let fork = SignedEntry::sign(fork, &keys).unwrap();
        let roster = verified_history(&ctx, &cfg).unwrap().roster.unwrap();
        let ciphertext = seal(
            &serde_json::to_vec(&fork).unwrap(),
            &roster.recipients().unwrap(),
        )
        .unwrap();
        Carrier::new(&cfg.carrier_root, &cfg.team_id)
            .unwrap()
            .write_entry(
                &cfg.device_id,
                fork.entry.seq,
                &fork.entry_hash,
                &ciphertext,
            )
            .unwrap();
        assert_eq!(sync(&ctx, &cfg.team_id).unwrap().quarantined, 2);
        let error = append(
            &ctx,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"blocked"}),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("verified fork"));
        let error = crate::team::accept(&ctx, &cfg.team_id, "ed25519:aaaaaaaaaaaaaaaaaaaaaaaaaa")
            .unwrap_err()
            .to_string();
        assert!(error.contains("verified fork"));
    }

    #[test]
    fn approved_single_writer_checks_carrier_before_any_sync() {
        let home = tempfile::tempdir().unwrap();
        let ctx = TeamCtx {
            layout: StorageLayout::new(home.path().join("local")),
            keystore: Box::new(FileKeyStore::new(home.path().join("keys"))),
        };
        let cfg = init(&ctx, "payments", "ana", &home.path().join("carrier")).unwrap();
        let carrier = Carrier::new(&cfg.carrier_root, &cfg.team_id).unwrap();
        let feed = carrier
            .root()
            .join("feeds")
            .join(cfg.device_id.replace(':', "-"));
        std::fs::write(feed.join("000000000001-planted.age"), b"not an entry").unwrap();
        let first = append(
            &ctx,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"first"}),
        )
        .unwrap();
        let team = team_dir(&cfg.team_id).unwrap();
        std::fs::remove_file(
            ctx.layout
                .team_feed_dir(team)
                .join(format!("{:020}.json", first.entry.seq)),
        )
        .unwrap();
        std::fs::remove_file(
            ctx.layout
                .team_outbox_dir(team)
                .join(format!("entry-{:020}.age", first.entry.seq)),
        )
        .unwrap();
        let error = append(
            &ctx,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"blocked"}),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("synchronize"));
        let error = crate::team::accept(&ctx, &cfg.team_id, "ed25519:aaaaaaaaaaaaaaaaaaaaaaaaaa")
            .unwrap_err()
            .to_string();
        assert!(error.contains("synchronize"));
        sync(&ctx, &cfg.team_id).unwrap();
        let next = append(
            &ctx,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"recovered"}),
        )
        .unwrap();
        assert_eq!(next.entry.seq, 2);
        assert_eq!(
            next.entry.prev_entry_hash.as_deref(),
            Some(first.entry_hash.as_str())
        );
    }

    #[test]
    fn approved_single_writer_refuses_a_stale_local_feed() {
        let home = tempfile::tempdir().unwrap();
        let ctx = TeamCtx {
            layout: StorageLayout::new(home.path().join("local")),
            keystore: Box::new(FileKeyStore::new(home.path().join("keys"))),
        };
        let cfg = init(&ctx, "payments", "ana", &home.path().join("carrier")).unwrap();
        let first = append(
            &ctx,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"first"}),
        )
        .unwrap();
        let team = team_dir(&cfg.team_id).unwrap();
        let store = TeamStore::new(ctx.layout.clone(), team).unwrap();
        sync(&ctx, &cfg.team_id).unwrap();
        std::fs::remove_file(
            ctx.layout
                .team_feed_dir(team)
                .join(format!("{:020}.json", first.entry.seq)),
        )
        .unwrap();
        std::fs::remove_file(
            ctx.layout
                .team_outbox_dir(team)
                .join(format!("entry-{:020}.age", first.entry.seq)),
        )
        .unwrap();
        assert!(append(
            &ctx,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"must not fork"})
        )
        .is_err());
        let last: SignedEntry = serde_json::from_value(store.last_own().unwrap().unwrap()).unwrap();
        assert_eq!(last.entry.seq, 0);
        sync(&ctx, &cfg.team_id).unwrap();
        let restored = append(
            &ctx,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"after restore"}),
        )
        .unwrap();
        assert_eq!(restored.entry.seq, 2);
        assert_eq!(
            restored.entry.prev_entry_hash.as_deref(),
            Some(first.entry_hash.as_str())
        );
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "the two-folder journey verifies ordered delivery and recovery in one scenario"
    )]
    fn approved_folder_sync_waits_for_gaps_deduplicates_and_quarantines_tampering() {
        let home = tempfile::tempdir().unwrap();
        let context = |name: &str| TeamCtx {
            layout: StorageLayout::new(home.path().join(name).join("local")),
            keystore: Box::new(FileKeyStore::new(home.path().join(name).join("keys"))),
        };
        let ana = context("ana");
        let ben = context("ben");
        let folder_a = home.path().join("folder-a");
        let folder_b = home.path().join("folder-b");
        let cfg = init(&ana, "payments", "ana", &folder_a).unwrap();
        let token = invite(
            &ana,
            &cfg.team_id,
            "ben",
            Role::Voting,
            chrono::Utc::now() + chrono::Duration::days(7),
            None,
        )
        .unwrap();
        join(&ben, &token, &folder_a, None).unwrap();
        let mut ben_cfg = load_config(&ben, &cfg.team_id).unwrap();
        accept(&ana, &cfg.team_id, &ben_cfg.device_id).unwrap();
        let entry = append(
            &ana,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"Review the deployment"}),
        )
        .unwrap();
        let source = Carrier::new(&folder_a, &cfg.team_id).unwrap();
        let entry_path = source
            .root()
            .join("feeds")
            .join(cfg.device_id.replace(':', "-"))
            .join(format!(
                "{:012}-{}.age",
                entry.entry.seq,
                entry
                    .entry_hash
                    .strip_prefix("sha256:")
                    .unwrap()
                    .get(..8)
                    .unwrap()
            ));
        let encrypted = std::fs::read(&entry_path).unwrap();
        std::fs::remove_file(&entry_path).unwrap();
        sync(&ana, &cfg.team_id).unwrap();
        assert_eq!(std::fs::read(&entry_path).unwrap(), encrypted);
        let source_feed = entry_path.parent().unwrap();
        let add_path = std::fs::read_dir(source_feed)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("000000000001-")
            })
            .unwrap();
        let welcome = source.root().join("bundles").join(format!(
            "welcome-{}.age",
            ben_cfg.device_id.replace(':', "-")
        ));
        let destination = Carrier::new(&folder_b, &cfg.team_id).unwrap();
        let target_feed = destination
            .root()
            .join("feeds")
            .join(cfg.device_id.replace(':', "-"));
        let target_bundle = destination.root().join("bundles");
        std::fs::create_dir_all(&target_feed).unwrap();
        std::fs::create_dir_all(&target_bundle).unwrap();
        std::fs::copy(&welcome, target_bundle.join(welcome.file_name().unwrap())).unwrap();
        std::fs::copy(
            &entry_path,
            target_feed.join(entry_path.file_name().unwrap()),
        )
        .unwrap();
        ben_cfg.carrier_root = folder_b;
        std::fs::write(
            ben.layout.team_config_path(team_dir(&cfg.team_id).unwrap()),
            serde_json::to_vec(&ben_cfg).unwrap(),
        )
        .unwrap();
        let first = sync(&ben, &cfg.team_id).unwrap();
        assert_eq!(first.pending, 1);
        std::fs::copy(&add_path, target_feed.join(add_path.file_name().unwrap())).unwrap();
        let next = sync(&ben, &cfg.team_id).unwrap();
        assert_eq!(next.accepted, 2);
        assert_eq!(next.pending, 0);
        let index = SqliteIndex::open(&ben.layout.index_db_path()).unwrap();
        let entries = index.team_entries(&cfg.team_id).unwrap();
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().any(|entry| entry.kind == "bulletin"
            && entry.body.get("title").and_then(serde_json::Value::as_str)
                == Some("Review the deployment")));
        assert_eq!(sync(&ben, &cfg.team_id).unwrap().accepted, 0);
        let reply = append(
            &ben,
            &cfg.team_id,
            "logbook",
            serde_json::json!({"title":"Deployment reviewed"}),
        )
        .unwrap();
        let ben_feed = destination
            .root()
            .join("feeds")
            .join(ben_cfg.device_id.replace(':', "-"));
        let reply_file = ben_feed.join(format!(
            "{:012}-{}.age",
            reply.entry.seq,
            reply
                .entry_hash
                .strip_prefix("sha256:")
                .unwrap()
                .get(..8)
                .unwrap()
        ));
        let ana_target = source
            .root()
            .join("feeds")
            .join(ben_cfg.device_id.replace(':', "-"));
        std::fs::create_dir_all(&ana_target).unwrap();
        std::fs::copy(
            &reply_file,
            ana_target.join(reply_file.file_name().unwrap()),
        )
        .unwrap();
        assert_eq!(sync(&ana, &cfg.team_id).unwrap().accepted, 1);
        assert_eq!(sync(&ana, &cfg.team_id).unwrap().accepted, 0);
        let mut damaged = encrypted;
        let last = damaged.last_mut().unwrap();
        *last ^= 1;
        std::fs::write(target_feed.join("tampered.age"), damaged).unwrap();
        assert_eq!(sync(&ben, &cfg.team_id).unwrap().quarantined, 1);
        let quarantine_dir = ben
            .layout
            .team_quarantine_dir(team_dir(&cfg.team_id).unwrap());
        let reasons: Vec<_> = std::fs::read_dir(quarantine_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().ends_with(".reason.txt"))
            .collect();
        assert_eq!(reasons.len(), 1);
        assert!(!std::fs::read_to_string(reasons.first().unwrap())
            .unwrap()
            .is_empty());
        let oversized = std::fs::File::create(target_feed.join("oversized.age")).unwrap();
        oversized.set_len(16 * 1024 * 1024 + 1).unwrap();
        assert_eq!(sync(&ben, &cfg.team_id).unwrap().quarantined, 1);
        assert!(crate::team::status(&ben, &cfg.team_id)
            .unwrap()
            .iter()
            .any(|line| line == "quarantined files: 2"));
        assert!(append(
            &ben,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"Still available"})
        )
        .is_ok());
        std::fs::write(&entry_path, b"damaged carrier copy").unwrap();
        assert_eq!(sync(&ana, &cfg.team_id).unwrap().quarantined, 1);
        assert!(append(
            &ana,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"After damage"})
        )
        .is_ok());
        let mut peer_fork = reply.entry;
        peer_fork.body = serde_json::json!({"title":"conflicting peer entry"});
        let ben_keys = ben.keystore.load(&cfg.team_id).unwrap().unwrap();
        let peer_fork = SignedEntry::sign(peer_fork, &ben_keys).unwrap();
        let roster = verified_history(&ben, &ben_cfg).unwrap().roster.unwrap();
        let sealed = seal(
            &serde_json::to_vec(&peer_fork).unwrap(),
            &roster.recipients().unwrap(),
        )
        .unwrap();
        source
            .write_entry(
                &ben_cfg.device_id,
                peer_fork.entry.seq,
                &peer_fork.entry_hash,
                &sealed,
            )
            .unwrap();
        assert_eq!(sync(&ana, &cfg.team_id).unwrap().quarantined, 2);
        assert!(append(
            &ana,
            &cfg.team_id,
            "bulletin",
            serde_json::json!({"title":"Peer fork isolated"})
        )
        .is_ok());
    }
}
