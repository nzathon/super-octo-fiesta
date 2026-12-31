// Modul Auto klik: tahan klik kiri (hancurkan blok yang sedang dilihat) dan/atau klik kanan berulang (pakai item).
// API (source azalea 0.16.0+mc26.2, client_impl/mining.rs dan interact.rs):
// - Client::left_click_mine(enabled: bool): bot menggali blok yang dilihat selama masih terjangkau.
// - Client::start_mining(pos: BlockPos): pemicu ulang jika LeftClickMine belum mulai menggali.
// - Client::hit_result(): cek apakah crosshair mengenai blok, entitas, atau kosong (miss).
// - Client::start_use_item(): klik kanan sekali.
// Dilengkapi reset paket StartConfiguration/Login/Respawn dan log diagnosa terbatas (anti-spam).
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use azalea::core::game_type::GameMode;
use azalea::core::position::BlockPos;
use azalea::prelude::*;
use azalea::protocol::packets::game::ClientboundGamePacket;
use serde_json::json;

use super::{Def, Setting};
use crate::settings;

const ID: &str = "autoclick";

static LEFT_ON: AtomicBool = AtomicBool::new(false);
static IDLE_TICKS: AtomicU32 = AtomicU32::new(0);
static LAST_RIGHT: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_DIAG: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_NUDGE: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_PAUSE: Mutex<Option<&'static str>> = Mutex::new(None);
static LAST_MINING_POS: Mutex<Option<BlockPos>> = Mutex::new(None);

pub fn def() -> Def {
    Def {
        id: ID,
        title: "Auto klik",
        desc: "Klik kiri: bot terus menghancurkan blok yang sedang dilihatnya. Klik kanan: bot memakai item di tangan \
berulang. Arahkan pandangan dan pegang item dulu. Klik terus-menerus bisa dianggap curang oleh anti-cheat server, \
pakai sesuai aturan server.",
        enabled: false,
        settings: vec![
            Setting { key: "left", label: "Klik kiri (hancurkan blok)", kind: "boolean", default: json!(false) },
            Setting { key: "right", label: "Klik kanan (pakai item)", kind: "boolean", default: json!(false) },
            Setting { key: "right_interval", label: "Jeda klik kanan (detik)", kind: "number", default: json!(0.25) },
        ],
    }
}

fn reset_state() {
    LEFT_ON.store(false, Ordering::SeqCst);
    IDLE_TICKS.store(0, Ordering::SeqCst);
    *LAST_DIAG.lock().unwrap() = None;
    *LAST_NUDGE.lock().unwrap() = None;
    *LAST_PAUSE.lock().unwrap() = None;
    *LAST_MINING_POS.lock().unwrap() = None;
}

pub fn on_packet(packet: &ClientboundGamePacket) {
    if matches!(
        packet,
        ClientboundGamePacket::StartConfiguration(_)
            | ClientboundGamePacket::Login(_)
            | ClientboundGamePacket::Respawn(_)
    ) {
        reset_state();
    }
}

fn dir_label(bot: &Client) -> String {
    bot.direction()
        .soft()
        .map(|d| format!("{:.1},{:.1}", d.y_rot(), d.x_rot()))
        .unwrap_or_else(|| "?".into())
}

fn mode_of(bot: &Client) -> Option<GameMode> {
    bot.component::<GameMode>().ok().map(|g| *g)
}

fn mode_label(mode: Option<GameMode>) -> String {
    mode.map(|g| format!("{g:?}")).unwrap_or_else(|| "?".into())
}

enum TargetInfo {
    Block(BlockPos),
    Entity,
    Miss,
    Unavailable,
}

fn target_of(bot: &Client) -> TargetInfo {
    match bot.hit_result() {
        Ok(hit) => {
            if let Some(b) = hit.as_block_hit_result_if_not_miss() {
                TargetInfo::Block(b.block_pos)
            } else if hit.as_entity_hit_result().is_some() {
                TargetInfo::Entity
            } else {
                TargetInfo::Miss
            }
        }
        Err(_) => TargetInfo::Unavailable,
    }
}

fn target_label(t: &TargetInfo) -> String {
    match t {
        TargetInfo::Block(p) => format!("blok ({},{},{})", p.x, p.y, p.z),
        TargetInfo::Entity => "entitas (menghalangi blok)".into(),
        TargetInfo::Miss => "kosong/miss (tidak ada blok terjangkau)".into(),
        TargetInfo::Unavailable => "belum siap".into(),
    }
}

fn diag_due(slot: &Mutex<Option<Instant>>, interval_ms: u64) -> bool {
    let mut g = slot.lock().unwrap();
    let due = g
        .as_ref()
        .map(|t| t.elapsed() >= Duration::from_millis(interval_ms))
        .unwrap_or(true);
    if due {
        *g = Some(Instant::now());
    }
    due
}

pub async fn on_event(bot: &Client, event: &Event) {
    if matches!(event, Event::Login | Event::Spawn) {
        reset_state();
        return;
    }
    if !matches!(event, Event::Tick) {
        return;
    }

    let on = settings::enabled(ID);
    let left_cfg = on && settings::get_bool(ID, "left");
    let pause_reason: Option<&'static str> = if !on {
        None
    } else if super::relogin::is_transferring() {
        Some("relogin")
    } else if super::shopscanner::is_busy() {
        Some("shopscanner")
    } else if super::autoeat::is_busy() {
        Some("autoeat")
    } else {
        None
    };

    if left_cfg {
        let prev_pause = {
            let mut g = LAST_PAUSE.lock().unwrap();
            let prev = *g;
            *g = pause_reason;
            prev
        };
        if prev_pause != pause_reason {
            if let Some(r) = pause_reason {
                crate::log(format!("klik kiri: jeda sementara ({r})"));
            } else if let Some(r) = prev_pause {
                crate::log(format!("klik kiri: lanjut setelah jeda ({r})"));
            }
        }
    } else {
        *LAST_PAUSE.lock().unwrap() = None;
    }

    let want_left = left_cfg && pause_reason.is_none();
    let prev_left = LEFT_ON.swap(want_left, Ordering::SeqCst);
    if prev_left != want_left {
        bot.left_click_mine(want_left);
        IDLE_TICKS.store(0, Ordering::SeqCst);
        *LAST_MINING_POS.lock().unwrap() = None;
        if want_left {
            let mode = mode_of(bot);
            let target = target_of(bot);
            let dir = dir_label(bot);
            *LAST_DIAG.lock().unwrap() = Some(Instant::now());
            crate::log(format!(
                "klik kiri: aktif | mode={} | arah={} | target={}",
                mode_label(mode),
                dir,
                target_label(&target)
            ));
        } else if pause_reason.is_none() {
            crate::log("klik kiri: mati");
        }
    }

    if want_left {
        let mining = bot.is_mining();
        let target = target_of(bot);
        if mining {
            IDLE_TICKS.store(0, Ordering::SeqCst);
            if let TargetInfo::Block(p) = target {
                let mut g = LAST_MINING_POS.lock().unwrap();
                if *g != Some(p) {
                    *g = Some(p);
                    crate::log(format!("klik kiri: menggali blok ({},{},{})", p.x, p.y, p.z));
                }
            }
        } else {
            let idle = IDLE_TICKS.fetch_add(1, Ordering::SeqCst) + 1;
            let mode = mode_of(bot);
            let restricted = matches!(mode, Some(GameMode::Adventure | GameMode::Spectator));
            if restricted {
                if diag_due(&LAST_DIAG, 8000) {
                    crate::log(format!(
                        "klik kiri: mode {} tidak bisa menghancurkan blok",
                        mode_label(mode)
                    ));
                }
            } else {
                match target {
                    TargetInfo::Block(p) => {
                        if idle >= 10 && diag_due(&LAST_NUDGE, 4000) {
                            bot.left_click_mine(true);
                            bot.start_mining(p);
                            let dir = dir_label(bot);
                            crate::log(format!(
                                "klik kiri: pemicu ulang gali blok ({},{},{}) | mode={} | arah={}",
                                p.x, p.y, p.z, mode_label(mode), dir
                            ));
                        }
                    }
                    TargetInfo::Entity => {
                        if idle >= 20 && diag_due(&LAST_DIAG, 6000) {
                            let dir = dir_label(bot);
                            crate::log(format!(
                                "klik kiri: terhalang entitas (hologram/player/armor stand) di arah {dir}"
                            ));
                        }
                    }
                    TargetInfo::Miss => {
                        if idle >= 20 && diag_due(&LAST_DIAG, 6000) {
                            let dir = dir_label(bot);
                            crate::log(format!(
                                "klik kiri: tidak ada blok terjangkau di arah {dir} (atur arah di tab Monitor)"
                            ));
                        }
                    }
                    TargetInfo::Unavailable => {
                        if idle >= 40 && diag_due(&LAST_DIAG, 6000) {
                            crate::log("klik kiri: data pandangan bot belum siap");
                        }
                    }
                }
            }
        }
    }

    if on && pause_reason.is_none() && settings::get_bool(ID, "right") {
        let every = Duration::from_millis((settings::get_f64(ID, "right_interval").max(0.05) * 1000.0) as u64);
        let due = {
            let mut g = LAST_RIGHT.lock().unwrap();
            let due = g.as_ref().map(|t| t.elapsed() >= every).unwrap_or(true);
            if due {
                *g = Some(Instant::now());
            }
            due
        };
        if due {
            bot.start_use_item();
        }
    }
}
