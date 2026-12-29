// Modul Player List: daftar pemain online (nama tampilan berwarna + ping + hash skin Mojang) ke tab Pemain aplikasi,
// serta inisialisasi Storage quick-action (global & per-server) untuk dialog kartu pemain.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use azalea::prelude::*;
use azalea::protocol::packets::game::ClientboundGamePacket;
use serde_json::{json, Value};

use super::{Def, Setting};
use crate::{settings, storage};

const ID: &str = "playerlist";

static PLAYERS: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);
static LISTED: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
static LAST: Mutex<Option<Instant>> = Mutex::new(None);
static PENDING: AtomicBool = AtomicBool::new(false);
static STORAGE_READY: AtomicBool = AtomicBool::new(false);
static LAST_DIAG: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_CLEAR: Mutex<&'static str> = Mutex::new("none");
static PKT_ADD: AtomicUsize = AtomicUsize::new(0);
static PKT_UL_TRUE: AtomicUsize = AtomicUsize::new(0);
static PKT_UL_FALSE: AtomicUsize = AtomicUsize::new(0);
static PKT_ADD_NO_UL: AtomicUsize = AtomicUsize::new(0);
static NPC_SKIP: AtomicUsize = AtomicUsize::new(0);

fn reset_diag_counters(reason: &'static str) {
    *LAST_CLEAR.lock().unwrap() = reason;
    PKT_ADD.store(0, Ordering::Relaxed);
    PKT_UL_TRUE.store(0, Ordering::Relaxed);
    PKT_UL_FALSE.store(0, Ordering::Relaxed);
    PKT_ADD_NO_UL.store(0, Ordering::Relaxed);
    NPC_SKIP.store(0, Ordering::Relaxed);
    *LAST_DIAG.lock().unwrap() = None;
}

fn maybe_log_diag(bot: &Client) {
    let should = {
        let mut g = LAST_DIAG.lock().unwrap();
        match *g {
            Some(t) if t.elapsed() < Duration::from_secs(10) => false,
            _ => {
                *g = Some(Instant::now());
                true
            }
        }
    };
    if !should {
        return;
    }
    let me_uuid = bot.uuid().to_string();
    let (raw_players, self_in_players) = {
        let g = PLAYERS.lock().unwrap();
        match g.as_ref() {
            Some(m) => (m.len(), m.contains_key(&me_uuid)),
            None => (0, false),
        }
    };
    let (listed_len, listed_true, listed_false, self_listed) = {
        let l = LISTED.lock().unwrap();
        match l.as_ref() {
            Some(m) => {
                let t = m.values().filter(|v| **v).count();
                let f = m.len().saturating_sub(t);
                (m.len(), t, f, format!("{:?}", m.get(&me_uuid).copied()))
            }
            None => (0, 0, 0, "None".to_string()),
        }
    };
    let (tab_len, self_in_tab) = bot
        .tab_list()
        .ok()
        .map(|t| (t.len(), t.get(&bot.uuid()).is_some()))
        .unwrap_or((0, false));
    let reason = *LAST_CLEAR.lock().unwrap();
    if tab_len > 0 || raw_players > 0 || listed_len > 0 {
        crate::log(format!(
            "PL diag [{reason}]: raw={raw_players} selfP={self_in_players} listed={listed_len}(T={listed_true},F={listed_false}) selfL={self_listed} tab={tab_len} selfT={self_in_tab} pkt(add={},ulT={},ulF={},noUl={}) npcSkip={}",
            PKT_ADD.load(Ordering::Relaxed),
            PKT_UL_TRUE.load(Ordering::Relaxed),
            PKT_UL_FALSE.load(Ordering::Relaxed),
            PKT_ADD_NO_UL.load(Ordering::Relaxed),
            NPC_SKIP.load(Ordering::Relaxed),
        ));
    }
}

pub fn def() -> Def {
    Def {
        id: ID,
        title: "Player List",
        desc: "Menampilkan pemain online (tanpa NPC), avatar head, ping, serta tombol aksi cepat di Storage (global & per-server).",
        enabled: true,
        settings: vec![Setting {
            key: "interval",
            label: "Jeda pembaruan (detik)",
            kind: "number",
            default: json!(2),
        }],
    }
}

fn server_key() -> String {
    format!("{}:{}", settings::host(), settings::port())
}

fn ensure_storage() {
    let k = server_key();
    if k == ":25565" || settings::host().is_empty() {
        return;
    }
    let mut root = storage::get(ID);
    let mut changed = false;

    if !root["global"].is_array() {
        root["global"] = json!([
            { "label": "Message", "cmd": "/msg <name> " },
            { "label": "TPA", "cmd": "/tpa <name>", "send": true }
        ]);
        changed = true;
    }
    if !root["servers"].is_object() {
        root["servers"] = json!({});
        changed = true;
    }
    if !root["servers"][&k].is_array() {
        root["servers"][&k] = json!([]);
        changed = true;
    }

    if changed {
        storage::save(ID, root);
    }
    STORAGE_READY.store(true, Ordering::SeqCst);
}

fn is_npc_uuid_or_name(uuid_bytes: &[u8; 16], name: &str) -> bool {
    // Citizens v2 memakai UUID version 2; nama kosong atau CIT-* juga entri NPC/fake.
    let ver = uuid_bytes[6] >> 4;
    ver == 2 || name.trim().is_empty() || name.starts_with("CIT-")
}

fn collect_visible_players(
    players: &HashMap<String, Value>,
    listed: Option<&HashMap<String, bool>>,
) -> Vec<Value> {
    let me = settings::username();
    let mut listed_only: Vec<Value> = Vec::new();
    let mut all_valid: Vec<Value> = Vec::new();
    let mut has_self_unlisted = false;
    for (id, v) in players {
        let name = v["name"].as_str().unwrap_or("");
        if name.trim().is_empty() || name.starts_with("CIT-") {
            continue;
        }
        let is_listed = listed.and_then(|lm| lm.get(id).copied()).unwrap_or(false);
        if is_listed {
            listed_only.push(v.clone());
        } else if name.eq_ignore_ascii_case(&me) {
            has_self_unlisted = true;
        }
        all_valid.push(v.clone());
    }
    // Di server yang memakai plugin TAB 80-slot (mis. 4x20 layout UUID v2), pemain asli
    // (termasuk bot sendiri) dikirim dengan listed=false. Jika tidak ada satu pun pemain
    // non-NPC yang listed=true namun bot sendiri ada di daftar listed=false, tampilkan
    // semua entri non-NPC agar tab Pemain, head chat, dan join/leave Discord tetap jalan.
    if listed_only.is_empty() && has_self_unlisted {
        all_valid
    } else {
        listed_only
    }
}

/// Daftar nama pemain online saat ini (untuk tab completion).
pub fn online_names() -> Vec<String> {
    let visible = {
        let g = PLAYERS.lock().unwrap();
        let l = LISTED.lock().unwrap();
        g.as_ref()
            .map(|m| collect_visible_players(m, l.as_ref()))
            .unwrap_or_default()
    };
    let mut names: Vec<String> = visible
        .into_iter()
        .filter_map(|v| v["name"].as_str().map(|s| s.to_string()))
        .collect();
    names.sort_by_key(|a| a.to_lowercase());
    names.dedup();
    names
}

fn emit_now() {
    let me = settings::username();
    let mut list: Vec<Value> = {
        let g = PLAYERS.lock().unwrap();
        let l = LISTED.lock().unwrap();
        g.as_ref()
            .map(|m| collect_visible_players(m, l.as_ref()))
            .unwrap_or_default()
    };
    for p in list.iter_mut() {
        let is_me = p["name"].as_str() == Some(me.as_str());
        p["self"] = json!(is_me);
    }
    list.sort_by(|a, b| {
        let (sa, sb) = (
            a["self"].as_bool().unwrap_or(false),
            b["self"].as_bool().unwrap_or(false),
        );
        sb.cmp(&sa).then_with(|| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
        })
    });
    *LAST.lock().unwrap() = Some(Instant::now());
    crate::out(json!({"t": "players", "v": list}));
}

/// Dibatasi sesuai jeda; kalau tertahan, satu pembaruan susulan dijadwalkan supaya tidak ada yang basi.
fn push() {
    let every = Duration::from_millis((settings::get_f64(ID, "interval").max(0.5) * 1000.0) as u64);
    let wait = {
        let g = LAST.lock().unwrap();
        g.as_ref()
            .map(|t| every.saturating_sub(t.elapsed()))
            .unwrap_or(Duration::ZERO)
    };
    if wait.is_zero() {
        emit_now();
    } else if !PENDING.swap(true, Ordering::SeqCst) {
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            PENDING.store(false, Ordering::SeqCst);
            emit_now();
        });
    }
}

pub fn on_packet(packet: &ClientboundGamePacket) {
    match packet {
        ClientboundGamePacket::StartConfiguration(_) => {
            if let Some(m) = PLAYERS.lock().unwrap().as_mut() {
                m.clear();
            }
            if let Some(l) = LISTED.lock().unwrap().as_mut() {
                l.clear();
            }
            reset_diag_counters("StartCfg");
            emit_now();
        }
        ClientboundGamePacket::Login(_) => {
            if let Some(m) = PLAYERS.lock().unwrap().as_mut() {
                m.clear();
            }
            if let Some(l) = LISTED.lock().unwrap().as_mut() {
                l.clear();
            }
            reset_diag_counters("Login");
            emit_now();
        }
        ClientboundGamePacket::PlayerInfoUpdate(p) => {
            let mut changed = false;
            {
                let mut listed = LISTED.lock().unwrap();
                let map = listed.get_or_insert_with(HashMap::new);
                for entry in &p.entries {
                    let key = entry.profile.uuid.to_string();
                    if p.actions.add_player {
                        PKT_ADD.fetch_add(1, Ordering::Relaxed);
                    }
                    if p.actions.update_listed {
                        if entry.listed {
                            PKT_UL_TRUE.fetch_add(1, Ordering::Relaxed);
                        } else {
                            PKT_UL_FALSE.fetch_add(1, Ordering::Relaxed);
                        }
                        if map.insert(key, entry.listed) != Some(entry.listed) {
                            changed = true;
                        }
                    } else if p.actions.add_player {
                        PKT_ADD_NO_UL.fetch_add(1, Ordering::Relaxed);
                        // Di MC 1.19.3+, entri tanpa update_listed bernilai listed=false (NPC).
                        map.entry(key).or_insert(false);
                    }
                }
            }
            if changed {
                push();
            }
        }
        ClientboundGamePacket::PlayerInfoRemove(p) => {
            let mut changed = false;
            if let Some(map) = LISTED.lock().unwrap().as_mut() {
                for uuid in &p.profile_ids {
                    if map.remove(&uuid.to_string()).is_some() {
                        changed = true;
                    }
                }
            }
            if changed {
                push();
            }
        }
        _ => {}
    }
}

pub async fn on_event(_bot: &Client, event: &Event) {
    match event {
        Event::Login => {
            // Pembersihan PLAYERS & LISTED dilakukan sinkron di on_packet() pada paket
            // StartConfiguration/Login agar tidak menghapus PlayerInfoUpdate yang masuk
            // duluan saat pindah sub-server (Lobby -> Survival).
            ensure_storage();
        }
        Event::Tick => {
            if !STORAGE_READY.load(Ordering::SeqCst) {
                ensure_storage();
            }
            let emitted_empty = {
                let g = PLAYERS.lock().unwrap();
                let l = LISTED.lock().unwrap();
                g.as_ref()
                    .map(|m| collect_visible_players(m, l.as_ref()).is_empty())
                    .unwrap_or(true)
            };
            if emitted_empty {
                maybe_log_diag(_bot);
            }
        }
        Event::AddPlayer(info) | Event::UpdatePlayer(info) => {
            let uuid_key = info.uuid.to_string();
            let name = info.profile.name.clone();
            if is_npc_uuid_or_name(info.uuid.as_bytes(), &name) {
                NPC_SKIP.fetch_add(1, Ordering::Relaxed);
                return;
            }
            let hash = info
                .profile
                .properties
                .map
                .get("textures")
                .and_then(|p| super::monitor::extract_skin_hash_from_b64(&p.value));
            let v = json!({
                "id": uuid_key,
                "name": name,
                "display": info.display_name.as_ref().map(|d| d.to_ansi()),
                "ping": info.latency,
                "hash": hash,
            });
            PLAYERS
                .lock()
                .unwrap()
                .get_or_insert_with(HashMap::new)
                .insert(uuid_key, v);
            push();
        }
        Event::RemovePlayer(info) => {
            let uuid_key = info.uuid.to_string();
            if let Some(m) = PLAYERS.lock().unwrap().as_mut() {
                m.remove(&uuid_key);
            }
            if let Some(l) = LISTED.lock().unwrap().as_mut() {
                l.remove(&uuid_key);
            }
            push();
        }
        _ => {}
    }
}
