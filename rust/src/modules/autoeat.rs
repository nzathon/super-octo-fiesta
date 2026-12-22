// Modul Auto Eat: otomatis memakan makanan atau Enchanted Golden Apple (egapp) terus-menerus
// serta auto refill/restock dari inventory utama ke hotbar agar tidak berhenti.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use azalea::core::direction::Direction;
use azalea::entity::{inventory::Inventory, LookDirection};
use azalea::interact::BlockStatePredictionHandler;
use azalea::prelude::*;
use azalea::protocol::packets::game::{
    s_interact::InteractionHand,
    s_player_action::{Action as PlayerAction, ServerboundPlayerAction},
    s_use_item::ServerboundUseItem,
    ClientboundGamePacket,
};
use azalea::BlockPos;
use azalea_inventory::components::Food;
use azalea_inventory::item::MaxStackSizeExt;
use azalea_inventory::ItemStack;
use serde_json::json;

use super::monitor::{handle_of, item_name, Soft};
use super::{Def, Setting};
use crate::settings;

const ID: &str = "autoeat";
const PLAYER_MENU_LEN: usize = 46;

static ACTIVE_TASK: AtomicU64 = AtomicU64::new(0);
static NEXT_TASK_ID: AtomicU64 = AtomicU64::new(1);
static GEN: AtomicU64 = AtomicU64::new(0);
static FAIL_STREAK: AtomicU64 = AtomicU64::new(0);
static EGAPP_WORLD_SLEEP: AtomicBool = AtomicBool::new(false);
static PREV_ENABLED: AtomicBool = AtomicBool::new(false);
static PREV_EGAPP_ALWAYS: AtomicBool = AtomicBool::new(false);
static LAST_CHECK_AT: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_WARN_AT: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_EGAPP_AT: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_FAIL_AT: Mutex<Option<Instant>> = Mutex::new(None);
static WORLD_ENTER_AT: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_FOOD_HB: Mutex<Option<u8>> = Mutex::new(None);
static LAST_POS: Mutex<Option<(f64, f64, f64)>> = Mutex::new(None);

struct TaskGuard(u64);
impl Drop for TaskGuard {
    fn drop(&mut self) {
        let _ = ACTIVE_TASK.compare_exchange(self.0, 0, Ordering::SeqCst, Ordering::SeqCst);
    }
}

pub fn is_busy() -> bool {
    ACTIVE_TASK.load(Ordering::SeqCst) != 0
}

fn task_still_valid(my_gen: u64, task_id: u64) -> bool {
    settings::enabled(ID)
        && GEN.load(Ordering::SeqCst) == my_gen
        && ACTIVE_TASK.load(Ordering::SeqCst) == task_id
        && !super::relogin::is_transferring() && !super::shopscanner::is_busy()
}

fn fail_backoff_ms(streak: u64) -> u64 {
    match streak {
        0 | 1 => 350,
        2 => 900,
        _ => 2200,
    }
}

pub fn def() -> Def {
    Def {
        id: ID,
        title: "Auto Eat",
        desc: "Otomatis makan saat lapar atau makan Enchanted Golden Apple (egapp) terus-menerus tanpa melihat HP/lapar, dilengkapi auto refill dari tas ke hotbar.",
        enabled: false,
        settings: vec![
            Setting { key: "egapp_always", label: "Makan Egapp terus-menerus (abaikan HP/lapar)", kind: "boolean", default: json!(false) },
            Setting { key: "egapp_interval", label: "Jeda antar makan Egapp (detik, 0 = nonstop)", kind: "number", default: json!(0) },
            Setting { key: "auto_refill", label: "Auto refill/restock dari tas ke hotbar", kind: "boolean", default: json!(true) },
            Setting { key: "min_food", label: "Batas lapar mulai makan (1-19)", kind: "number", default: json!(14) },
            Setting { key: "delay_ms", label: "Jeda sebelum makan (ms)", kind: "number", default: json!(400) },
            Setting { key: "restore_slot", label: "Kembalikan ke slot semula", kind: "boolean", default: json!(true) },
            Setting { key: "allow_raw", label: "Izinkan makanan berisiko (daging busuk, dll)", kind: "boolean", default: json!(false) },
        ],
    }
}

fn is_risky_food(name: &str) -> bool {
    matches!(
        name,
        "rotten_flesh"
            | "spider_eye"
            | "poisonous_potato"
            | "pufferfish"
            | "suspicious_stew"
            | "chorus_fruit"
            | "chicken"
    )
}

fn is_known_food_name(name: &str) -> bool {
    matches!(
        name,
        "apple"
            | "baked_potato"
            | "beef"
            | "beetroot"
            | "beetroot_soup"
            | "bread"
            | "carrot"
            | "chicken"
            | "chorus_fruit"
            | "cod"
            | "cooked_beef"
            | "cooked_chicken"
            | "cooked_cod"
            | "cooked_mutton"
            | "cooked_porkchop"
            | "cooked_rabbit"
            | "cooked_salmon"
            | "cookie"
            | "dried_kelp"
            | "enchanted_golden_apple"
            | "glow_berries"
            | "golden_apple"
            | "golden_carrot"
            | "honey_bottle"
            | "melon_slice"
            | "mushroom_stew"
            | "mutton"
            | "poisonous_potato"
            | "porkchop"
            | "potato"
            | "pufferfish"
            | "pumpkin_pie"
            | "rabbit"
            | "rabbit_stew"
            | "rotten_flesh"
            | "salmon"
            | "spider_eye"
            | "suspicious_stew"
            | "sweet_berries"
            | "tropical_fish"
    )
}

fn food_score(item: &ItemStack, allow_raw: bool) -> Option<i32> {
    let ItemStack::Present(d) = item else { return None; };
    let name = item_name(item);
    let risky = is_risky_food(&name);
    if risky && !allow_raw {
        return None;
    }
    let comp_nutrition = d.get_component::<Food>().map(|f| f.nutrition);
    let nutrition = match comp_nutrition {
        Some(n) => n,
        None if is_known_food_name(&name) => 4,
        None => return None,
    };
    // Hindari memakan golden apple/enchanted golden apple duluan kalau ada makanan biasa saat mode lapar biasa
    let priority = if name == "enchanted_golden_apple" {
        -200
    } else if name == "golden_apple" {
        -100
    } else if risky {
        -50
    } else {
        nutrition
    };
    Some(priority)
}

fn find_egapp_hotbar(bot: &Client) -> Option<(u8, String)> {
    let h = handle_of(bot)?;
    if h.id() != 0 {
        return None;
    }
    let slots = h.slots()?;
    if slots.len() != PLAYER_MENU_LEN {
        return None;
    }
    let preferred = *LAST_FOOD_HB.lock().unwrap();
    if let Some(phb) = preferred {
        if let Some(item) = slots.get(36 + phb as usize) {
            if item.is_present() && item_name(item) == "enchanted_golden_apple" {
                return Some((phb, "enchanted_golden_apple".to_string()));
            }
        }
    }
    for hb in 0..9u8 {
        if let Some(item) = slots.get(36 + hb as usize) {
            if item.is_present() && item_name(item) == "enchanted_golden_apple" {
                return Some((hb, "enchanted_golden_apple".to_string()));
            }
        }
    }
    None
}

fn find_best_food_hotbar(bot: &Client, allow_raw: bool) -> Option<(u8, String)> {
    let h = handle_of(bot)?;
    if h.id() != 0 {
        return None;
    }
    let slots = h.slots()?;
    if slots.len() != PLAYER_MENU_LEN {
        return None;
    }
    let mut best: Option<(i32, u8, String)> = None;
    for hb in 0..9u8 {
        if let Some(item) = slots.get(36 + hb as usize) {
            if let Some(score) = food_score(item, allow_raw) {
                let take = best.as_ref().map(|(s, _, _)| score > *s).unwrap_or(true);
                if take {
                    best = Some((score, hb, item_name(item)));
                }
            }
        }
    }
    best.map(|(_, hb, name)| (hb, name))
}

fn find_refill_source_slot(slots: &[ItemStack], target_egapp: bool, allow_raw: bool) -> Option<(usize, String)> {
    if target_egapp {
        let mut best: Option<(i32, usize)> = None;
        for slot in 9..36usize {
            if let Some(item) = slots.get(slot) {
                if item.is_present() && item_name(item) == "enchanted_golden_apple" {
                    let cnt = item.count();
                    // Ambil tumpukan paling kecil dulu agar slot tas cepat rapi, atau yang pertama ketemu
                    if best.map(|(bc, _)| cnt < bc).unwrap_or(true) {
                        best = Some((cnt, slot));
                    }
                }
            }
        }
        return best.map(|(_, slot)| (slot, "enchanted_golden_apple".to_string()));
    }

    let mut best: Option<(i32, usize, String)> = None;
    for slot in 9..36usize {
        if let Some(item) = slots.get(slot) {
            if let Some(score) = food_score(item, allow_raw) {
                let take = best.as_ref().map(|(s, _, _)| score > *s).unwrap_or(true);
                if take {
                    best = Some((score, slot, item_name(item)));
                }
            }
        }
    }
    best.map(|(_, slot, name)| (slot, name))
}

fn has_refillable_food(bot: &Client, target_egapp: bool, allow_raw: bool) -> bool {
    let Some(h) = handle_of(bot) else {
        return false;
    };
    if h.id() != 0 {
        return false;
    }
    let Some(slots) = h.slots() else {
        return false;
    };
    if slots.len() != PLAYER_MENU_LEN {
        return false;
    }
    if find_refill_source_slot(&slots, target_egapp, allow_raw).is_some() {
        return true;
    }
    // Cek offhand (slot 45) hanya jika ada slot hotbar kosong agar tidak menukar alat ke offhand
    let has_empty_hb = (0..9usize).any(|hb| slots.get(36 + hb).map(|s| s.is_empty()).unwrap_or(false));
    if has_empty_hb {
        if let Some(off) = slots.get(45) {
            if off.is_present() {
                if target_egapp {
                    return item_name(off) == "enchanted_golden_apple";
                }
                return food_score(off, allow_raw).is_some();
            }
        }
    }
    false
}

async fn refill_food_to_hotbar(
    b: &Client,
    target_egapp: bool,
    allow_raw: bool,
    preferred_hb: Option<u8>,
    fallback_hb: u8,
    my_gen: u64,
    task_id: u64,
) -> bool {
    let Some(h) = handle_of(b) else {
        return false;
    };
    if h.id() != 0 {
        return false;
    }
    let Some(slots) = h.slots() else {
        return false;
    };
    if slots.len() != PLAYER_MENU_LEN {
        return false;
    }

    let empty_hb = preferred_hb
        .filter(|&hb| slots.get(36 + hb as usize).map(|s| s.is_empty()).unwrap_or(false))
        .or_else(|| (0..9u8).find(|&hb| slots.get(36 + hb as usize).map(|s| s.is_empty()).unwrap_or(false)));

    let (inv_slot, moved_name) = if let Some(found) = find_refill_source_slot(&slots, target_egapp, allow_raw) {
        found
    } else if empty_hb.is_some() {
        if let Some(off) = slots.get(45) {
            let off_ok = off.is_present()
                && if target_egapp {
                    item_name(off) == "enchanted_golden_apple"
                } else {
                    food_score(off, allow_raw).is_some()
                };
            if off_ok {
                (45usize, item_name(off))
            } else {
                return false;
            }
        } else {
            return false;
        }
    } else {
        return false;
    };

    let Some(src_data) = slots.get(inv_slot).and_then(|s| s.as_present()) else {
        return false;
    };

    // Prioritas 1: gabung ke slot hotbar yang sudah berisi item sama dan belum penuh
    let merge_hb = if inv_slot != 45 && src_data.kind.stackable() {
        let max_stack = src_data.kind.max_stack_size();
        (0..9u8).find(|&hb| {
            slots
                .get(36 + hb as usize)
                .and_then(|s| s.as_present())
                .is_some_and(|d| d.count < max_stack && d.is_same_item_and_components(src_data))
        })
    } else {
        None
    };

    let (target_hb, use_shift_merge, slot_is_empty) = if let Some(mhb) = merge_hb {
        (mhb, true, false)
    } else if let Some(ehb) = empty_hb {
        (ehb, false, true)
    } else if inv_slot != 45 {
        let thb = preferred_hb.unwrap_or(fallback_hb).min(8);
        (thb, false, false)
    } else {
        return false;
    };

    if b.query_self::<&Inventory, _>(|inv| !inv.carried.is_empty()).unwrap_or(false) {
        return false;
    }
    let Ok(Some(inv)) = b.open_inventory() else {
        return false;
    };

    if use_shift_merge {
        inv.shift_click(inv_slot);
    } else if slot_is_empty {
        inv.left_click(inv_slot);
        tokio::time::sleep(Duration::from_millis(70)).await;
        if task_still_valid(my_gen, task_id) {
            inv.left_click(36 + target_hb as usize);
        }
    } else {
        inv.left_click(inv_slot);
        tokio::time::sleep(Duration::from_millis(70)).await;
        if task_still_valid(my_gen, task_id) {
            inv.left_click(36 + target_hb as usize);
        }
        tokio::time::sleep(Duration::from_millis(70)).await;
        if task_still_valid(my_gen, task_id) {
            inv.left_click(inv_slot);
        }
    }

    tokio::time::sleep(Duration::from_millis(120)).await;
    if b.query_self::<&Inventory, _>(|i| !i.carried.is_empty()).unwrap_or(false) {
        if inv.slots().and_then(|sl| sl.get(inv_slot).cloned()).map(|it| it.is_empty()).unwrap_or(false) {
            inv.left_click(inv_slot);
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }
    drop(inv);
    tokio::time::sleep(Duration::from_millis(90)).await;

    if !task_still_valid(my_gen, task_id) {
        return false;
    }

    *LAST_FOOD_HB.lock().unwrap() = Some(target_hb);
    crate::log(format!(
        "autoeat: restock {moved_name} ke hotbar {}",
        target_hb + 1
    ));
    true
}

fn slot_count_matching(bot: &Client, slot_idx: usize, expected_name: &str) -> i32 {
    let Some(h) = handle_of(bot) else {
        return 0;
    };
    if h.id() != 0 {
        return 0;
    }
    let Some(slots) = h.slots() else {
        return 0;
    };
    match slots.get(slot_idx) {
        Some(item) if item.is_present() && item_name(item) == expected_name => item.count(),
        _ => 0,
    }
}

fn warn_throttled(msg: &str) {
    let mut g = LAST_WARN_AT.lock().unwrap();
    if g.as_ref().map(|t| t.elapsed() < Duration::from_secs(20)).unwrap_or(false) {
        return;
    }
    *g = Some(Instant::now());
    crate::log(format!("autoeat: {msg}"));
}

pub fn send_use_main_hand(bot: &Client) {
    // Kirim ServerboundUseItem langsung agar tetap memakai item di tangan utama walau crosshair
    // mengarah ke blok atau entitas (Client::start_use_item() Azalea mengirim UseItemOn/Interact saat hit).
    let ok = bot.query_self::<(&mut BlockStatePredictionHandler, &LookDirection), _>(
        |(mut prediction_handler, look_direction)| {
            let seq = prediction_handler.start_predicting();
            (seq, look_direction.y_rot(), look_direction.x_rot())
        },
    );
    match ok {
        Ok((seq, y_rot, x_rot)) => {
            bot.write_packet(ServerboundUseItem {
                hand: InteractionHand::MainHand,
                seq,
                y_rot,
                x_rot,
            });
        }
        Err(_) => {
            let _ = bot.start_use_item();
        }
    }
}

fn bump_and_clear(bot: Option<&Client>) {
    GEN.fetch_add(1, Ordering::SeqCst);
    let was_busy = ACTIVE_TASK.swap(0, Ordering::SeqCst) != 0;
    if was_busy {
        if let Some(b) = bot {
            release_use_item(b);
        }
    }
}

pub fn cancel_active(bot: &Client) {
    bump_and_clear(Some(bot));
    FAIL_STREAK.store(0, Ordering::SeqCst);
    *LAST_FAIL_AT.lock().unwrap() = None;
    *LAST_CHECK_AT.lock().unwrap() = None;
}

fn release_use_item(bot: &Client) {
    bot.write_packet(ServerboundPlayerAction {
        action: PlayerAction::ReleaseUseItem,
        pos: BlockPos::ZERO,
        direction: Direction::Down,
        seq: 0,
    });
}

fn reset_state(bot: Option<&Client>, set_world_grace: bool) {
    bump_and_clear(bot);
    EGAPP_WORLD_SLEEP.store(false, Ordering::SeqCst);
    FAIL_STREAK.store(0, Ordering::SeqCst);
    *LAST_EGAPP_AT.lock().unwrap() = None;
    *LAST_FAIL_AT.lock().unwrap() = None;
    *LAST_CHECK_AT.lock().unwrap() = None;
    *LAST_FOOD_HB.lock().unwrap() = None;
    *WORLD_ENTER_AT.lock().unwrap() = if set_world_grace { Some(Instant::now()) } else { None };
}

pub fn on_packet(bot: &Client, packet: &ClientboundGamePacket) {
    // Azalea tidak selalu memicu ulang Event::Login/Event::Spawn saat pindah server proxy (lobby <-> minigame)
    // atau berpindah world/dimensi, sehingga perlu reset juga dari paket StartConfiguration / Login / Respawn.
    match packet {
        ClientboundGamePacket::StartConfiguration(_)
        | ClientboundGamePacket::Login(_)
        | ClientboundGamePacket::Respawn(_) => {
            *LAST_POS.lock().unwrap() = None;
            reset_state(Some(bot), true);
        }
        ClientboundGamePacket::PlayerPosition(p) => {
            // Teleport dalam world yang sama (/tp, /warp, /home, arena): batalkan task makan lama yang terputus
            // agar langsung mulai ulang di tick berikutnya tanpa menunggu timeout 2.6s + cooldown.
            let is_abs_pos = !p.relative.x && !p.relative.y && !p.relative.z;
            let moved_far = {
                let mut g = LAST_POS.lock().unwrap();
                let far = match *g {
                    Some((lx, ly, lz)) if is_abs_pos => {
                        let dx = p.change.pos.x - lx;
                        let dy = p.change.pos.y - ly;
                        let dz = p.change.pos.z - lz;
                        dx * dx + dy * dy + dz * dz > 2.25
                    }
                    _ => false,
                };
                if is_abs_pos {
                    *g = Some((p.change.pos.x, p.change.pos.y, p.change.pos.z));
                }
                far
            };
            if moved_far {
                if is_busy() {
                    bump_and_clear(Some(bot));
                }
                EGAPP_WORLD_SLEEP.store(false, Ordering::SeqCst);
                FAIL_STREAK.store(0, Ordering::SeqCst);
                *LAST_FAIL_AT.lock().unwrap() = None;
                *LAST_CHECK_AT.lock().unwrap() = None;
            }
        }
        _ => {}
    }
}

pub async fn on_event(bot: &Client, event: &Event) {
    match event {
        Event::Login | Event::Spawn | Event::Disconnect(_) => {
            *LAST_POS.lock().unwrap() = None;
            reset_state(Some(bot), matches!(event, Event::Login | Event::Spawn));
        }
        Event::Tick => {
            if let Ok(pos) = bot.position() {
                *LAST_POS.lock().unwrap() = Some((pos.x, pos.y, pos.z));
            }

            let is_enabled = settings::enabled(ID);
            let was_enabled = PREV_ENABLED.swap(is_enabled, Ordering::SeqCst);
            let egapp_always_now = settings::get_bool(ID, "egapp_always");
            let was_egapp_always = PREV_EGAPP_ALWAYS.swap(egapp_always_now, Ordering::SeqCst);

            if was_enabled && !is_enabled {
                reset_state(Some(bot), false);
                return;
            }
            if !was_enabled && is_enabled {
                reset_state(Some(bot), false);
            } else if !was_egapp_always && egapp_always_now {
                EGAPP_WORLD_SLEEP.store(false, Ordering::SeqCst);
                FAIL_STREAK.store(0, Ordering::SeqCst);
                *WORLD_ENTER_AT.lock().unwrap() = None;
                *LAST_FAIL_AT.lock().unwrap() = None;
                *LAST_EGAPP_AT.lock().unwrap() = None;
                *LAST_CHECK_AT.lock().unwrap() = None;
            }

            if !is_enabled || is_busy() || super::relogin::is_transferring() || super::shopscanner::is_busy() {
                return;
            }
            let fail_wait = Duration::from_millis(fail_backoff_ms(FAIL_STREAK.load(Ordering::SeqCst)));
            if LAST_FAIL_AT
                .lock()
                .unwrap()
                .as_ref()
                .map(|t| t.elapsed() < fail_wait)
                .unwrap_or(false)
            {
                return;
            }
            {
                let mut g = LAST_CHECK_AT.lock().unwrap();
                if g.as_ref().map(|t| t.elapsed() < Duration::from_millis(200)).unwrap_or(false) {
                    return;
                }
                *g = Some(Instant::now());
            }
            let Some(h) = handle_of(bot) else {
                return;
            };
            if h.id() != 0 {
                return;
            }

            let egapp_always = egapp_always_now;
            let egapp_interval = settings::get_f64(ID, "egapp_interval").max(0.0);
            let auto_refill = settings::get_bool(ID, "auto_refill");
            let allow_raw = settings::get_bool(ID, "allow_raw");
            let min_food = settings::get_f64(ID, "min_food").clamp(1.0, 19.0) as u32;

            let mut want_egapp = false;
            if egapp_always {
                let has_egapp = find_egapp_hotbar(bot).is_some()
                    || (auto_refill && has_refillable_food(bot, true, allow_raw));
                if has_egapp {
                    // Begitu egapp sudah ada di tas/hotbar, langsung aktif tanpa menunggu jeda world 2 detik
                    EGAPP_WORLD_SLEEP.store(false, Ordering::SeqCst);
                    let interval_ok = if egapp_interval <= 0.0 {
                        true
                    } else {
                        LAST_EGAPP_AT
                            .lock()
                            .unwrap()
                            .as_ref()
                            .map(|t| t.elapsed() >= Duration::from_secs_f64(egapp_interval))
                            .unwrap_or(true)
                    };
                    if interval_ok {
                        want_egapp = true;
                    }
                } else if !EGAPP_WORLD_SLEEP.load(Ordering::SeqCst) {
                    // Tunggu maksimal 2 detik setelah pindah world sebelum menandai egapp kosong (paket inventory bisa telat masuk)
                    let world_settled = WORLD_ENTER_AT
                        .lock()
                        .unwrap()
                        .as_ref()
                        .map(|t| t.elapsed() >= Duration::from_millis(2000))
                        .unwrap_or(true);
                    if world_settled {
                        EGAPP_WORLD_SLEEP.store(true, Ordering::SeqCst);
                        warn_throttled("tidak ada enchanted_golden_apple di inv/hotbar world ini, mode egapp nonaktif sampai pindah world");
                    }
                }
            }

            if !want_egapp {
                let Ok(hunger) = bot.hunger() else {
                    return;
                };
                if hunger.food > min_food {
                    return;
                }
                if find_best_food_hotbar(bot, allow_raw).is_none()
                    && !(auto_refill && has_refillable_food(bot, false, allow_raw))
                {
                    warn_throttled("lapar di bawah batas, tapi tidak ada makanan di hotbar/tas");
                    return;
                }
            }

            let task_id = NEXT_TASK_ID.fetch_add(1, Ordering::SeqCst);
            if ACTIVE_TASK
                .compare_exchange(0, task_id, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return;
            }

            let delay_ms = settings::get_f64(ID, "delay_ms").clamp(0.0, 5000.0) as u64;
            let restore = settings::get_bool(ID, "restore_slot");
            let my_gen = GEN.load(Ordering::SeqCst);
            let b = bot.clone();

            tokio::spawn(async move {
                let _guard = TaskGuard(task_id);

                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                if !task_still_valid(my_gen, task_id) {
                    return;
                }
                if handle_of(&b).map(|h| h.id() != 0).unwrap_or(true) {
                    return;
                }

                let prev_slot = b.selected_hotbar_slot().soft().unwrap_or(0).min(8) as u8;
                let last_hb = *LAST_FOOD_HB.lock().unwrap();

                let found = if want_egapp {
                    find_egapp_hotbar(&b)
                } else {
                    find_best_food_hotbar(&b, allow_raw)
                };

                let (food_slot, food_name) = match found {
                    Some(v) => v,
                    None if auto_refill => {
                        if !refill_food_to_hotbar(&b, want_egapp, allow_raw, last_hb, prev_slot, my_gen, task_id).await {
                            return;
                        }
                        if !task_still_valid(my_gen, task_id) {
                            return;
                        }
                        let after = if want_egapp {
                            find_egapp_hotbar(&b)
                        } else {
                            find_best_food_hotbar(&b, allow_raw)
                        };
                        let Some(v) = after else {
                            return;
                        };
                        v
                    }
                    None => return,
                };

                *LAST_FOOD_HB.lock().unwrap() = Some(food_slot);
                let start_count = slot_count_matching(&b, 36 + food_slot as usize, &food_name);
                if start_count <= 0 {
                    return;
                }

                if prev_slot != food_slot {
                    let _ = b.set_selected_hotbar_slot(food_slot);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    if !task_still_valid(my_gen, task_id) {
                        if restore && GEN.load(Ordering::SeqCst) == my_gen && settings::enabled(ID) {
                            let _ = b.set_selected_hotbar_slot(prev_slot);
                        }
                        return;
                    }
                    if handle_of(&b).map(|h| h.id() != 0).unwrap_or(true) {
                        return;
                    }
                }

                if b.is_mining() {
                    let _ = b.left_click_mine(false);
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    if !task_still_valid(my_gen, task_id) {
                        if restore && prev_slot != food_slot && GEN.load(Ordering::SeqCst) == my_gen && settings::enabled(ID) {
                            let _ = b.set_selected_hotbar_slot(prev_slot);
                        }
                        return;
                    }
                    if handle_of(&b).map(|h| h.id() != 0).unwrap_or(true) {
                        return;
                    }
                }

                let start_food = b.hunger().map(|h| h.food).unwrap_or(20);
                if want_egapp {
                    crate::log(format!("autoeat: makan {food_name} (mode egapp, stok slot {start_count})"));
                } else {
                    crate::log(format!("autoeat: makan {food_name} (lapar {start_food}/20)"));
                }

                send_use_main_hand(&b);

                let mut ate_done = false;
                let mut aborted_externally = false;
                // Tunggu proses makan (vanilla 32 tick / ~1.6 detik); deteksi selesai via jumlah stack berkurang atau bar lapar naik
                for step in 0..13 {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    if !task_still_valid(my_gen, task_id) {
                        aborted_externally = true;
                        break;
                    }
                    if handle_of(&b).map(|h| h.id() != 0).unwrap_or(true) {
                        aborted_externally = true;
                        break;
                    }
                    if step >= 4 {
                        let cur_count = slot_count_matching(&b, 36 + food_slot as usize, &food_name);
                        if cur_count < start_count {
                            ate_done = true;
                            break;
                        }
                        if !want_egapp {
                            if let Ok(cur) = b.hunger() {
                                if cur.food > start_food {
                                    ate_done = true;
                                    break;
                                }
                            }
                        }
                    }
                }

                if aborted_externally {
                    // Jangan timpa LAST_FAIL_AT jika terhenti oleh reset/teleport/toggle/transfer/menu.
                    if GEN.load(Ordering::SeqCst) == my_gen && ACTIVE_TASK.load(Ordering::SeqCst) == task_id {
                        release_use_item(&b);
                        if restore && prev_slot != food_slot && settings::enabled(ID) && !super::relogin::is_transferring() && !super::shopscanner::is_busy() {
                            let _ = b.set_selected_hotbar_slot(prev_slot);
                        }
                    }
                    return;
                }

                if !ate_done {
                    release_use_item(&b);
                    let streak = FAIL_STREAK.fetch_add(1, Ordering::SeqCst) + 1;
                    *LAST_FAIL_AT.lock().unwrap() = Some(Instant::now());
                    *LAST_CHECK_AT.lock().unwrap() = None;
                    let wait_ms = fail_backoff_ms(streak);
                    crate::log(format!("autoeat: makan belum selesai, coba lagi ~{wait_ms}ms"));
                } else {
                    FAIL_STREAK.store(0, Ordering::SeqCst);
                    *LAST_FAIL_AT.lock().unwrap() = None;
                    *LAST_CHECK_AT.lock().unwrap() = None;
                    if want_egapp || food_name == "enchanted_golden_apple" {
                        *LAST_EGAPP_AT.lock().unwrap() = Some(Instant::now());
                    }
                }

                // Auto restock langsung jika tumpukan di slot hotbar baru saja habis
                if auto_refill
                    && task_still_valid(my_gen, task_id)
                    && slot_count_matching(&b, 36 + food_slot as usize, &food_name) == 0
                {
                    let _ = refill_food_to_hotbar(&b, want_egapp, allow_raw, Some(food_slot), prev_slot, my_gen, task_id).await;
                }

                let skip_restore_nonstop = want_egapp
                    && egapp_interval <= 0.0
                    && delay_ms < 250
                    && find_egapp_hotbar(&b).is_some();

                if restore
                    && prev_slot != food_slot
                    && !skip_restore_nonstop
                    && GEN.load(Ordering::SeqCst) == my_gen
                    && settings::enabled(ID)
                {
                    let _ = b.set_selected_hotbar_slot(prev_slot);
                }
            });
        }
        _ => {}
    }
}
