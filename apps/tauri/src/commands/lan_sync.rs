//! Native Wi-Fi transport. A desktop hub serves up to `MAX_PEERS` paired
//! native clients, each with its own key. Clients exchange durable outbox
//! pages using the existing database replay rules; the hub forwards a peer's
//! page to the hub's other peers.
#[cfg(desktop)]
use std::sync::Weak;
use std::sync::{Arc, Mutex};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde::{Deserialize, Serialize};
use wealthfolio_core::{
    events::DomainEvent,
    secrets::{LAN_SYNC_CONFIG_KEY, SYNC_IDENTITY_KEY},
    sync::SNAPSHOT_SCHEMA_VERSION,
};
use wealthfolio_device_sync::{
    crypto,
    lan::{self, Action, Event, Invitation, Reply},
};

use crate::{context::ServiceContext, profiles::ProfileAccess};

const DEFAULT_PORT: u16 = 18457;
const BOOTSTRAP_ACK_SETTING: &str = "lan_sync.pending_bootstrap_ack";
/// A desktop hub shares its portfolio with at most this many paired devices.
const MAX_PEERS: usize = 3;

/// One paired client. Each peer carries its own key, so revoking or losing
/// one device never affects the others.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Peer {
    device_id: Option<String>,
    key: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    invitation: Invitation,
    device_id: String,
    #[serde(default)]
    peers: Vec<Peer>,
    /// Single-peer field from the first Wi-Fi sync build. Migrated into
    /// `peers` on load for hosts, then left empty.
    #[serde(default)]
    peer_id: Option<String>,
    host: bool,
}

#[derive(Default)]
pub struct LanRuntime {
    listener: tokio::sync::Mutex<Option<Listener>>,
    status: Mutex<(Option<String>, Option<String>)>,
}

struct Listener {
    cancel: tokio_util::sync::CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl LanRuntime {
    pub async fn stop(&self) {
        if let Some(mut listener) = self.listener.lock().await.take() {
            listener.cancel.cancel();
            if tokio::time::timeout(std::time::Duration::from_secs(3), &mut listener.task)
                .await
                .is_err()
            {
                listener.task.abort();
                let _ = listener.task.await;
            }
        }
    }

    fn record(&self, result: &Result<(), String>) {
        if let Ok(mut status) = self.status.lock() {
            match result {
                Ok(()) => {
                    status.0 = Some(chrono::Utc::now().to_rfc3339());
                    status.1 = None;
                }
                Err(error) => status.1 = Some(error.clone()),
            }
        }
    }
}

/// A device that completed its bootstrap on the hub.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanPeerStatus {
    device_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanStatus {
    role: Option<&'static str>,
    listening: bool,
    address: Option<String>,
    paired: bool,
    ready: bool,
    last_sync_at: Option<String>,
    error: Option<String>,
    /// Devices paired with this hub; empty for clients.
    peers: Vec<LanPeerStatus>,
    /// How many devices a hub can pair; the UI caps the add-device flow at
    /// this many claimed peers.
    max_peers: usize,
}

fn load(context: &ServiceContext) -> Result<Option<Config>, String> {
    context
        .secret_store
        .get_secret(LAN_SYNC_CONFIG_KEY)
        .map_err(|_| "Could not read LAN pairing".to_string())?
        .map(|value| {
            let mut config: Config = serde_json::from_str(&value)
                .map_err(|_| "Invalid stored LAN pairing".to_string())?;
            // Invitations describe the running build. Persistent pairing keys
            // survive app updates; every request verifies the actual peer build.
            config.invitation.app_version = env!("CARGO_PKG_VERSION").into();
            config.invitation.schema_version = SNAPSHOT_SCHEMA_VERSION;
            if config.host && config.peers.is_empty() {
                if let Some(device_id) = config.peer_id.take() {
                    // The first build authenticated its single peer with the
                    // invitation key.
                    config.peers.push(Peer {
                        device_id: Some(device_id),
                        key: config.invitation.key.clone(),
                    });
                }
            }
            Ok(config)
        })
        .transpose()
}

fn save(context: &ServiceContext, config: &Config) -> Result<(), String> {
    let value = serde_json::to_string(config).map_err(|_| "Could not encode LAN pairing")?;
    context
        .secret_store
        .set_secret(LAN_SYNC_CONFIG_KEY, &value)
        .map_err(|_| "Could not save LAN pairing".into())
}

/// Returns an invitation for the newest not-yet-claimed peer, creating one
/// while the hub has room. Each invitation carries that peer's own key. The
/// caller persists `config` afterwards.
fn current_invitation(config: &mut Config) -> Result<String, String> {
    if let Some(peer) = config
        .peers
        .iter()
        .rev()
        .find(|peer| peer.device_id.is_none())
    {
        let mut invitation = config.invitation.clone();
        invitation.key = peer.key.clone();
        return invitation.encode();
    }
    if config.peers.len() >= MAX_PEERS {
        return Err(format!(
            "At most {MAX_PEERS} devices can pair with this desktop"
        ));
    }
    let key = crypto::generate_root_key();
    config.peers.push(Peer {
        device_id: None,
        key: key.clone(),
    });
    let mut invitation = config.invitation.clone();
    invitation.key = key;
    invitation.encode()
}

fn local_only(context: &ServiceContext) -> Result<(), String> {
    if !context.is_active() {
        return Err("PROFILE_LOCKED".into());
    }
    if context
        .secret_store
        .get_secret(SYNC_IDENTITY_KEY)
        .map_err(|_| "Could not inspect sync identity")?
        .is_some()
    {
        return Err("Disconnect Connect device sync before enabling Wi-Fi sync".into());
    }
    Ok(())
}

fn changed(context: &ServiceContext) {
    context
        .domain_event_sink
        .emit(DomainEvent::device_sync_pull_complete());
}

/// Pending outbox rows as wire events. `exclude_device_id` drops rows the
/// given device originated (LAN forwards), so a hub never echoes a peer's own
/// events back to it. Clients pass `None`.
async fn pending(
    context: &ServiceContext,
    exclude_device_id: Option<&str>,
) -> Result<Vec<Event>, String> {
    let repository = context.app_sync_repository();
    let exclude = exclude_device_id.map(str::to_string);
    let rows = tokio::task::spawn_blocking(move || {
        repository.list_lan_pending_outbox(exclude.as_deref(), lan::MAX_PAGE_EVENTS as i64)
    })
    .await
    .map_err(|_| "Could not read pending changes")?
    .map_err(|_| "Could not read pending changes")?;
    let mut events = Vec::new();
    let mut size = 0;
    for row in rows {
        let event = Event::from_outbox(row)?;
        let bytes = serde_json::to_vec(&event)
            .map_err(|_| "Invalid pending change")?
            .len();
        if size + bytes > lan::MAX_PAGE_BYTES {
            if events.is_empty() {
                return Err("A change exceeds the Wi-Fi page size limit".into());
            }
            break;
        }
        size += bytes;
        events.push(event);
    }
    Ok(events)
}

async fn apply(context: &ServiceContext, events: Vec<Event>) -> Result<usize, String> {
    if events.len() > lan::MAX_PAGE_EVENTS {
        return Err("Too many events in a page".into());
    }
    let mut rows = Vec::with_capacity(events.len());
    for event in events {
        event.validate()?;
        rows.push((
            event.entity,
            event.entity_id,
            event.op,
            event.event_id,
            event.client_timestamp,
            0,
            event.payload,
        ));
    }
    context
        .app_sync_repository()
        .apply_lan_events_batch(rows)
        .await
        .map_err(|_| "A page could not be applied. Its changes remain pending.".into())
}

async fn acknowledge(context: &ServiceContext, ids: Vec<String>) -> Result<(), String> {
    for id in &ids {
        uuid::Uuid::parse_str(id).map_err(|_| "Invalid acknowledgement")?;
    }
    // SQLite variable limits also apply to the initial snapshot boundary.
    for chunk in ids.chunks(400) {
        context
            .app_sync_repository()
            .mark_outbox_sent(chunk.to_vec())
            .await
            .map_err(|_| "Could not save acknowledgement")?;
    }
    Ok(())
}

#[cfg(desktop)]
async fn ensure_listener(context: &Arc<ServiceContext>, config: &Config) -> Result<(), String> {
    let mut slot = context.lan_sync.listener.lock().await;
    if slot
        .as_ref()
        .is_some_and(|listener| !listener.task.is_finished())
    {
        return Ok(());
    }
    let address = config.invitation.address;
    lan::validate_address(&address)?;
    let listener = tokio::net::TcpListener::bind(address).await.map_err(|_| {
        "Could not listen on this Wi-Fi address. Check the address and port.".to_string()
    })?;
    let cancel = tokio_util::sync::CancellationToken::new();
    let shutdown = cancel.clone();
    let weak = Arc::downgrade(context);
    let task = tokio::spawn(async move {
        let router = axum::Router::new()
            .route("/v1/exchange", axum::routing::post(handle_request))
            .layer(axum::extract::DefaultBodyLimit::max(lan::MAX_WIRE_BYTES))
            .with_state(weak);
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await;
    });
    *slot = Some(Listener { cancel, task });
    Ok(())
}

#[cfg(mobile)]
async fn ensure_listener(_context: &Arc<ServiceContext>, _config: &Config) -> Result<(), String> {
    Err("Host Wi-Fi sync from the desktop application".into())
}

#[cfg(desktop)]
async fn handle_request(
    axum::extract::State(weak): axum::extract::State<Weak<ServiceContext>>,
    body: String,
) -> Result<String, axum::http::StatusCode> {
    // The listener owns only a Weak context, so locking or switching profiles
    // does not leave a live financial database exposed on the network.
    let context = weak
        .upgrade()
        .ok_or(axum::http::StatusCode::SERVICE_UNAVAILABLE)?;
    let result = receive(&context, &body).await;
    context
        .lan_sync
        .record(&result.as_ref().map(|_| ()).map_err(Clone::clone));
    result.map_err(|_| axum::http::StatusCode::BAD_REQUEST)
}

#[cfg(desktop)]
async fn receive(context: &Arc<ServiceContext>, body: &str) -> Result<String, String> {
    let _guard = context.sync_lifecycle.lock().await;
    local_only(context)?;
    let mut config = load(context)?.ok_or("Wi-Fi sync is disabled")?;
    if !config.host {
        return Err("This device is not a Wi-Fi host".into());
    }
    // Each peer has its own key, so the sealed body is authenticated by
    // trying the peer keys; authentication stays inside the ciphertext.
    let mut matched: Option<(lan::Request, usize)> = None;
    for (index, peer) in config.peers.iter().enumerate() {
        if let Ok(request) = lan::open::<lan::Request>(body, &peer.key) {
            matched = Some((request, index));
            break;
        }
    }
    let (request, peer_index) = matched.ok_or("Invalid pairing")?;
    let peer_key = config.peers[peer_index].key.clone();
    if request.app_version != env!("CARGO_PKG_VERSION")
        || request.schema_version != SNAPSHOT_SCHEMA_VERSION
    {
        return Err("Both devices must run the same app version".into());
    }
    uuid::Uuid::parse_str(&request.request_id).map_err(|_| "Invalid request identifier")?;
    uuid::Uuid::parse_str(&request.device_id).map_err(|_| "Invalid device identifier")?;
    if request.pairing_id != config.invitation.pairing_id || request.device_id == config.device_id {
        return Err("Invalid pairing".into());
    }
    let mut claimed = false;
    {
        let peer = &mut config.peers[peer_index];
        match &peer.device_id {
            Some(device_id) if *device_id != request.device_id => {
                return Err("Invalid pairing".into());
            }
            Some(_) => {}
            None => {
                if !matches!(request.action, Action::Bootstrap) {
                    return Err("Bootstrap required".into());
                }
                peer.device_id = Some(request.device_id.clone());
                claimed = true;
            }
        }
    }
    if claimed {
        save(context, &config)?;
    }
    let reply = match request.action {
        Action::Bootstrap => {
            let (image, event_ids) = context
                .app_sync_repository()
                .export_snapshot_with_outbox(Vec::new())
                .await
                .map_err(|_| "Could not prepare initial portfolio")?;
            let blob = wealthfolio_device_sync::snapshot::encode(&image, &peer_key, 1)?;
            Reply::Snapshot {
                blob: BASE64.encode(blob),
                event_ids,
            }
        }
        Action::Exchange { events } => {
            let accepted = events.iter().map(|e| e.event_id.clone()).collect();
            let mut forward = Vec::with_capacity(events.len());
            for event in &events {
                event.validate()?;
                forward.push((
                    event.entity,
                    event.entity_id.clone(),
                    event.op,
                    event.event_id.clone(),
                    event.client_timestamp.clone(),
                    0,
                    event.payload.clone(),
                ));
            }
            if apply(context, events).await? > 0 {
                changed(context);
            }
            // Fan the page out only when another claimed peer exists to
            // receive it; a later peer bootstraps from a snapshot that
            // already contains these changes. The echoed rows keep the
            // sender's timestamps and payloads and carry the sender's device
            // id, so no page ever sends a peer its own events back; receiving
            // peers replay them under the same last-writer-wins rules.
            let has_other_peers = config.peers.iter().any(|peer| {
                peer.device_id
                    .as_deref()
                    .is_some_and(|id| id != request.device_id)
            });
            if !forward.is_empty() && has_other_peers {
                context
                    .app_sync_repository()
                    .enqueue_lan_forward_events(forward, request.device_id.clone())
                    .await
                    .map_err(|_| "Could not queue changes for the other devices")?;
            }
            Reply::Events {
                accepted,
                events: pending(context, Some(&request.device_id)).await?,
            }
        }
        Action::Acknowledge { event_ids } => {
            for id in &event_ids {
                uuid::Uuid::parse_str(id).map_err(|_| "Invalid acknowledgement")?;
            }
            // Per-peer: a forwarded row leaves the outbox only once every
            // claimed peer acked it. A single shared "sent" flag let the first
            // ack drop the page before the remaining peers saw it.
            let claimed: Vec<String> = config
                .peers
                .iter()
                .filter_map(|peer| peer.device_id.clone())
                .collect();
            context
                .app_sync_repository()
                .record_lan_peer_acks(request.device_id.clone(), event_ids, claimed)
                .await
                .map_err(|_| "Could not save acknowledgement")?;
            Reply::Acknowledged
        }
    };
    if !context.is_active() {
        return Err("PROFILE_LOCKED".into());
    }
    lan::seal(
        &lan::Response {
            pairing_id: request.pairing_id,
            request_id: request.request_id,
            device_id: config.device_id,
            reply,
        },
        &peer_key,
    )
}

async fn bootstrap(context: &Arc<ServiceContext>, config: &Config) -> Result<(), String> {
    if !context
        .app_sync_repository()
        .needs_bootstrap(&config.device_id)
        .map_err(|_| "Could not inspect initial sync")?
    {
        return finish_bootstrap_ack(context, config).await;
    }
    let summary = context
        .app_sync_repository()
        .get_local_sync_overwrite_risk_summary()
        .map_err(|_| "Could not inspect local portfolio")?;
    if summary.total_rows != 0 {
        return Err(
            "Join Wi-Fi sync using an empty profile. Your current portfolio has been kept.".into(),
        );
    }
    let reply = lan::call(&config.invitation, &config.device_id, Action::Bootstrap).await?;
    let Reply::Snapshot { blob, event_ids } = reply else {
        return Err("Expected an initial portfolio".into());
    };
    // Persist the precise exported boundary before committing the snapshot.
    // After a crash/lost ACK, retry that boundary rather than acknowledging
    // newer desktop writes or restoring over later mobile edits.
    let ack = serde_json::to_string(&(config.invitation.pairing_id.clone(), event_ids))
        .map_err(|_| "Invalid bootstrap acknowledgement")?;
    context
        .settings_service()
        .set_setting_value(BOOTSTRAP_ACK_SETTING, &ack)
        .await
        .map_err(|_| "Could not save bootstrap acknowledgement")?;
    let bytes = BASE64
        .decode(blob)
        .map_err(|_| "Invalid initial portfolio")?;
    let image = wealthfolio_device_sync::snapshot::decode(&bytes, &config.invitation.key, 1)?;
    if !context.is_active() {
        return Err("PROFILE_LOCKED".into());
    }
    // The existing restore importer copies only allowlisted sync tables and
    // records bootstrap completion atomically; it does not replace the live DB.
    let scratch =
        wealthfolio_storage_sqlite::db::profile_scratch_dir(&context.data_root.to_string_lossy())
            .map_err(|_| "Could not create private staging directory")?;
    let path = scratch.join(format!("wf_snapshot_lan_{}.db", uuid::Uuid::new_v4()));
    std::fs::write(&path, image).map_err(|_| "Could not stage initial portfolio")?;
    let result = context
        .app_sync_repository()
        .restore_lan_snapshot_from_file(
            path.to_string_lossy().into_owned(),
            config.device_id.clone(),
        )
        .await
        .map_err(|_| {
            "Could not import initial portfolio. An empty profile is required.".to_string()
        });
    let _ = std::fs::remove_file(path);
    result?;
    changed(context);
    finish_bootstrap_ack(context, config).await
}

async fn finish_bootstrap_ack(context: &ServiceContext, config: &Config) -> Result<(), String> {
    let value = context
        .settings_service()
        .get_setting_value(BOOTSTRAP_ACK_SETTING)
        .map_err(|_| "Could not read bootstrap acknowledgement")?;
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    let (pairing_id, event_ids): (String, Vec<String>) =
        serde_json::from_str(&value).map_err(|_| "Invalid saved bootstrap acknowledgement")?;
    if pairing_id != config.invitation.pairing_id {
        return Err("Bootstrap pairing changed".into());
    }
    let reply = lan::call(
        &config.invitation,
        &config.device_id,
        Action::Acknowledge { event_ids },
    )
    .await?;
    if !matches!(reply, Reply::Acknowledged) {
        return Err("Expected bootstrap acknowledgement".into());
    }
    context
        .settings_service()
        .set_setting_value(BOOTSTRAP_ACK_SETTING, "")
        .await
        .map_err(|_| "Could not finish bootstrap acknowledgement")?;
    Ok(())
}

async fn cycle(context: &Arc<ServiceContext>, config: &Config) -> Result<(), String> {
    bootstrap(context, config).await?;
    // Drain pages fairly, with a bounded cycle. Remaining pages continue at the
    // next foreground tick; failed pages remain in the transactional outbox.
    for _ in 0..20 {
        local_only(context)?;
        let outgoing = pending(context, None).await?;
        let expected: Vec<_> = outgoing
            .iter()
            .map(|event| event.event_id.clone())
            .collect();
        let reply = lan::call(
            &config.invitation,
            &config.device_id,
            Action::Exchange { events: outgoing },
        )
        .await?;
        let Reply::Events { accepted, events } = reply else {
            return Err("Expected a sync page".into());
        };
        if accepted != expected {
            return Err("Unexpected sync acknowledgement".into());
        }
        let incoming: Vec<_> = events.iter().map(|event| event.event_id.clone()).collect();
        local_only(context)?;
        if apply(context, events).await? > 0 {
            changed(context);
        }
        acknowledge(context, accepted.clone()).await?;
        if !incoming.is_empty() {
            let reply = lan::call(
                &config.invitation,
                &config.device_id,
                Action::Acknowledge {
                    event_ids: incoming.clone(),
                },
            )
            .await?;
            if !matches!(reply, Reply::Acknowledged) {
                return Err("Expected a sync acknowledgement".into());
            }
        }
        if accepted.is_empty() && incoming.is_empty() {
            break;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn lan_sync_status(state: ProfileAccess) -> Result<LanStatus, String> {
    let context = state.context()?;
    let config = load(&context)?;
    let listening = context
        .lan_sync
        .listener
        .lock()
        .await
        .as_ref()
        .is_some_and(|l| !l.task.is_finished());
    let (last_sync_at, error) = context
        .lan_sync
        .status
        .lock()
        .map_err(|_| "LAN status unavailable")?
        .clone();
    let ready = match &config {
        Some(config) if !config.host => !context
            .app_sync_repository()
            .needs_bootstrap(&config.device_id)
            .map_err(|_| "Could not inspect initial sync")?,
        Some(_) => true,
        None => false,
    };
    Ok(LanStatus {
        role: config
            .as_ref()
            .map(|c| if c.host { "host" } else { "client" }),
        listening,
        address: config.as_ref().map(|c| c.invitation.address.to_string()),
        paired: config
            .as_ref()
            .is_some_and(|c| !c.host || c.peers.iter().any(|peer| peer.device_id.is_some())),
        ready,
        last_sync_at,
        error,
        peers: config
            .as_ref()
            .map(|c| {
                c.peers
                    .iter()
                    .filter_map(|peer| {
                        peer.device_id.as_ref().map(|device_id| LanPeerStatus {
                            device_id: device_id.clone(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
        max_peers: MAX_PEERS,
    })
}

/// Starts (or restarts) the hub and returns an invitation for one more
/// device. `None` means every slot is claimed: the hub still serves its
/// paired devices, there is simply no new invitation to show.
#[tauri::command]
pub async fn lan_sync_host(
    address: Option<String>,
    state: ProfileAccess,
) -> Result<Option<String>, String> {
    if cfg!(mobile) {
        return Err("Host Wi-Fi sync from the desktop application".into());
    }
    let context = state.context()?;
    let _connect = state.connect_guard()?;
    let _guard = context.sync_lifecycle.lock().await;
    local_only(&context)?;
    let mut config = if let Some(config) = load(&context)? {
        if !config.host {
            return Err("Disconnect the current Wi-Fi pairing first".into());
        }
        config
    } else {
        let ip = local_ip_address::local_ip().map_err(|_| "Wi-Fi address unavailable")?;
        let std::net::IpAddr::V4(ip) = ip else {
            return Err("An IPv4 Wi-Fi address is required".into());
        };
        Config {
            invitation: Invitation {
                address: std::net::SocketAddrV4::new(ip, DEFAULT_PORT),
                pairing_id: uuid::Uuid::new_v4().to_string(),
                host_id: uuid::Uuid::new_v4().to_string(),
                key: crypto::generate_root_key(),
                schema_version: SNAPSHOT_SCHEMA_VERSION,
                app_version: env!("CARGO_PKG_VERSION").into(),
            },
            device_id: String::new(),
            peers: Vec::new(),
            peer_id: None,
            host: true,
        }
    };
    config.device_id = config.invitation.host_id.clone();
    if let Some(address) = address.filter(|a| !a.trim().is_empty()) {
        let parsed = address.parse().map_err(|_| "Invalid Wi-Fi address:port")?;
        lan::validate_address(&parsed)?;
        if parsed != config.invitation.address {
            context.lan_sync.stop().await;
        }
        config.invitation.address = parsed;
    }
    config.invitation.validate()?;
    ensure_listener(&context, &config).await?;
    let has_open_slot =
        config.peers.len() < MAX_PEERS || config.peers.iter().any(|peer| peer.device_id.is_none());
    if !has_open_slot {
        return Ok(None);
    }
    let invitation = current_invitation(&mut config)?;
    save(&context, &config)?;
    Ok(Some(invitation))
}

/// Shows an invitation for one more device. A not-yet-claimed invitation is
/// replaced, matching the single-invitation screen; claimed devices stay.
#[tauri::command]
pub async fn lan_sync_invite(state: ProfileAccess) -> Result<String, String> {
    if cfg!(mobile) {
        return Err("Host Wi-Fi sync from the desktop application".into());
    }
    let context = state.context()?;
    let _connect = state.connect_guard()?;
    let _guard = context.sync_lifecycle.lock().await;
    local_only(&context)?;
    let mut config = load(&context)?
        .filter(|config| config.host)
        .ok_or("Pair a desktop first")?;
    config.peers.retain(|peer| peer.device_id.is_some());
    let invitation = current_invitation(&mut config)?;
    save(&context, &config)?;
    Ok(invitation)
}

/// Revokes one paired device. The device keeps its data, but its next sync is
/// rejected and it must re-join with a fresh invitation.
#[tauri::command]
pub async fn lan_sync_revoke_peer(device_id: String, state: ProfileAccess) -> Result<(), String> {
    let context = state.context()?;
    let _connect = state.connect_guard()?;
    let _guard = context.sync_lifecycle.lock().await;
    local_only(&context)?;
    uuid::Uuid::parse_str(&device_id).map_err(|_| "Invalid device identifier")?;
    let mut config = load(&context)?.ok_or("Pair a desktop first")?;
    let before = config.peers.len();
    config
        .peers
        .retain(|peer| peer.device_id.as_deref() != Some(device_id.as_str()));
    if config.peers.len() == before {
        return Err("This device is not paired over Wi-Fi".into());
    }
    // The revoked peer can no longer ack. Drop its acks so they cannot
    // accumulate, and flip rows the remaining peers already acked instead of
    // holding them for a peer that will never come back.
    let remaining: Vec<String> = config
        .peers
        .iter()
        .filter_map(|peer| peer.device_id.clone())
        .collect();
    context
        .app_sync_repository()
        .remove_lan_peer_acks(device_id, remaining)
        .await
        .map_err(|_| "Could not clean up Wi-Fi acknowledgements")?;
    save(&context, &config)
}

#[tauri::command]
pub async fn lan_sync_join(invitation: String, state: ProfileAccess) -> Result<(), String> {
    let context = state.context()?;
    let _connect = state.connect_guard()?;
    let _guard = context.sync_lifecycle.lock().await;
    local_only(&context)?;
    let invitation = Invitation::decode(&invitation)?;
    if load(&context)?.is_some() {
        return Err("Disconnect the current Wi-Fi pairing first".into());
    }
    if context
        .app_sync_repository()
        .get_local_sync_overwrite_risk_summary()
        .map_err(|_| "Could not inspect local portfolio")?
        .total_rows
        != 0
    {
        return Err(
            "Join Wi-Fi sync using an empty profile. Your current portfolio has been kept.".into(),
        );
    }
    let config = Config {
        peer_id: Some(invitation.host_id.clone()),
        invitation,
        device_id: uuid::Uuid::new_v4().to_string(),
        peers: Vec::new(),
        host: false,
    };
    save(&context, &config)?;
    let result = cycle(&context, &config).await;
    context.lan_sync.record(&result);
    result
}

#[tauri::command]
pub async fn lan_sync_tick(state: ProfileAccess) -> Result<(), String> {
    let context = state.context()?;
    let _connect = state.connect_guard()?;
    // Foreground/resume signals may overlap. Do not queue duplicate cycles.
    let Ok(_guard) = context.sync_lifecycle.try_lock() else {
        return Ok(());
    };
    let Some(config) = load(&context)? else {
        return Ok(());
    };
    local_only(&context)?;
    let result = if config.host {
        ensure_listener(&context, &config).await
    } else {
        cycle(&context, &config).await
    };
    // Hosting without an exchange is not a successful data synchronization.
    if !config.host || result.is_err() {
        context.lan_sync.record(&result);
    }
    result
}

#[tauri::command]
pub async fn lan_sync_update_address(address: String, state: ProfileAccess) -> Result<(), String> {
    let context = state.context()?;
    let _guard = context.sync_lifecycle.lock().await;
    local_only(&context)?;
    let mut config = load(&context)?.ok_or("Pair a desktop first")?;
    if config.host {
        return Err("Change the host address using Start Wi-Fi sync".into());
    }
    let address = address.parse().map_err(|_| "Invalid Wi-Fi address:port")?;
    lan::validate_address(&address)?;
    config.invitation.address = address;
    save(&context, &config)
}

#[tauri::command]
pub async fn lan_sync_disconnect(state: ProfileAccess) -> Result<(), String> {
    let context = state.context()?;
    let _guard = context.sync_lifecycle.lock().await;
    context.lan_sync.stop().await;
    context
        .secret_store
        .delete_secret(LAN_SYNC_CONFIG_KEY)
        .map_err(|_| "Could not remove LAN pairing")?;
    context
        .settings_service()
        .set_setting_value(BOOTSTRAP_ACK_SETTING, "")
        .await
        .map_err(|_| "Could not clear bootstrap acknowledgement")?;
    if let Ok(mut status) = context.lan_sync.status.lock() {
        *status = (None, None);
    }
    Ok(())
}

#[cfg(all(test, desktop))]
mod tests;
