# Team logbook

Gurgeh can keep a separate signed feed for each device. A folder carrier holds
age-encrypted files only; a folder synchronization tool can copy them between
computers. The carrier is not trusted for authenticity or ordering. Device
signing and encryption keys use the operating system credential store by
default. The carrier still reveals file sizes, timing and the number of feeds.

## Create and join a team

1. Create a team with `gurgeh team init <team-name> --member <member-name> --carrier <folder>`.
   The command prints the team ID and the device ID. The first member is an
   administrator. Keep another administrator available before relying on the
   team: loss of the only administrator can prevent membership changes.
2. Create an invitation with `gurgeh team invite <team-id> --name <member-name>`.
   The default role is voting and the default expiry is seven days. A token
   permits a join request but does not decrypt team history. Send it privately.
3. On the joining computer, use `gurgeh team join <token> --carrier <folder>`.
   Share or copy the carrier folder separately. The command prints a safety
   code. The administrator can see requests and codes with
   `gurgeh team requests <team-id>`.
4. Compare the codes over a separate trusted channel before the administrator
   runs `gurgeh team accept <team-id> <device-id>`. Acceptance publishes a
   membership entry and an encrypted welcome containing existing verified
   history. Someone with past access can retain content already received.
5. After copying files, run `gurgeh share sync <team-id>` on each device.
   The command reports newly accepted, pending, quarantined and inaccessible
   files. `gurgeh team status <team-id>` shows the verified local roster and
   feed heads. A missing predecessor remains pending; failed verification is
   quarantined with a reason. A verified fork of this device's own feed stops
   writing until it is investigated; other quarantined files do not.

The default key store uses the OS credential store. `GURGEH_KEYSTORE=file:<dir>`
selects a local file store on Unix for isolated testing or headless use; protect
that directory and back it up securely. It is not the default. No secret belongs
in the carrier folder. Devices must not share or clone a writer's private keys.

## Feed boundary for integrations

The `gurgeh_cli::share::append` Rust interface accepts `bulletin` and `logbook`
entry kinds and a JSON body. Numbers must be integers in the range ±(2^53−1);
floating-point values are refused. The caller decides what content is appropriate to
share and must clean sensitive content before calling it; this interface does
not inspect or redact arbitrary JSON. The logbook core does not collect or
publish agent sessions. Each successful append signs a canonical
`gurgeh/feed/1` entry and encrypts it to the verified current roster. A local
outbox keeps the exact sealed bytes for replay if the carrier write is
interrupted. Callers should sync before relying on changes from other devices.

The feed entry includes `schema`, `team_id`, `device_id`, `seq`,
`prev_entry_hash`, `heads`, `kind` and `body`. Genesis uses an empty `team_id`;
its canonical entry hash becomes the team ID. Subsequent entries carry that
team ID. `entry_hash` is SHA-256 of RFC 8785 canonical JSON, with the
`sha256:` prefix; the signature is Ed25519 over the `gurgeh-feed-v1` domain,
a zero byte, and the entry hash. Each device increments its own sequence and
links to its previous signed entry. Timestamps and carrier ordering do not
establish feed order.

The separate integration producing bulletin and logbook contents must define
and enforce its own content policy. The carrier is a file boundary, not a
Syncthing installation or a guarantee of real-time delivery.
