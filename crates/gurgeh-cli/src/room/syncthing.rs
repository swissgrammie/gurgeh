//! Syncthing's local REST API: pairing a teammate's device with the team
//! folder. The folder carries only age-sealed files, so sharing it grants
//! delivery, never read access.

use serde_json::{json, Value};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Syncthing batches filesystem events for this many seconds before a scan;
/// 1 keeps carrier latency near a second.
pub const WATCH_DELAY_SECONDS: u32 = 1;

#[derive(Debug, Clone)]
pub struct Syncthing {
    base: String,
    api_key: String,
}

/// A Syncthing device ID: eight groups of seven base32 characters.
pub fn is_device_id(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();
    groups.len() == 8
        && groups.iter().all(|g| {
            g.len() == 7
                && g.bytes()
                    .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b))
        })
}

impl Syncthing {
    pub fn new(base: &str, api_key: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_owned(),
            api_key: api_key.to_owned(),
        }
    }

    /// Configured by `GURGEH_SYNCTHING_API_KEY` and optionally
    /// `GURGEH_SYNCTHING_URL` (default the local GUI address).
    pub fn from_env() -> Option<Self> {
        let key = std::env::var("GURGEH_SYNCTHING_API_KEY").ok()?;
        let url = std::env::var("GURGEH_SYNCTHING_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8384".to_owned());
        Some(Self::new(&url, &key))
    }

    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value)> {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()?;
        let mut call = client
            .request(method, format!("{}{path}", self.base))
            .header("X-API-Key", &self.api_key);
        if let Some(body) = body {
            call = call.json(body);
        }
        let response = call.send()?;
        let status = response.status().as_u16();
        let text = response.text()?;
        Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
    }

    fn ok(&self, method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<Value> {
        let (status, value) = self.request(method, path, body)?;
        if (200..300).contains(&status) {
            Ok(value)
        } else {
            Err(format!("syncthing answered {status} for {path}").into())
        }
    }

    /// This computer's Syncthing device ID.
    pub fn own_id(&self) -> Result<String> {
        let status = self.ok(reqwest::Method::GET, "/rest/system/status", None)?;
        let id = status
            .get("myID")
            .and_then(Value::as_str)
            .ok_or("syncthing status has no myID")?;
        if !is_device_id(id) {
            return Err("syncthing reported a malformed device ID".into());
        }
        Ok(id.to_owned())
    }

    /// Unknown devices that have tried to connect and been turned away.
    pub fn pending_devices(&self) -> Result<Vec<String>> {
        let pending = self.ok(reqwest::Method::GET, "/rest/cluster/pending/devices", None)?;
        Ok(pending
            .as_object()
            .map(|devices| {
                devices
                    .keys()
                    .filter(|id| is_device_id(id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Add `peer` with no folder, so it can connect and offer its folders.
    pub fn add_device(&self, peer: &str, name: &str) -> Result<()> {
        if !is_device_id(peer) {
            return Err("not a Syncthing device ID".into());
        }
        self.ok(
            reqwest::Method::PUT,
            &format!("/rest/config/devices/{peer}"),
            Some(&json!({"deviceID": peer, "name": name, "addresses": ["dynamic"]})),
        )?;
        Ok(())
    }

    /// Unshare each of `folder_ids` from `peer`, then remove the device.
    pub fn remove_device(&self, folder_ids: &[&str], peer: &str) -> Result<()> {
        if !is_device_id(peer) {
            return Err("not a Syncthing device ID".into());
        }
        for folder_id in folder_ids {
            self.unshare(folder_id, peer)?;
        }
        self.ok(
            reqwest::Method::DELETE,
            &format!("/rest/config/devices/{peer}"),
            None,
        )?;
        Ok(())
    }

    fn unshare(&self, folder_id: &str, peer: &str) -> Result<()> {
        let folder_path = format!("/rest/config/folders/{folder_id}");
        let (status, folder) = self.request(reqwest::Method::GET, &folder_path, None)?;
        if status == 200 {
            let devices: Vec<Value> = folder
                .get("devices")
                .and_then(Value::as_array)
                .map(|all| {
                    all.iter()
                        .filter(|d| d.get("deviceID").and_then(Value::as_str) != Some(peer))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            self.ok(
                reqwest::Method::PATCH,
                &folder_path,
                Some(&json!({"devices": devices})),
            )?;
        }
        Ok(())
    }

    /// Devices that offer `folder_id` and that this Syncthing has not yet added.
    pub fn pending_offers(&self, folder_id: &str) -> Result<Vec<String>> {
        let pending = self.ok(reqwest::Method::GET, "/rest/cluster/pending/folders", None)?;
        Ok(pending
            .get(folder_id)
            .and_then(|f| f.get("offeredBy"))
            .and_then(Value::as_object)
            .map(|offers| {
                offers
                    .keys()
                    .filter(|id| is_device_id(id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Add `peer` and share the folder at `path` with it, creating the folder
    /// when this Syncthing does not have it yet.
    pub fn share_folder(&self, folder_id: &str, path: &str, peer: &str, name: &str) -> Result<()> {
        if !is_device_id(peer) {
            return Err("not a Syncthing device ID".into());
        }
        let own = self.own_id()?;
        self.ok(
            reqwest::Method::PUT,
            &format!("/rest/config/devices/{peer}"),
            Some(&json!({"deviceID": peer, "name": name, "addresses": ["dynamic"]})),
        )?;
        let folder_path = format!("/rest/config/folders/{folder_id}");
        let (status, existing) = self.request(reqwest::Method::GET, &folder_path, None)?;
        let mut devices: Vec<Value> = if status == 200 {
            existing
                .get("devices")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        } else {
            vec![json!({"deviceID": own})]
        };
        if !devices
            .iter()
            .any(|d| d.get("deviceID").and_then(Value::as_str) == Some(peer))
        {
            devices.push(json!({"deviceID": peer}));
        }
        if status == 200 {
            let update = json!({"devices": devices, "fsWatcherEnabled": true,
                                "fsWatcherDelayS": WATCH_DELAY_SECONDS});
            self.ok(reqwest::Method::PATCH, &folder_path, Some(&update))?;
        } else {
            let created = json!({"id": folder_id, "label": folder_id, "path": path,
                                 "type": "sendreceive", "devices": devices,
                                 "fsWatcherEnabled": true, "fsWatcherDelayS": WATCH_DELAY_SECONDS});
            self.ok(reqwest::Method::PUT, &folder_path, Some(&created))?;
        }
        Ok(())
    }
}

/// The folder ID both sides use for the folder that holds only join requests.
pub fn join_folder_id(team_id: &str) -> String {
    format!("{}-join", folder_id(team_id))
}

/// The folder ID both sides use for a team's carrier.
pub fn folder_id(team_id: &str) -> String {
    let short: String = team_id
        .strip_prefix("sha256:")
        .unwrap_or(team_id)
        .chars()
        .take(12)
        .collect();
    format!("gurgeh-{short}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const OWN: &str = "MFZWI3D-BONSGYC-YLTMRWG-C43ENR5-QXGZDMM-FZWI3DP-BONSGYY-LTMRWAD";
    const PEER: &str = "P56IOI7-MZJNU2Y-IQGDREY-DM2MGTI-MGL3BXN-PQ6W5BM-TBBZ4TJ-XZWICQ2";

    #[test]
    fn device_ids_are_eight_groups_of_seven_base32() {
        assert!(is_device_id(OWN));
        assert!(is_device_id(PEER));
        assert!(!is_device_id("ed25519:abc"));
        assert!(!is_device_id(&OWN.replace('-', "")));
        assert!(!is_device_id(&OWN.to_lowercase()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sharing_creates_the_folder_with_a_one_second_watch_and_both_devices() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/system/status"))
            .and(header("X-API-Key", "k"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"myID": OWN})))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("/rest/config/devices/{PEER}")))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/rest/config/folders/gurgeh-abc"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/rest/config/folders/gurgeh-abc"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let url = server.uri();
        tokio::task::spawn_blocking(move || {
            Syncthing::new(&url, "k")
                .share_folder("gurgeh-abc", "/carrier", PEER, "ben")
                .unwrap();
        })
        .await
        .unwrap();
        let requests = server.received_requests().await.unwrap();
        let put = requests
            .iter()
            .find(|r| {
                r.method.as_str() == "PUT" && r.url.path() == "/rest/config/folders/gurgeh-abc"
            })
            .unwrap();
        let folder: Value = serde_json::from_slice(&put.body).unwrap();
        assert_eq!(folder["fsWatcherDelayS"], 1);
        assert_eq!(folder["fsWatcherEnabled"], true);
        assert_eq!(folder["path"], "/carrier");
        assert_eq!(
            folder["devices"],
            json!([{"deviceID": OWN}, {"deviceID": PEER}])
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_malformed_peer_id_is_refused_before_any_call() {
        let server = MockServer::start().await;
        let url = server.uri();
        let outcome = tokio::task::spawn_blocking(move || {
            Syncthing::new(&url, "k")
                .share_folder("f", "/c", "not-an-id", "ben")
                .is_err()
        })
        .await
        .unwrap();
        assert!(outcome);
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_devices_offering_the_asked_folder_are_pending_offers() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/cluster/pending/folders"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "gurgeh-abc": {"offeredBy": {PEER: {"label": "gurgeh-abc"}, "junk": {}}},
                "gurgeh-other": {"offeredBy": {OWN: {}}}
            })))
            .mount(&server)
            .await;
        let url = server.uri();
        let offers = tokio::task::spawn_blocking(move || {
            Syncthing::new(&url, "k")
                .pending_offers("gurgeh-abc")
                .unwrap()
        })
        .await
        .unwrap();
        assert_eq!(offers, vec![PEER.to_owned()]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pending_devices_are_the_valid_ids_under_pending_devices() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/cluster/pending/devices"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({PEER: {"name": "ben"}, "junk": {}})),
            )
            .mount(&server)
            .await;
        let url = server.uri();
        let devices = tokio::task::spawn_blocking(move || {
            Syncthing::new(&url, "k").pending_devices().unwrap()
        })
        .await
        .unwrap();
        assert_eq!(devices, vec![PEER.to_owned()]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn removing_a_device_unshares_the_folder_then_deletes_the_device() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/rest/config/folders/f"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"devices": [{"deviceID": OWN}, {"deviceID": PEER}]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/rest/config/folders/f"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(format!("/rest/config/devices/{PEER}")))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let url = server.uri();
        tokio::task::spawn_blocking(move || {
            Syncthing::new(&url, "k")
                .remove_device(&["f"], PEER)
                .unwrap();
        })
        .await
        .unwrap();
        let requests = server.received_requests().await.unwrap();
        let patch = requests
            .iter()
            .find(|r| r.method.as_str() == "PATCH")
            .unwrap();
        let body: Value = serde_json::from_slice(&patch.body).unwrap();
        assert_eq!(body["devices"], json!([{"deviceID": OWN}]));
        assert!(requests.iter().any(|r| r.method.as_str() == "DELETE"));
    }

    #[test]
    fn the_join_folder_has_its_own_id() {
        assert_eq!(
            join_folder_id("sha256:0123456789abcdef0123"),
            "gurgeh-0123456789ab-join"
        );
    }

    #[test]
    fn folder_ids_are_derived_from_the_team_id() {
        assert_eq!(
            folder_id("sha256:0123456789abcdef0123"),
            "gurgeh-0123456789ab"
        );
    }
}
