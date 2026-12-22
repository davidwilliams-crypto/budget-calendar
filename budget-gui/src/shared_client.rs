//! Shared-budget transport, authenticated encryption and recoverable device state.
use aes_gcm::{
    aead::{rand_core::RngCore, Aead, OsRng, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use budget_core::sharing::{SharedPayment, Snapshot};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::Path,
    time::Duration,
};
use zeroize::{Zeroize, Zeroizing};

const MAX_SNAPSHOT_BYTES: usize = 6 * 1024 * 1024 - 1024;
const MAX_DEVICE_BYTES: usize = 100 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct User {
    pub id: String,
    pub username: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Connection {
    pub server: String,
    pub token: String,
    pub user: User,
}
impl Connection {
    pub fn same_account(&self, other: &Connection) -> bool {
        self.user.id == other.user.id && same_server(&self.server, &other.server)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Remote {
    pub id: String,
    pub name: String,
    pub revision: u64,
    pub payload: Value,
    pub updated_at: String,
    pub role: String,
    pub summary: String,
}
#[derive(Clone, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RevisionInfo {
    pub id: String,
    pub revision: u64,
    pub updated_at: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Pending {
    pub operation_id: String,
    pub snapshot: Snapshot,
    pub request: Option<Value>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct SharedDocument {
    pub connection: Connection,
    pub recovery_key: String,
    pub baseline: Snapshot,
    pub working: Snapshot,
    pub revision: u64,
    pub pending: Vec<Pending>,
    pub conflict: Option<Remote>,
    pub role: String,
    pub last_sync: String,
}
#[derive(Debug, Default)]
pub struct ServiceError {
    pub status: u16,
    pub message: String,
    /// Seconds the service, or a proxy in front of it, asked to be left alone. Zero when it did not say.
    pub retry_after: u64,
    pub current: Option<Box<Remote>>,
}
impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
fn local_error(message: impl Into<String>) -> ServiceError {
    ServiceError {
        message: message.into(),
        ..Default::default()
    }
}

pub fn normalize_server(server: &str) -> Result<String, String> {
    if server.chars().any(char::is_control) {
        return Err("The server address must not contain control characters.".into());
    }
    let server = server.trim();
    let (scheme, rest) = server
        .split_once("://")
        .ok_or("Enter a complete HTTPS server address.")?;
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        || authority.is_empty()
        || authority.contains('@')
    {
        return Err("Use a complete HTTPS server address without account credentials.".into());
    }
    let url = reqwest::Url::parse(server).map_err(|_| "Enter a complete HTTPS server address.")?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.host_str().is_none()
        || (url.scheme() != "https" && !(url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err("Use an HTTPS server origin without a path, password or query. HTTP is allowed only on localhost for testing.".into());
    }
    Ok(url.as_str().trim_end_matches('/').into())
}
pub fn same_server(left: &str, right: &str) -> bool {
    matches!((normalize_server(left),normalize_server(right)),(Ok(left),Ok(right)) if left==right)
}
/// One HTTP client for the whole process. Building one starts a runtime thread and loads the
/// certificate roots, which an idle household used to pay again for every five-second check. A shared
/// client also resumes its TLS session instead of doing the full handshake each time. Idle connections
/// are dropped after two seconds, well inside a server's keep-alive time, so a check never writes into
/// a connection the service is closing; requests made back to back still share one.
fn http_client() -> Result<reqwest::blocking::Client, ServiceError> {
    static CLIENT: std::sync::OnceLock<reqwest::blocking::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(8))
        .pool_idle_timeout(Duration::from_secs(2))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| local_error("Unable to initialize secure networking."))?;
    Ok(CLIENT.get_or_init(|| client).clone())
}
pub struct Api {
    connection: Connection,
    client: reqwest::blocking::Client,
}
impl Api {
    pub fn new(connection: Connection) -> Result<Self, ServiceError> {
        let mut connection = connection;
        connection.server = normalize_server(&connection.server).map_err(local_error)?;
        Ok(Self { connection, client: http_client()? })
    }
    pub fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, ServiceError> {
        if !path.starts_with("/api/") || path.contains("..") || path.contains('?') || path.contains('#') {
            return Err(local_error("Invalid service request."));
        }
        let method =
            reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| local_error("Invalid service method."))?;
        let mut request = self
            .client
            .request(method, format!("{}{}", self.connection.server, path))
            .header("X-Budget-Client", "native");
        if !self.connection.token.is_empty() {
            request = request.bearer_auth(&self.connection.token)
        }
        if let Some(body) = body {
            request = request.json(&body)
        }
        let response = request.send().map_err(|_| {
            local_error("Could not reach the sync service. Your pending changes remain on this device.")
        })?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.trim().parse().ok())
            .unwrap_or(0);
        let mut bytes = Vec::new();
        response
            .take(12 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| local_error("Could not read the sync response."))?;
        if bytes.len() > 12 * 1024 * 1024 {
            return Err(local_error("The service response exceeds the supported limit."));
        }
        let value: Value = match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            // An error page from a proxy in front of the service is not JSON. Keep its status, so an
            // expired session is still recognised and the message says the service answered.
            Err(_) if !(200..300).contains(&status) => {
                return Err(ServiceError {
                    status,
                    message: format!("The sync service answered with an error ({status}). Try again shortly."),
                    retry_after,
                    current: None,
                })
            }
            Err(_) => return Err(local_error("The sync service returned an unreadable response.")),
        };
        if !(200..300).contains(&status) {
            return Err(ServiceError {
                status,
                retry_after,
                message: value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("The sync request failed.")
                    .chars()
                    .take(500)
                    .collect(),
                current: if status == 409
                    && value.pointer("/error/code").and_then(Value::as_str) == Some("revision_conflict")
                {
                    value
                        .get("current")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .map(Box::new)
                } else {
                    None
                },
            });
        }
        Ok(value)
    }
    pub fn login(server: &str, username: &str, password: &str) -> Result<Connection, ServiceError> {
        let mut connection = Connection {
            server: normalize_server(server).map_err(local_error)?,
            token: String::new(),
            user: User {
                id: String::new(),
                username: String::new(),
            },
        };
        let response = Self::new(connection.clone())?.request(
            "POST",
            "/api/login",
            Some(json!({"username":username,"password":password})),
        )?;
        connection.token = response
            .get("token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| local_error("The service did not return a native session."))?
            .into();
        connection.user = verified_user(&response, username).map_err(local_error)?;
        Ok(connection)
    }
    pub fn remote(&self, id: &str) -> Result<Remote, ServiceError> {
        validate_budget_id(id).map_err(local_error)?;
        let remote: Remote = serde_json::from_value(self.request("GET", &format!("/api/budgets/{id}"), None)?)
            .map_err(|_| local_error("Invalid shared-budget response."))?;
        if remote.id != id {
            return Err(local_error("The service returned a different household."));
        }
        Ok(remote)
    }
    pub fn commit(&self, id: &str, body: Value) -> Result<Remote, ServiceError> {
        validate_budget_id(id).map_err(local_error)?;
        let response = self.request("POST", &format!("/api/budgets/{id}/commits"), Some(body.clone()))?;
        confirmed_receipt(id, &body, response).map_err(local_error)
    }
    /// The household's current revision without its encrypted snapshot.
    pub fn revision(&self,id:&str)->Result<RevisionInfo,ServiceError>{
        validate_budget_id(id).map_err(local_error)?;
        // An answer that is not a revision means this service has no such route, as a 404 does.
        serde_json::from_value(self.request("GET", &format!("/api/budgets/{id}/revision"), None)?).map_err(|_| ServiceError {
            status: 404,
            message: "Invalid shared-budget revision response.".into(),
            ..Default::default()
        })
    }
    /// The full snapshot when the service's version differs from the one known here; `None` when it is the same.
    pub fn remote_if_changed(&self,id:&str,known:u64,saved_at:&str)->Result<Option<Remote>,ServiceError>{
        if snapshot_needed(id,known,saved_at,self.revision(id))?{self.remote(id).map(Some)}else{Ok(None)}
    }
    /// The household's passcode wrap, or `None` when it has no passcode yet.
    pub fn passcode_slot(&self, id: &str) -> Result<Option<budget_core::passcode::PasscodeSlot>, ServiceError> {
        validate_budget_id(id).map_err(local_error)?;
        match self.request("GET", &format!("/api/budgets/{id}/passcode"), None) {
            Ok(value) => serde_json::from_value(value["slot"].clone())
                .map(Some)
                .map_err(|_| local_error("Invalid household passcode record.")),
            Err(error) if error.status == 404 => Ok(None),
            Err(error) => Err(error),
        }
    }
    pub fn set_passcode(
        &self,
        id: &str,
        slot: &budget_core::passcode::PasscodeSlot,
        previous: Option<&budget_core::passcode::PasscodeSlot>,
    ) -> Result<(), ServiceError> {
        validate_budget_id(id).map_err(local_error)?;
        let body = match previous {
            Some(expected) => json!({"slot":slot,"expectedSlot":expected}),
            None => json!({"slot":slot,"onlyIfAbsent":true}),
        };
        self.request("PUT", &format!("/api/budgets/{id}/passcode"), Some(body))
            .map(|_| ())
    }
    pub fn remove_passcode(
        &self,
        id: &str,
        previous: &budget_core::passcode::PasscodeSlot,
    ) -> Result<(), ServiceError> {
        validate_budget_id(id).map_err(local_error)?;
        self.request(
            "DELETE",
            &format!("/api/budgets/{id}/passcode"),
            Some(json!({"expectedSlot":previous})),
        )
        .map(|_| ())
    }
}
/// Whether a poll must download the full snapshot after asking for the revision alone. Only the
/// same revision of the same household, saved at the same moment, skips it: a service restored from a
/// backup reaches the same number again with other contents. A service without the revision route answers 404 and
/// gets the full fetch instead. Any other failure would only repeat there: the connection, the session
/// or the service's own limit is the problem, so it is reported as it is.
pub fn snapshot_needed(
    id: &str,
    known: u64,
    saved_at: &str,
    probe: Result<RevisionInfo, ServiceError>,
) -> Result<bool, ServiceError> {
    match probe {
        Ok(info) => Ok(info.id != id || info.revision != known || info.updated_at != saved_at),
        Err(error) if error.status == 404 => Ok(true),
        Err(error) => Err(error),
    }
}

/// The server canonicalizes account names to lowercase ASCII on sign-in.
fn verified_user(response: &Value, username: &str) -> Result<User, &'static str> {
    let user: User = serde_json::from_value(response["user"].clone()).map_err(|_| "Invalid account response.")?;
    if user.id.trim().is_empty()
        || user.id.len() > 128
        || user.id.chars().any(char::is_control)
        || user.username.is_empty()
        || !user.username.eq_ignore_ascii_case(username.trim())
    {
        return Err("The service did not confirm the requested account. Sign in again.");
    }
    Ok(user)
}

/// Only a receipt for the exact protected POST can remove a queued edit.
/// Repeating the POST after a lost response must return the original ciphertext.
fn confirmed_receipt(id: &str, request: &Value, response: Value) -> Result<Remote, String> {
    if response["id"].as_str() != Some(id)
        || !request["operationId"].is_string()
        || response["operationId"] != request["operationId"]
        || request["expectedRevision"].as_u64().and_then(|v| v.checked_add(1)) != response["revision"].as_u64()
        || !request["payload"].is_object()
        || response["payload"] != request["payload"]
    {
        return Err("The service did not confirm this exact edit. Your changes remain queued.".into());
    }
    serde_json::from_value(response).map_err(|_| "Invalid commit receipt.".into())
}

fn validate_budget_id(id: &str) -> Result<(), String> {
    uuid::Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| "Invalid shared budget identity.".into())
}

pub fn generate_recovery_key() -> String {
    let mut key = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut *key);
    key_from_bytes(&key)
}
pub fn key_from_bytes(bytes: &[u8; 32]) -> String {
    format!("BC1-{}", URL_SAFE_NO_PAD.encode(bytes))
}
pub fn key_bytes(text: &str) -> Result<Vec<u8>, String> {
    let raw = text
        .trim()
        .strip_prefix("BC1-")
        .ok_or("Enter the complete recovery key beginning BC1-.")?;
    if raw.len() != 43 {
        return Err("Invalid recovery key.".into());
    }
    let bytes = URL_SAFE_NO_PAD.decode(raw).map_err(|_| "Invalid recovery key.")?;
    if bytes.len() != 32 {
        return Err("Invalid recovery key.".into());
    }
    Ok(bytes)
}
/// The household key a passcode unwraps, in the shared `BC1-` text form every path already
/// carries, so nothing downstream learns a second representation of the key.
pub fn unlock_with_passcode(
    slot: &budget_core::passcode::PasscodeSlot,
    passcode: &str,
    budget_id: &str,
) -> Result<String, String> {
    let key = budget_core::passcode::unwrap_key(slot, passcode, budget_id)?;
    Ok(key_from_bytes(&key))
}
/// Protects the household key with a passcode so other devices can unlock without the key text.
pub fn wrap_key_with_passcode(
    recovery_key: &str,
    passcode: &str,
    budget_id: &str,
) -> Result<budget_core::passcode::PasscodeSlot, String> {
    let bytes = Zeroizing::new(key_bytes(recovery_key)?);
    let key: &[u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| "Invalid recovery key.".to_string())?;
    budget_core::passcode::wrap(key, passcode, budget_id)
}
fn aad(id: &str, revision: u64) -> Result<Vec<u8>, String> {
    if id.is_empty() || id.len() > 200 || revision == 0 || revision > 9_007_199_254_740_991 {
        return Err("Invalid budget identity or revision.".into());
    }
    Ok(format!("BudgetCalendar:1:{id}:{revision}").into_bytes())
}
fn encode_snapshot(snapshot: &Snapshot) -> Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec(snapshot).map_err(|_| "Unable to encode the shared budget.")?;
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err("This budget exceeds the encrypted synchronization size limit.".into());
    }
    Ok(bytes)
}
/// The snapshot as every device decodes it from its sealed JSON. Compare decoded with decoded, so
/// that a value JSON cannot carry exactly never makes a confirmed change look different.
pub fn as_sealed(snapshot: &Snapshot) -> Result<Snapshot, String> {
    serde_json::from_slice(&encode_snapshot(snapshot)?)
        .map_err(|_| "The shared budget has an unsupported format.".into())
}
pub fn seal(snapshot: &Snapshot, key: &str, revision: u64) -> Result<Value, String> {
    let key = Zeroizing::new(key_bytes(key)?);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "Invalid recovery key.")?;
    let bytes = Zeroizing::new(encode_snapshot(snapshot)?);
    let mut iv = [0u8; 12];
    OsRng.fill_bytes(&mut iv);
    let data = cipher
        .encrypt(
            Nonce::from_slice(&iv),
            Payload {
                msg: &bytes,
                aad: &aad(&snapshot.id, revision)?,
            },
        )
        .map_err(|_| "Unable to encrypt the shared budget.")?;
    Ok(json!({"version":1,"algorithm":"AES-256-GCM","iv":STANDARD.encode(iv),"data":STANDARD.encode(data)}))
}
pub fn unlock(remote: &Remote, key: &str) -> Result<Snapshot, String> {
    let payload = &remote.payload;
    if payload["version"] != 1 || payload["algorithm"] != "AES-256-GCM" {
        return Err("Unsupported encrypted shared budget.".into());
    }
    let iv = STANDARD
        .decode(payload["iv"].as_str().ok_or("Invalid encryption nonce.")?)
        .map_err(|_| "Invalid encryption nonce.")?;
    let encoded = payload["data"]
        .as_str()
        .filter(|s| s.len() <= 12 * 1024 * 1024)
        .ok_or("Invalid encrypted budget.")?;
    let data = STANDARD.decode(encoded).map_err(|_| "Invalid encrypted budget.")?;
    if iv.len() != 12 || data.len() < 16 || data.len() > MAX_SNAPSHOT_BYTES + 16 {
        return Err("Invalid encrypted budget.".into());
    }
    let key = Zeroizing::new(key_bytes(key)?);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "Invalid recovery key.")?;
    let bytes = Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(&iv),
                Payload {
                    msg: &data,
                    aad: &aad(&remote.id, remote.revision)?,
                },
            )
            .map_err(|_| "Unable to unlock this budget. Check its recovery key and revision.")?,
    );
    let snapshot: Snapshot =
        serde_json::from_slice(&bytes).map_err(|_| "The decrypted budget has an unsupported format.")?;
    if snapshot.id != remote.id {
        return Err("Budget identity mismatch.".into());
    }
    budget_core::sharing::validate_snapshot(&snapshot)?;
    household_today(&snapshot.time_zone)?;
    Ok(snapshot)
}
pub fn household_today(time_zone: &str) -> Result<i32, String> {
    household_day_at(time_zone, jiff::Timestamp::now())
}

fn household_day_at(time_zone: &str, time: jiff::Timestamp) -> Result<i32, String> {
    let zone = jiff::tz::TimeZone::get(time_zone).map_err(|_| "Unknown household time zone.")?;
    let date = time.to_zoned_datetime(zone).date();
    Ok(i32::from(date.year()) * 10000 + i32::from(date.month()) * 100 + i32::from(date.day()))
}

impl SharedDocument {
    pub fn open(mut connection: Connection, recovery_key: String, remote: Remote) -> Result<Self, String> {
        connection.server = normalize_server(&connection.server)?;
        let snapshot = unlock(&remote, &recovery_key)?;
        Ok(Self {
            connection,
            recovery_key,
            baseline: snapshot.clone(),
            working: snapshot,
            revision: remote.revision,
            pending: vec![],
            conflict: None,
            role: remote.role,
            last_sync: remote.updated_at,
        })
    }
    pub fn capture(&mut self, snapshot: Snapshot) -> Result<(), String> {
        if snapshot == self.working {
            return Ok(());
        }
        if self.conflict.is_some() {
            return Err("Review the conflicting shared version before editing.".into());
        }
        self.queue(snapshot)
    }
    /// Queue an edit that reached the budget while a conflict was waiting, so resolving the
    /// conflict handles it with the rest of this device's changes instead of being blocked by it.
    pub fn capture_unresolved(&mut self, snapshot: Snapshot) -> Result<(), String> {
        if snapshot == self.working {
            return Ok(());
        }
        self.queue(snapshot)
    }
    fn queue(&mut self, snapshot: Snapshot) -> Result<(), String> {
        budget_core::sharing::validate_snapshot(&snapshot)?;
        if snapshot.id != self.working.id {
            return Err("Cannot replace a shared budget with another budget.".into());
        }
        // An edit the other devices could not open would lock everyone out of the household.
        budget_core::sharing::check_history(&self.working, &snapshot, household_today(&snapshot.time_zone)?)?;
        encode_snapshot(&snapshot)?;
        self.pending.push(Pending {
            operation_id: uuid::Uuid::new_v4().to_string(),
            snapshot: snapshot.clone(),
            request: None,
        });
        self.working = snapshot;
        Ok(())
    }
    pub fn prepare(&mut self) -> Result<Option<Value>, String> {
        if self.conflict.is_some() {
            return Ok(None);
        }
        let Some(first) = self.pending.first_mut() else {
            return Ok(None);
        };
        if first.request.is_none() {
            first.request = Some(
                json!({"operationId":first.operation_id,"expectedRevision":self.revision,"expectedUpdatedAt":self.last_sync,"payload":seal(&first.snapshot,&self.recovery_key,self.revision+1)?,"summary":"Updated shared budget"}),
            );
        }
        Ok(first.request.clone())
    }
    pub fn acknowledge(&mut self, remote: Remote, operation_id: &str) -> Result<(), String> {
        if self.conflict.is_some()
            || remote.id != self.working.id
            || self.pending.first().is_none_or(|p| p.operation_id != operation_id)
        {
            return Err("Acknowledgement does not match the pending change.".into());
        }
        if remote.revision != self.revision + 1 {
            return Err("Unexpected acknowledgement revision.".into());
        }
        let snapshot = unlock(&remote, &self.recovery_key)?;
        if as_sealed(&self.pending[0].snapshot)? != snapshot {
            return Err("Acknowledged contents differ from the pending change.".into());
        }
        // Keep the exact values this device sent, which its open budget still holds.
        self.baseline = self.pending.remove(0).snapshot;
        self.revision = remote.revision;
        self.last_sync = remote.updated_at;
        self.role = remote.role;
        if self.pending.is_empty() {
            self.working = self.baseline.clone()
        }
        Ok(())
    }
    /// Whether this is another version than the one this device last shared. The number alone does not
    /// say so: a service restored from a backup counts through the same revisions again.
    pub fn differs(&self, revision: u64, saved_at: &str) -> bool {
        revision != self.revision || saved_at != self.last_sync
    }
    /// The waiting conflict is not a newer version but an earlier or different one, as after the
    /// service was restored from a backup. Nothing may be dropped here without asking.
    pub fn rewound(&self) -> bool {
        self.conflict.as_ref().is_some_and(|c| c.revision <= self.revision)
    }
    pub fn receive(&mut self, remote: Remote) -> Result<bool, String> {
        if remote.id != self.working.id {
            return Err("This update belongs to a different household.".into());
        }
        if !self.differs(remote.revision, &remote.updated_at)
            || self
                .conflict
                .as_ref()
                .is_some_and(|c| c.revision == remote.revision && c.updated_at == remote.updated_at)
        {
            return Ok(false);
        }
        let snapshot = unlock(&remote, &self.recovery_key)?;
        if remote.revision == self.revision && snapshot == as_sealed(&self.baseline)? {
            // The same contents under a new time. A request that names the old one would be refused.
            self.last_sync = remote.updated_at;
            self.role = remote.role;
            self.conflict = None;
            if let Some(first) = self.pending.first_mut() {
                first.request = None;
            }
            return Ok(false);
        }
        if !self.pending.is_empty() || remote.revision <= self.revision {
            self.conflict = Some(remote);
            return Ok(false);
        }
        self.revision = remote.revision;
        self.baseline = snapshot.clone();
        self.working = snapshot;
        self.last_sync = remote.updated_at;
        self.role = remote.role;
        Ok(true)
    }
    pub fn resolve(&mut self, keep_local: bool) -> Result<(), String> {
        let remote = self.conflict.clone().ok_or("There is no conflict to review.")?;
        let current = unlock(&remote, &self.recovery_key)?;
        let merged = if keep_local {
            merge_snapshots(&self.baseline, &self.working, &current, true)?
        } else {
            current.clone()
        };
        self.adopt(remote, current, merged)
    }
    /// Put this device's whole version on top of what the service holds. For a service that went back
    /// to a backup: reapplying only the unsent edits would leave out what it lost.
    pub fn keep_whole(&mut self) -> Result<(), String> {
        let remote = self.conflict.clone().ok_or("There is no conflict to review.")?;
        let current = unlock(&remote, &self.recovery_key)?;
        self.adopt(remote, current, self.working.clone())
    }
    /// Go back to the last version shared with the household, dropping what was never sent.
    pub fn abandon(&mut self) {
        self.pending.clear();
        self.working = self.baseline.clone();
    }
    /// What this device would lose by taking the shared version: the version its changes started from.
    pub fn discard_base(&self) -> Result<Snapshot, String> {
        match &self.conflict {
            Some(remote) if self.rewound() => unlock(remote, &self.recovery_key),
            _ => Ok(self.baseline.clone()),
        }
    }
    fn adopt(&mut self, remote: Remote, current: Snapshot, merged: Snapshot) -> Result<(), String> {
        // Combining two valid device snapshots can exceed the transport limit. Preserve the
        // unresolved local queue and both versions if that merged result cannot be synchronized.
        encode_snapshot(&merged)?;
        budget_core::sharing::check_history(&self.working, &merged, household_today(&merged.time_zone)?)?;
        self.revision = remote.revision;
        self.baseline = current.clone();
        self.working = current;
        self.last_sync = remote.updated_at;
        self.role = remote.role;
        self.pending.clear();
        self.conflict = None;
        self.capture(merged)
    }
}

/// Apply only the locally changed records to the latest shared version. Conflicts require explicit review.
pub fn merge_snapshots(
    base: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
    reviewed: bool,
) -> Result<Snapshot, String> {
    if base.id != local.id || base.id != remote.id {
        return Err("Cannot merge different budgets.".into());
    }
    let mut merged = remote.clone();
    let old: BTreeMap<_, _> = base.payments.iter().map(|p| (p.id.clone(), p)).collect();
    let mine: BTreeMap<_, _> = local.payments.iter().map(|p| (p.id.clone(), p)).collect();
    let theirs: BTreeMap<_, _> = remote.payments.iter().map(|p| (p.id.clone(), p)).collect();
    let keys: BTreeSet<_> = old.keys().chain(mine.keys()).cloned().collect();
    for id in keys {
        let before = old.get(&id);
        let after = mine.get(&id);
        if before == after {
            continue;
        }
        if !reviewed && theirs.get(&id) != before && theirs.get(&id) != after {
            return Err(format!("Both devices changed payment {id}. Review both versions."));
        }
        merged.payments.retain(|p| p.id != id);
        if let Some(record) = after {
            merged.payments.push((**record).clone())
        }
    }
    macro_rules! field {
        ($name:ident) => {
            if local.$name != base.$name {
                if !reviewed && remote.$name != base.$name && remote.$name != local.$name {
                    return Err(concat!(
                        "Both devices changed ",
                        stringify!($name),
                        ". Review both versions."
                    )
                    .into());
                }
                merged.$name = local.$name.clone();
            }
        };
    }
    merged.adjustments = merge_adjustments(&base.adjustments, &local.adjustments, &remote.adjustments, reviewed)?;
    field!(notes);
    field!(name);
    field!(time_zone);
    let live: BTreeSet<_> = merged.payments.iter().map(|p| p.id.clone()).collect();
    merged.tombstones = remote
        .tombstones
        .iter()
        .chain(&local.tombstones)
        .filter(|id| !live.contains(*id))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    // Concurrent creates can have equal native numeric IDs; stable IDs remain authoritative.
    let mut used = BTreeSet::new();
    let mut next = local.next_id.max(remote.next_id);
    for SharedPayment { payment, .. } in &mut merged.payments {
        if !used.insert(payment.id) {
            payment.id = next;
            next = next.checked_add(1).ok_or("Payment identity limit reached.")?;
            used.insert(payment.id);
        }
    }
    merged.next_id = next.max(merged.payments.iter().map(|p| p.payment.id).max().unwrap_or(0) + 1);
    budget_core::sharing::validate_snapshot(&merged)?;
    Ok(merged)
}

/// Adjustment metadata has independent identities by list kind and date. Duplicate entries at
/// one date remain an ordered group because legacy files can depend on the first matching entry.
fn merge_dated<T: Clone + PartialEq>(
    base: &[T],
    local: &[T],
    remote: &[T],
    date: fn(&T) -> i32,
    label: &str,
    reviewed: bool,
) -> Result<Vec<T>, String> {
    fn groups<T>(entries: &[T], date: fn(&T) -> i32) -> BTreeMap<i32, Vec<&T>> {
        let mut grouped = BTreeMap::<_, Vec<_>>::new();
        for entry in entries {
            grouped.entry(date(entry)).or_default().push(entry);
        }
        grouped
    }
    let old = groups(base, date);
    let mine = groups(local, date);
    let theirs = groups(remote, date);
    let mut changed = BTreeSet::new();
    for key in old.keys().chain(mine.keys()) {
        let before = old.get(key);
        let after = mine.get(key);
        if before == after {
            continue;
        }
        if !reviewed && theirs.get(key) != before && theirs.get(key) != after {
            return Err(format!("Both devices changed {label} on {key}. Review both versions."));
        }
        changed.insert(*key);
    }
    let mut remaining: BTreeMap<_, _> = theirs.iter().map(|(key, entries)| (*key, entries.len())).collect();
    let mut used = BTreeMap::<i32, usize>::new();
    let mut merged = Vec::new();
    for entry in remote {
        let key = date(entry);
        if !changed.contains(&key) {
            merged.push(entry.clone());
            continue;
        }
        let desired = mine.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        let cursor = used.entry(key).or_default();
        // Replace existing slots in place, preserving interleaved unrelated dates and duplicate order.
        if *cursor < desired.len() {
            merged.push((*desired[*cursor]).clone());
            *cursor += 1;
        }
        let left = remaining.get_mut(&key).unwrap();
        *left -= 1;
        if *left == 0 {
            merged.extend(desired[*cursor..].iter().map(|entry| (**entry).clone()));
            *cursor = desired.len();
        }
    }
    // Newly introduced dates retain their complete local ordering, including duplicate entries.
    for entry in local {
        let key = date(entry);
        if changed.contains(&key) && !theirs.contains_key(&key) {
            merged.push(entry.clone());
        }
    }
    Ok(merged)
}

fn merge_adjustments(
    base: &budget_core::Payment,
    local: &budget_core::Payment,
    remote: &budget_core::Payment,
    reviewed: bool,
) -> Result<budget_core::Payment, String> {
    let mut merged = remote.clone();
    macro_rules! field { ($($name:ident),+ $(,)?) => { $(
        if local.$name != base.$name {
            if !reviewed && remote.$name != base.$name && remote.$name != local.$name {
                return Err(concat!("Both devices changed adjustment ", stringify!($name), ". Review both versions.").into());
            }
            merged.$name = local.$name.clone();
        }
    )+ }; }
    field!(
        id,
        amount,
        description,
        start_date,
        frequency,
        freq_type,
        n_pays,
        end_date,
        image_path,
        flags,
        disabled,
        category,
        loan_amount,
        flag_value,
        grace_period_days
    );
    merged.opt = merge_dated(
        &base.opt,
        &local.opt,
        &remote.opt,
        |p| p.date,
        "balance checkpoints",
        reviewed,
    )?;
    merged.note = merge_dated(&base.note, &local.note, &remote.note, |p| p.date, "day notes", reviewed)?;
    merged.flag = merge_dated(&base.flag, &local.flag, &remote.flag, |p| p.date, "day flags", reviewed)?;
    merged.hilighting = merge_dated(
        &base.hilighting,
        &local.hilighting,
        &remote.hilighting,
        |p| p.date,
        "day highlights",
        reviewed,
    )?;
    Ok(merged)
}

/// Windows protects the complete offline document and session using the current user's DPAPI key.
#[cfg(all(test, windows))]
pub fn save_device(path: &Path, document: &SharedDocument) -> Result<(), String> {
    save_device_copies(&[path], document)
}
/// Writes the same protected document to each path, in order, stopping at the first failure. The
/// document is encoded and protected once however many copies are kept.
pub fn save_device_copies(paths: &[&Path], document: &SharedDocument) -> Result<(), String> {
    let bytes = Zeroizing::new(serde_json::to_vec(document).map_err(|_| "Unable to encode device state.")?);
    if bytes.len() > MAX_DEVICE_BYTES {
        return Err("Shared device cache exceeds the supported limit.".into());
    }
    let encrypted = protect(&bytes, false)?;
    for path in paths {
        write_protected_bytes(path, &encrypted, MAX_DEVICE_BYTES)
            .map_err(|e| format!("Changes could not be saved to this device: {e}"))?;
    }
    Ok(())
}
pub fn load_device(path: &Path) -> Result<SharedDocument, String> {
    let bytes = budget_core::bgt::read_limited(path, MAX_DEVICE_BYTES)
        .map_err(|e| format!("Unable to read the shared device cache: {e}"))?;
    let plaintext = Zeroizing::new(protect(&bytes, true)?);
    let mut doc: SharedDocument =
        serde_json::from_slice(&plaintext).map_err(|_| "The shared device cache is damaged.")?;
    validate_device(&mut doc)?;
    Ok(doc)
}
fn validate_device(doc: &mut SharedDocument) -> Result<(), String> {
    const INVALID: &str =
        "The saved household or its pending changes are inconsistent. The protected copy was left untouched.";
    let id = &doc.working.id;
    validate_budget_id(id)?;
    doc.connection.server = normalize_server(&doc.connection.server)?;
    let _key = Zeroizing::new(key_bytes(&doc.recovery_key)?);
    if doc.revision == 0 || doc.revision >= 9_007_199_254_740_991 || id != &doc.baseline.id {
        return Err(INVALID.into());
    }
    for snapshot in [&doc.working, &doc.baseline] {
        budget_core::sharing::validate_snapshot(snapshot)?;
        household_today(&snapshot.time_zone)?;
    }
    let mut ids = BTreeSet::new();
    for (index, pending) in doc.pending.iter().enumerate() {
        if &pending.snapshot.id != id || pending.operation_id.is_empty() || !ids.insert(&pending.operation_id) {
            return Err(INVALID.into());
        }
        budget_core::sharing::validate_snapshot(&pending.snapshot)?;
        if let Some(body) = &pending.request {
            if index != 0
                || body["operationId"] != pending.operation_id
                || body["expectedRevision"] != doc.revision
            {
                return Err(INVALID.into());
            }
            let remote = Remote {
                id: id.clone(),
                name: pending.snapshot.name.clone(),
                revision: doc.revision + 1,
                payload: body["payload"].clone(),
                updated_at: String::new(),
                role: doc.role.clone(),
                summary: String::new(),
            };
            if unlock(&remote, &doc.recovery_key)? != pending.snapshot {
                return Err(INVALID.into());
            }
        }
    }
    if doc.pending.last().map_or(&doc.baseline, |p| &p.snapshot) != &doc.working {
        return Err(INVALID.into());
    }
    if let Some(remote) = &doc.conflict {
        // Nothing is waiting only when the service went back to an earlier version.
        if remote.id != *id || (doc.pending.is_empty() && !doc.rewound()) {
            return Err(INVALID.into());
        }
        unlock(remote, &doc.recovery_key)?;
    }
    Ok(())
}
#[cfg(windows)]
fn protect(bytes: &[u8], decrypt: bool) -> Result<Vec<u8>, String> {
    #[repr(C)]
    struct Blob {
        length: u32,
        data: *mut u8,
    }
    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const Blob,
            description: *const u16,
            entropy: *const Blob,
            reserved: *mut std::ffi::c_void,
            prompt: *mut std::ffi::c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *mut std::ffi::c_void,
            prompt: *mut std::ffi::c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }
    let input = Blob {
        length: u32::try_from(bytes.len()).map_err(|_| "Device cache too large.")?,
        data: bytes.as_ptr() as *mut u8,
    };
    let mut output = Blob {
        length: 0,
        data: std::ptr::null_mut(),
    };
    let ok = unsafe {
        if decrypt {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                1,
                &mut output,
            )
        } else {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                1,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err("Windows could not protect or unlock this device's shared-budget cache.".into());
    }
    if output.data.is_null() {
        return Err("Windows returned an empty protected record.".into());
    }
    // SAFETY: on success DPAPI returns a writable LocalAlloc buffer of exactly
    // this length. Clear its plaintext before releasing it with LocalFree.
    let buffer = unsafe { std::slice::from_raw_parts_mut(output.data, output.length as usize) };
    let result = buffer.to_vec();
    if decrypt {
        buffer.zeroize();
    }
    unsafe {
        LocalFree(output.data.cast());
    }
    Ok(result)
}
#[cfg(not(windows))]
fn protect(_bytes: &[u8], _decrypt: bool) -> Result<Vec<u8>, String> {
    Err("Secure native device storage is available on Windows.".into())
}

/// Protect an auxiliary recovery record with the same user-bound key as the device document.
pub fn save_protected<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let bytes =
        Zeroizing::new(serde_json::to_vec(value).map_err(|_| "Unable to encode protected recovery state.")?);
    if bytes.len() > MAX_DEVICE_BYTES {
        return Err("Protected recovery state exceeds the supported limit.".into());
    }
    let encrypted = protect(&bytes, false)?;
    write_protected_bytes(path, &encrypted, MAX_DEVICE_BYTES)
        .map_err(|e| format!("Unable to save protected recovery state: {e}"))
}
/// Check the actual encrypted length, including DPAPI overhead, before any filesystem mutation.
fn write_protected_bytes(path: &Path, encrypted: &[u8], limit: usize) -> Result<(), String> {
    if encrypted.len() > limit {
        return Err(
            "Protected device state exceeds the supported size limit. The previous cache has been kept unchanged."
                .into(),
        );
    }
    let parent = path.parent().ok_or("Invalid protected recovery location.")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("Unable to create protected recovery storage: {e}"))?;
    let temporary = parent.join(format!(".recovery-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| e.to_string())?;
        file.write_all(encrypted).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&temporary, path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}
pub fn load_protected<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let bytes = budget_core::bgt::read_limited(path, MAX_DEVICE_BYTES)
        .map_err(|e| format!("Unable to read protected recovery state: {e}"))?;
    let plaintext = Zeroizing::new(protect(&bytes, true)?);
    serde_json::from_slice(&plaintext).map_err(|_| "The protected recovery state is damaged.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Snapshot {
        serde_json::from_value(serde_json::from_str::<Value>(&budget_core::sharing::request_json(&json!({"action":"new","id":"94dc206f-8f43-4e28-941b-a9bd4c4847da","name":"Fixture","timeZone":"America/Halifax","today":20261029}).to_string())).unwrap()["result"].clone()).unwrap()
    }
    fn remote(s: &Snapshot, key: &str, revision: u64) -> Remote {
        Remote {
            id: s.id.clone(),
            name: s.name.clone(),
            revision,
            payload: seal(s, key, revision).unwrap(),
            updated_at: "fixture".into(),
            role: "owner".into(),
            summary: "Fixture".into(),
        }
    }
    fn connection() -> Connection {
        Connection {
            server: "http://127.0.0.1:8787".into(),
            token: "fixture-session".into(),
            user: User {
                id: "fixture".into(),
                username: "fixture".into(),
            },
        }
    }
    #[test]
    fn encryption_binds_key_budget_revision_and_detects_tampering() {
        let s = fixture();
        let key = generate_recovery_key();
        let mut r = remote(&s, &key, 1);
        assert_eq!(unlock(&r, &key).unwrap(), s);
        assert!(unlock(&r, &generate_recovery_key()).is_err());
        r.revision = 2;
        assert!(unlock(&r, &key).is_err());
        r.revision = 1;
        r.payload["data"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        assert!(unlock(&r, &key).is_err());
    }
    #[test]
    fn native_transport_rejects_insecure_or_credential_bearing_origins() {
        assert!(normalize_server("https://example.com").is_ok());
        assert!(normalize_server("http://127.0.0.1:8787").is_ok());
        for input in [
            "http://example.com",
            "https://user:password@example.com",
            "https://example.com/api",
            "https://example.com/?token=x",
        ] {
            assert!(normalize_server(input).is_err(), "{input}")
        }
    }
    #[test]
    fn sign_in_must_confirm_the_requested_account() {
        let mut response = json!({"user":{"id":"fixture","username":"case.test@example.invalid"}});
        assert!(verified_user(&response, "  Case.Test@EXAMPLE.invalid  ").is_ok());
        assert!(verified_user(&response, "someone@example.invalid").is_err());
        for bad_id in ["", "  ", "account\nother"] {
            response["user"]["id"] = json!(bad_id);
            assert!(verified_user(&response, "case.test@example.invalid").is_err());
        }
    }
    #[test]
    fn household_day_changes_at_local_midnight_across_offsets() {
        for (instant, date) in [
            ("2026-01-01T03:59:59Z", 20251231),
            ("2026-01-01T04:00:00Z", 20260101),
            ("2026-07-01T02:59:59Z", 20260630),
            ("2026-07-01T03:00:00Z", 20260701),
        ] {
            assert_eq!(
                household_day_at("America/Halifax", instant.parse().unwrap()).unwrap(),
                date
            );
        }
        assert!(household_today("Invalid/Time").is_err());
    }

    #[test]
    fn commit_requires_an_exact_receipt_for_the_queued_request() {
        let mut s = fixture();
        let key = generate_recovery_key();
        let mut doc = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        s.notes = "edited offline".into();
        doc.capture(s.clone()).unwrap();
        let body = doc.prepare().unwrap().unwrap();
        let mut reply = serde_json::to_value(remote(&s, &key, 2)).unwrap();
        reply["operationId"] = body["operationId"].clone();
        reply["payload"] = body["payload"].clone();
        assert!(confirmed_receipt(&s.id, &body, reply.clone()).is_ok());
        for (field, wrong) in [
            ("operationId", json!("other")),
            ("id", json!("other")),
            ("revision", json!(3)),
            ("payload", seal(&s, &key, 2).unwrap()),
        ] {
            let mut changed = reply.clone();
            changed[field] = wrong;
            assert!(confirmed_receipt(&s.id, &body, changed).is_err(), "{field}");
        }
        assert_eq!(doc.pending.len(), 1);
        assert_eq!(doc.prepare().unwrap(), Some(body));
    }

    #[test]
    fn saved_queue_and_working_copy_have_to_agree_before_syncing() {
        let mut s = fixture();
        let key = generate_recovery_key();
        let mut doc = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        s.notes = "edited offline".into();
        doc.capture(s.clone()).unwrap();
        doc.prepare().unwrap();
        s.notes = "second edit".into();
        doc.capture(s).unwrap();
        validate_device(&mut doc).unwrap();
        let mut changed = doc.clone();
        changed.pending[0].request.as_mut().unwrap()["expectedRevision"] = json!(9);
        assert!(validate_device(&mut changed).is_err());
        let mut changed = doc.clone();
        changed.pending[0].snapshot.notes.clear();
        assert!(validate_device(&mut changed).is_err());
        let mut changed = doc.clone();
        changed.working.notes.clear();
        assert!(validate_device(&mut changed).is_err());
        doc.pending[1].operation_id = doc.pending[0].operation_id.clone();
        assert!(validate_device(&mut doc).is_err());
    }

    #[test]
    fn server_origins_reject_parser_discarded_controls_and_empty_userinfo() {
        for input in [
            "https://exam\nple.com",
            "https://example.com\r",
            "\thttps://example.com",
            "https://example.com\0",
            "https://@example.com",
            "https:///example.com",
            "https:example.com",
        ] {
            assert!(normalize_server(input).is_err(), "unsafe server accepted: {input:?}");
        }
        assert_eq!(
            normalize_server(" HTTPS://Example.COM:443/ ").unwrap(),
            "https://example.com"
        );
        assert_eq!(
            normalize_server("HTTP://LOCALHOST:8787/").unwrap(),
            "http://localhost:8787"
        );
    }
    #[cfg(windows)]
    #[test]
    fn reopening_device_cache_retains_the_canonical_server_origin() {
        let s = fixture();
        let key = generate_recovery_key();
        let mut doc = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        // A previous application version could persist the unnormalized form.
        doc.connection.server = " HTTPS://Example.COM:443/ ".into();
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("target/shared-device-tests")
            .join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("state.enc");
        save_device(&path, &doc).unwrap();
        let reopened = load_device(&path).unwrap();
        assert_eq!(reopened.connection.server, "https://example.com");
        assert_eq!(reopened.working, doc.working);
    }
    #[test]
    fn pending_request_survives_serialization_and_later_edits_survive_ack() {
        let s = fixture();
        let key = generate_recovery_key();
        let mut d = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        let mut a = s.clone();
        a.notes = "first".into();
        d.capture(a.clone()).unwrap();
        let first = d.prepare().unwrap().unwrap();
        let mut b = a.clone();
        b.notes = "second".into();
        d.capture(b.clone()).unwrap();
        let mut d: SharedDocument = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(d.prepare().unwrap().unwrap(), first);
        d.acknowledge(remote(&a, &key, 2), first["operationId"].as_str().unwrap())
            .unwrap();
        assert_eq!(d.working, b);
        assert_eq!(d.pending.len(), 1);
        assert_eq!(d.prepare().unwrap().unwrap()["expectedRevision"], 2);
    }
    #[test]
    fn acknowledging_a_commit_accepts_amounts_json_does_not_read_back_bit_for_bit() {
        // An unrounded legacy amount that serde_json's default float parser read one ulp away; with
        // the float_roundtrip feature it must read back exactly, and acknowledging stays exact too.
        let amount = -107354.81379999999_f64;
        let read: f64 = serde_json::from_str(&serde_json::to_string(&amount).unwrap()).unwrap();
        assert_eq!(read.to_bits(), amount.to_bits(), "serde_json must read amounts back exactly (float_roundtrip)");
        let s = fixture(); let key = generate_recovery_key();
        let mut d = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        let mut edited = s.clone(); edited.adjustments.set_custom_amount(20261030, amount);
        d.capture(edited.clone()).unwrap();
        let request = d.prepare().unwrap().unwrap();
        // The service echoes the exact sealed payload in its receipt.
        let receipt = Remote { id: s.id.clone(), name: s.name.clone(), revision: 2, payload: request["payload"].clone(),
            updated_at: "fixture-2".into(), role: "owner".into(), summary: "Updated shared budget".into() };
        d.acknowledge(receipt, request["operationId"].as_str().unwrap()).unwrap();
        assert!(d.pending.is_empty()); assert_eq!(d.revision, 2);
        assert_eq!(d.working, edited); assert_eq!(d.baseline, edited);
        // The unchanged budget saved again queues nothing new.
        d.capture(edited).unwrap(); assert!(d.pending.is_empty());
    }
    #[test]
    fn an_unsyncable_snapshot_is_refused_before_changing_the_working_copy_or_pending_request() {
        let s = fixture();
        let key = generate_recovery_key();
        let mut document = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        let mut queued = s;
        queued.notes = "Already saved pending change".into();
        document.capture(queued).unwrap();
        document.prepare().unwrap();
        let before = serde_json::to_value(&document).unwrap();
        let mut too_large = document.working.clone();
        too_large.adjustments.note = (0..100)
            .map(|_| budget_core::model::Note {
                date: 20261029,
                note: "x".repeat(65536),
            })
            .collect();
        budget_core::sharing::validate_snapshot(&too_large).unwrap();
        assert!(document
            .capture(too_large)
            .unwrap_err()
            .contains("synchronization size limit"));
        assert_eq!(serde_json::to_value(&document).unwrap(), before);
    }
    #[cfg(windows)]
    #[test]
    fn protected_size_limit_refuses_before_replacing_or_creating_any_cache() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("target/shared-size-tests")
            .join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("cache.enc");
        let old = json!({"pending":["old generated fixture"]});
        save_protected(&path, &old).unwrap();
        let saved = std::fs::read(&path).unwrap();
        let next = json!({"pending":["x".repeat(2048)]});
        let encrypted = protect(&serde_json::to_vec(&next).unwrap(), false).unwrap();
        let limit = encrypted.len() - 1;
        assert!(write_protected_bytes(&path, &encrypted, limit)
            .unwrap_err()
            .contains("size limit"));
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        assert_eq!(load_protected::<Value>(&path).unwrap(), old);
        let never_created = dir.join("not-created/cache.enc");
        assert!(write_protected_bytes(&never_created, &encrypted, limit).is_err());
        assert!(!never_created.parent().unwrap().exists());
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "a refused cache leaves no temporary files"
        );
        write_protected_bytes(&path, &encrypted, encrypted.len()).unwrap();
        assert_eq!(
            load_protected::<Value>(&path).unwrap(),
            next,
            "the exact supported boundary remains readable"
        );
    }
    #[test]
    fn oversized_conflict_merge_preserves_the_unresolved_local_queue() {
        let base = fixture();
        let key = generate_recovery_key();
        let mut document = SharedDocument::open(connection(), key.clone(), remote(&base, &key, 1)).unwrap();
        let mut local = base.clone();
        let mut theirs = base.clone();
        local.adjustments.note = (0..50)
            .map(|_| budget_core::model::Note {
                date: 20261029,
                note: "a".repeat(65536),
            })
            .collect();
        theirs.adjustments.note = (0..50)
            .map(|_| budget_core::model::Note {
                date: 20261030,
                note: "b".repeat(65536),
            })
            .collect();
        document.capture(local.clone()).unwrap();
        document.receive(remote(&theirs, &key, 2)).unwrap();
        let operation = document.pending[0].operation_id.clone();
        assert!(document
            .resolve(true)
            .unwrap_err()
            .contains("synchronization size limit"));
        assert_eq!(document.working, local);
        assert_eq!(document.baseline, base);
        assert_eq!(document.pending.len(), 1);
        assert_eq!(document.pending[0].operation_id, operation);
        assert_eq!(document.revision, 1);
        assert_eq!(document.conflict.as_ref().unwrap().revision, 2);
    }
    #[test]
    fn remote_update_cannot_replace_pending_work() {
        let s = fixture();
        let key = generate_recovery_key();
        let mut d = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        let mut mine = s.clone();
        mine.notes = "mine".into();
        d.capture(mine.clone()).unwrap();
        let mut theirs = s.clone();
        theirs.name = "Theirs".into();
        assert!(!d.receive(remote(&theirs, &key, 2)).unwrap());
        assert_eq!(d.working, mine);
        d.resolve(true).unwrap();
        assert_eq!(d.working.notes, "mine");
        assert_eq!(d.working.name, "Theirs");
        assert_eq!(d.pending.len(), 1);
    }
    #[test]
    fn a_service_restored_from_a_backup_is_reviewed_and_never_silently_followed() {
        let s = fixture();
        let key = generate_recovery_key();
        let named = |name: &str, revision: u64, saved_at: &str| {
            let mut snapshot = s.clone();
            snapshot.name = name.into();
            Remote { updated_at: saved_at.into(), ..remote(&snapshot, &key, revision) }
        };
        let open = || SharedDocument::open(connection(), key.clone(), named("Newest", 3, "t3")).unwrap();
        // Behind, or the same number with other contents: both wait for a choice, with nothing unsent.
        for back in [named("Earlier", 2, "t2"), named("Someone else after the restore", 3, "t9")] {
            let mut d = open();
            assert!(!d.receive(back.clone()).unwrap());
            assert!(d.rewound() && d.pending.is_empty() && d.working.name == "Newest");
            assert!(d.prepare().unwrap().is_none());
            validate_device(&mut d.clone()).expect("the waiting review survives a restart");
            assert_eq!(d.discard_base().unwrap().name, back.name, "a discarded copy can bring back all of it");
            let mut whole = d.clone();
            whole.keep_whole().unwrap();
            assert_eq!((whole.revision, whole.working.name.as_str(), whole.pending.len()), (back.revision, "Newest", 1));
            let request = whole.prepare().unwrap().unwrap();
            assert_eq!(request["expectedRevision"], back.revision);
            assert_eq!(request["expectedUpdatedAt"], back.updated_at.as_str());
            d.resolve(false).unwrap();
            assert_eq!((d.revision, d.working.name.as_str(), d.pending.len()), (back.revision, back.name.as_str(), 0));
        }
        // The same contents saved at another moment need no review, but the sealed request is out of date.
        let mut d = open();
        let mut mine = d.working.clone();
        mine.notes = "mine".into();
        d.capture(mine).unwrap();
        d.prepare().unwrap();
        assert!(!d.receive(named("Newest", 3, "t8")).unwrap());
        assert!(d.conflict.is_none() && d.pending[0].request.is_none());
        assert_eq!(d.prepare().unwrap().unwrap()["expectedUpdatedAt"], "t8");
        d.abandon();
        assert!(d.pending.is_empty() && d.working == d.baseline);
    }
    #[test]
    fn an_edit_no_device_could_open_again_is_refused() {
        let s = fixture();
        let key = generate_recovery_key();
        let mut d = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        let mut wrong = s.clone();
        wrong.payments.push(SharedPayment { id: "fixture-payment".into(), payment: budget_core::Payment::new(10260101) });
        wrong.payments[0].payment.id = 1;
        wrong.payments[0].payment.description = "Rent".into();
        wrong.payments[0].payment.amount = -10.0;
        wrong.next_id = 2;
        let message = d.capture(wrong).unwrap_err();
        assert!(message.contains("Check the year"), "{message}");
        assert!(d.pending.is_empty() && d.working == s);
    }
    #[test]
    fn a_conflict_refuses_new_edits_but_not_a_save_with_nothing_new() {
        let s = fixture();
        let key = generate_recovery_key();
        let mut document = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        let mut mine = s.clone();
        mine.notes = "mine".into();
        document.capture(mine.clone()).unwrap();
        let mut theirs = s.clone();
        theirs.name = "Theirs".into();
        document.receive(remote(&theirs, &key, 2)).unwrap();
        document.capture(mine.clone()).unwrap();
        assert_eq!(document.pending.len(), 1);
        let mut later = mine;
        later.notes = "later".into();
        assert!(document.capture(later.clone()).is_err());
        assert_eq!(document.pending.len(), 1);
        document.capture_unresolved(later.clone()).unwrap();
        assert_eq!((document.pending.len(), &document.working), (2, &later));
        assert!(
            document.conflict.is_some() && document.prepare().unwrap().is_none(),
            "nothing is sent until the conflict is resolved"
        );
    }
    #[test]
    fn same_field_conflict_requires_review() {
        let s = fixture();
        let mut a = s.clone();
        a.notes = "a".into();
        let mut b = s.clone();
        b.notes = "b".into();
        assert!(merge_snapshots(&s, &a, &b, false).is_err());
        assert_eq!(merge_snapshots(&s, &a, &b, true).unwrap().notes, "a");
    }
    #[test]
    fn keeping_local_day_note_preserves_remote_day_balances_and_notes() {
        let base = fixture();
        let mut local = base.clone();
        let mut remote = base.clone();
        local.adjustments.set_note(20261029, Some("Local grocery note"));
        remote.adjustments.set_custom_amount(20261030, 1250.0);
        remote.adjustments.set_note(20261030, Some("Remote payday note"));
        let merged = merge_snapshots(&base, &local, &remote, true).unwrap();
        assert_eq!(
            merged.adjustments.get_note(20261029).as_deref(),
            Some("Local grocery note")
        );
        assert_eq!(
            merged.adjustments.get_note(20261030).as_deref(),
            Some("Remote payday note")
        );
        assert_eq!(merged.adjustments.option_by_date(20261030).unwrap().amount, 1250.0);
    }
    #[test]
    fn independent_balance_and_day_note_on_same_date_merge_without_review() {
        let base = fixture();
        let mut local = base.clone();
        let mut remote = base.clone();
        local.adjustments.set_note(20261029, Some("Local note"));
        remote.adjustments.set_custom_amount(20261029, 450.0);
        remote.adjustments.set_flag(20261029, '#');
        remote.adjustments.set_hilighting(20261029, 0x123456);
        let merged = merge_snapshots(&base, &local, &remote, false).unwrap();
        assert_eq!(merged.adjustments.get_note(20261029).as_deref(), Some("Local note"));
        assert_eq!(merged.adjustments.option_by_date(20261029).unwrap().amount, 450.0);
        assert_eq!(merged.adjustments.get_flag(20261029), '#');
        assert_eq!(merged.adjustments.get_hilighting(20261029), 0x123456);
    }
    #[test]
    fn date_metadata_merge_retains_deletions_duplicate_order_and_other_dates() {
        use budget_core::model::{Note, PaymentOption};
        let mut base = fixture();
        base.adjustments.opt = vec![
            PaymentOption {
                date: 20261029,
                amount: 100.0,
                deleted: false,
            },
            PaymentOption {
                date: 20261030,
                amount: 200.0,
                deleted: false,
            },
            PaymentOption {
                date: 20261029,
                amount: 300.0,
                deleted: false,
            },
        ];
        base.adjustments.note = vec![
            Note {
                date: 20261029,
                note: "first".into(),
            },
            Note {
                date: 20261030,
                note: "other date".into(),
            },
            Note {
                date: 20261029,
                note: "duplicate".into(),
            },
        ];
        let mut local = base.clone();
        let mut remote = base.clone();
        local.adjustments.note.retain(|n| n.date != 20261029);
        local.adjustments.opt[0].amount = 125.0;
        remote.adjustments.opt[1].amount = 250.0;
        remote.adjustments.note[1].note = "Remote other date".into();
        let merged = merge_snapshots(&base, &local, &remote, false).unwrap();
        assert_eq!(
            merged
                .adjustments
                .opt
                .iter()
                .map(|p| (p.date, p.amount))
                .collect::<Vec<_>>(),
            vec![(20261029, 125.0), (20261030, 250.0), (20261029, 300.0)]
        );
        assert_eq!(
            merged.adjustments.note,
            vec![Note {
                date: 20261030,
                note: "Remote other date".into()
            }]
        );
    }
    #[test]
    fn same_date_note_edit_versus_delete_requires_review_and_retains_other_dates() {
        let mut base = fixture();
        base.adjustments.set_note(20261029, Some("Original"));
        let mut local = base.clone();
        let mut remote = base.clone();
        local.adjustments.set_note(20261029, None);
        remote.adjustments.set_note(20261029, Some("Edited remotely"));
        remote.adjustments.set_note(20261030, Some("Keep this"));
        assert!(merge_snapshots(&base, &local, &remote, false).is_err());
        let merged = merge_snapshots(&base, &local, &remote, true).unwrap();
        assert!(merged.adjustments.get_note(20261029).is_none());
        assert_eq!(merged.adjustments.get_note(20261030).as_deref(), Some("Keep this"));
    }
    #[test]
    fn an_idle_poll_downloads_the_snapshot_only_when_the_revision_differs() {
        let id = "94dc206f-8f43-4e28-941b-a9bd4c4847da";
        let probe = |revision: u64| Ok(RevisionInfo { id: id.into(), revision, updated_at: "fixture".into() });
        assert!(!snapshot_needed(id, 3, "fixture", probe(3)).unwrap(), "the same revision needs no download");
        assert!(snapshot_needed(id, 3, "fixture", probe(4)).unwrap(), "a newer revision is downloaded");
        assert!(snapshot_needed(id, 3, "fixture", probe(2)).unwrap(), "an older revision is downloaded for review");
        assert!(snapshot_needed(id, 3, "before the restore", probe(3)).unwrap(), "the same number saved at another time is another version");
        let other = Ok(RevisionInfo { id: "0f7f4b52-5e2a-4b8c-9a39-2f4d2b8e7c11".into(), revision: 3, updated_at: "fixture".into() });
        assert!(snapshot_needed(id, 3, "fixture", other).unwrap(), "another household's revision proves nothing");
        let failed = |status: u16| Err(ServiceError { status, message: "fixture".into(), ..Default::default() });
        assert!(snapshot_needed(id, 3, "fixture", failed(404)).unwrap(), "a service without the route gets the full fetch");
        for status in [0, 401, 429, 500, 503] { assert_eq!(snapshot_needed(id, 3, "fixture", failed(status)).unwrap_err().status, status, "{status} is reported, not asked again"); }
    }
    /// Answers each connection in turn with the next fixture response and returns the request lines.
    fn fixture_service(responses: Vec<(&'static str, String)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || responses.into_iter().map(|(status, body)| {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut bytes = Vec::new(); let mut buffer = [0u8; 4096];
            while !bytes.windows(4).any(|v| v == b"\r\n\r\n") { let count = stream.read(&mut buffer).unwrap(); assert!(count > 0); bytes.extend_from_slice(&buffer[..count]); }
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            String::from_utf8_lossy(&bytes).lines().next().unwrap().to_string()
        }).collect());
        (origin, server)
    }
    #[test]
    fn remote_if_changed_asks_for_the_revision_first_and_falls_back_to_the_full_fetch() {
        let s = fixture(); let key = generate_recovery_key(); let id = s.id.clone();
        let revision = |n: u64| json!({"id": id, "revision": n, "updatedAt": "fixture"}).to_string();
        let full = serde_json::to_string(&remote(&s, &key, 4)).unwrap();
        let error = |code: &str| json!({"error": {"code": code, "message": "fixture refusal"}}).to_string();
        let (origin, server) = fixture_service(vec![
            ("200 OK", revision(3)),
            ("200 OK", revision(4)), ("200 OK", full.clone()),
            ("404 Not Found", error("not_found")), ("200 OK", full.clone()),
            ("200 OK", "[]".into()), ("200 OK", full.clone()),
            ("401 Unauthorized", error("unauthenticated")),
        ]);
        let mut connection = connection(); connection.server = origin;
        let api = Api::new(connection).unwrap();
        assert!(api.remote_if_changed(&id, 3, "fixture").unwrap().is_none(), "an unchanged household downloads nothing");
        assert_eq!(api.remote_if_changed(&id, 3, "fixture").unwrap().unwrap().revision, 4);
        assert_eq!(api.remote_if_changed(&id, 3, "fixture").unwrap().unwrap().revision, 4, "a service without the route still syncs");
        assert_eq!(api.remote_if_changed(&id, 3, "fixture").unwrap().unwrap().revision, 4, "an unreadable revision still syncs");
        assert_eq!(api.remote_if_changed(&id, 3, "fixture").unwrap_err().status, 401);
        let revision_line = format!("GET /api/budgets/{id}/revision HTTP/1.1"); let full_line = format!("GET /api/budgets/{id} HTTP/1.1");
        assert_eq!(server.join().unwrap(), vec![revision_line.clone(), revision_line.clone(), full_line.clone(), revision_line.clone(), full_line.clone(), revision_line.clone(), full_line, revision_line]);
    }
    #[test]
    #[ignore = "Run by the generated three-client HTTP integration fixture"]
    fn native_service_interoperation() {
        let server = std::env::var("BUDGET_TEST_ORIGIN").expect("isolated fixture server");
        assert!(
            server.starts_with("http://127.0.0.1:"),
            "fixture server must be loopback"
        );
        let id = std::env::var("BUDGET_TEST_ID").unwrap();
        let key = std::env::var("BUDGET_TEST_KEY").unwrap();
        let connection = Api::login(&server, "fixture-owner", "fixture-password-12345").unwrap();
        let api = Api::new(connection.clone()).unwrap();
        let remote = api.remote(&id).unwrap();
        let same = |remote: &Remote| {
            let probe = api.revision(&id).unwrap();
            assert_eq!(
                (probe.id.as_str(), probe.revision, probe.updated_at.as_str()),
                (remote.id.as_str(), remote.revision, remote.updated_at.as_str())
            );
        };
        same(&remote);
        assert!(api.remote_if_changed(&id, remote.revision, &remote.updated_at).unwrap().is_none());
        let mut document = SharedDocument::open(connection, key, remote).unwrap();
        assert!(document
            .working
            .payments
            .iter()
            .any(|p| p.payment.description == "Offline A groceries"));
        assert!(document
            .working
            .payments
            .iter()
            .any(|p| p.payment.description == "Online B pay"));
        let mut next = document.working.clone();
        next.notes = "Windows fixture edit".into();
        document.capture(next).unwrap();
        let request = document.prepare().unwrap().unwrap();
        let operation = request["operationId"].as_str().unwrap().to_string();
        let remote = api.commit(&id, request.clone()).unwrap();
        document.acknowledge(remote, &operation).unwrap();
        assert!(document.pending.is_empty());
        let repeated = api.commit(&id, request).unwrap();
        assert_eq!(repeated.revision, document.revision);
        assert_eq!(
            unlock(&api.remote(&id).unwrap(), &document.recovery_key).unwrap().notes,
            "Windows fixture edit"
        );
        let latest = api.remote(&id).unwrap();
        same(&latest);
        assert_eq!(latest.revision, document.revision);
        assert!(api.remote_if_changed(&id, document.revision, &document.last_sync).unwrap().is_none());
        assert_eq!(
            api.remote_if_changed(&id, document.revision - 1, &document.last_sync).unwrap().unwrap().revision,
            document.revision
        );
    }
    #[test]
    fn passcode_wrap_unlock_round_trip_returns_the_exact_key() {
        let s = fixture();
        let key = generate_recovery_key();
        let slot = wrap_key_with_passcode(&key, "copper river lantern", &s.id).unwrap();
        assert_eq!(unlock_with_passcode(&slot, "copper river lantern", &s.id).unwrap(), key);
        assert!(unlock_with_passcode(&slot, "copper river latern", &s.id)
            .unwrap_err()
            .contains("incorrect passcode"));
        assert!(
            wrap_key_with_passcode(&key, "12345678", &s.id).is_err(),
            "policy is checked before any upload"
        );
        // The unwrapped text opens the household exactly like the original key does.
        let document = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        assert_eq!(document.recovery_key, key);
    }
    #[cfg(windows)]
    #[test]
    fn device_cache_is_protected_and_reopens() {
        let s = fixture();
        let key = generate_recovery_key();
        let d = SharedDocument::open(connection(), key.clone(), remote(&s, &key, 1)).unwrap();
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("target/shared-device-tests")
            .join(uuid::Uuid::new_v4().to_string());
        let path = dir.join("state.enc");
        save_device(&path, &d).unwrap();
        assert_eq!(load_device(&path).unwrap().working, s);
        assert!(!String::from_utf8_lossy(&std::fs::read(&path).unwrap()).contains("fixture-session"));
        save_device(&path, &d).unwrap();
    }
}
