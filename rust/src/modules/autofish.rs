// Modul Auto Fish: memancing otomatis lewat suara cipratan bobber (entity.fishing_bobber.splash).
// Fitur: jeda reaksi acak, timeout lempar ulang bila diam, cek durability + auto swap rod di hotbar,
// pelacakan entitas bobber & slot hotbar aktif (mencegah desync saat autoeat / ganti slot),
// serta isi bait otomatis (Fish Pellet) ke Magic Fishing Rod saat bait habis.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use azalea::core::entity_id::MinecraftEntityId;
use azalea::entity::inventory::Inventory;
use azalea::prelude::*;
use azalea::protocol::packets::game::ClientboundGamePacket;
use azalea::registry::builtin::{EntityKind, SoundEvent};
use azalea::registry::Holder;
use azalea::Vec3;
use azalea_inventory::components::{Damage, MaxDamage};
use azalea_inventory::ItemStack;
use serde_json::json;

use super::monitor::Soft;
use super::{Def, Setting};
use crate::settings;

const ID: &str = "autofish";
const PLAYER_MENU_LEN: usize = 46;

static BUSY: AtomicBool = AtomicBool::new(false);
static CASTED: AtomicBool = AtomicBool::new(false);
static GEN: AtomicU64 = AtomicU64::new(0);
static RAND_SEQ: AtomicU64 = AtomicU64::new(1);
static MY_ENTITY_ID: AtomicI32 = AtomicI32::new(0);
static BOBBER_ID: AtomicI32 = AtomicI32::new(0);
static CAST_HOTBAR: AtomicI32 = AtomicI32::new(-1);
static SEEN_BOBBER_SPAWN: AtomicBool = AtomicBool::new(false);
static BOBBER_POS: Mutex<Option<Vec3>> = Mutex::new(None);
static LAST_CAST_AT: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_WARN_AT: Mutex<Option<Instant>> = Mutex::new(None);
// Setelah isi bait gagal (mis. pellet habis), jangan coba lagi tiap tick: tunggu beberapa detik.
static BAIT_BLOCK_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);
static COOLDOWN_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

pub fn def() -> Def {
    Def {
        id: ID,
        title: "Auto Fish",
        desc: "Memancing otomatis: mendeteksi suara cipratan bobber, menarik pancing dengan jeda acak, melempar ulang, menjaga durability pancingan, dan mengisi bait (Fish Pellet) ke Magic Fishing Rod saat habis.",
        enabled: false,
        settings: vec![
            Setting { key: "react_min_ms", label: "Jeda reaksi min (ms)", kind: "number", default: json!(250) },
            Setting { key: "react_max_ms", label: "Jeda reaksi maks (ms)", kind: "number", default: json!(500) },
            Setting { key: "recast_delay", label: "Jeda lempar ulang (detik)", kind: "number", default: json!(0.8) },
            Setting { key: "idle_timeout", label: "Lempar ulang jika diam (detik, 0 = mati)", kind: "number", default: json!(45) },
            Setting { key: "min_durability", label: "Batas sisa durability (0 = abaikan)", kind: "number", default: json!(5) },
            Setting { key: "auto_swap_rod", label: "Ganti pancingan lain di hotbar", kind: "boolean", default: json!(true) },
            Setting { key: "auto_bait", label: "Isi bait otomatis (Magic Fishing Rod)", kind: "boolean", default: json!(true) },
            Setting { key: "bait_name", label: "Nama item bait (cocok sebagian, tidak peka huruf besar)", kind: "text", default: json!("Fish Pellet") },
            Setting { key: "bait_refill_below", label: "Isi ulang jika bait di rod <= (0 = saat habis saja)", kind: "number", default: json!(0) },
        ],
    }
}

#[allow(dead_code)]
pub fn is_busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}

fn rand_between_ms(min_ms: u64, max_ms: u64) -> u64 {
    let lo = min_ms.min(max_ms);
    let hi = min_ms.max(max_ms);
    if lo == hi {
        return lo;
    }
    let seq = RAND_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| {
            (d.subsec_nanos() as u64)
                ^ d.as_secs().wrapping_mul(6364136223846793005)
                ^ seq.wrapping_mul(1442695040888963407)
        })
        .unwrap_or(1234567 ^ seq);
    lo + (nanos % (hi - lo + 1))
}

fn is_fishing_rod(item: &ItemStack) -> bool {
    item.is_present() && super::monitor::item_name(item) == "fishing_rod"
}

/// Sisa durability item (`None` jika item tidak punya komponen MaxDamage).
fn remaining_durability(item: &ItemStack) -> Option<i64> {
    let ItemStack::Present(d) = item else { return None; };
    let max = d.get_component::<MaxDamage>().map(|x| x.amount as i64).unwrap_or(64);
    let dmg = d.get_component::<Damage>().map(|x| x.amount as i64).unwrap_or(0);
    Some((max - dmg).max(0))
}

fn warn_throttled(msg: &str) {
    let mut g = LAST_WARN_AT.lock().unwrap();
    if g.as_ref().map(|t| t.elapsed() < Duration::from_secs(10)).unwrap_or(false) {
        return;
    }
    *g = Some(Instant::now());
    crate::log(format!("autofish: {msg}"));
}

fn has_open_menu(bot: &Client) -> bool {
    super::monitor::handle_of(bot).map(|h| h.id() != 0).unwrap_or(false)
}

fn my_entity_id(bot: &Client) -> i32 {
    let cached = MY_ENTITY_ID.load(Ordering::SeqCst);
    if cached != 0 {
        return cached;
    }
    if let Ok(id) = bot.minecraft_id() {
        MY_ENTITY_ID.store(id.0, Ordering::SeqCst);
        return id.0;
    }
    0
}

fn current_bobber_pos(bot: &Client) -> Option<Vec3> {
    let bid = BOBBER_ID.load(Ordering::SeqCst);
    if bid != 0 {
        if let Ok(Some(ent)) = bot.entity_by_minecraft_id(MinecraftEntityId(bid)) {
            if let Ok(pos) = ent.position() {
                *BOBBER_POS.lock().unwrap() = Some(pos);
                return Some(pos);
            }
        }
    }
    *BOBBER_POS.lock().unwrap()
}

fn set_cooldown_ms(ms: u64) {
    *COOLDOWN_UNTIL.lock().unwrap() = Some(Instant::now() + Duration::from_millis(ms));
}

fn cooldown_active() -> bool {
    COOLDOWN_UNTIL
        .lock()
        .unwrap()
        .as_ref()
        .map(|t| Instant::now() < *t)
        .unwrap_or(false)
}

fn clear_cast_state() {
    CASTED.store(false, Ordering::SeqCst);
    BOBBER_ID.store(0, Ordering::SeqCst);
    CAST_HOTBAR.store(-1, Ordering::SeqCst);
    *BOBBER_POS.lock().unwrap() = None;
    *LAST_CAST_AT.lock().unwrap() = None;
}

fn reset_state() {
    GEN.fetch_add(1, Ordering::SeqCst);
    BUSY.store(false, Ordering::SeqCst);
    SEEN_BOBBER_SPAWN.store(false, Ordering::SeqCst);
    clear_cast_state();
    *BAIT_BLOCK_UNTIL.lock().unwrap() = None;
    *COOLDOWN_UNTIL.lock().unwrap() = None;
}

fn cast_rod(bot: &Client) {
    let held = bot.selected_hotbar_slot().soft().unwrap_or(0).min(8) as i32;
    BOBBER_ID.store(0, Ordering::SeqCst);
    *BOBBER_POS.lock().unwrap() = None;
    super::autoeat::send_use_main_hand(bot);
    CASTED.store(true, Ordering::SeqCst);
    CAST_HOTBAR.store(held, Ordering::SeqCst);
    *LAST_CAST_AT.lock().unwrap() = Some(Instant::now());
}

fn reel_rod(bot: &Client) {
    super::autoeat::send_use_main_hand(bot);
    clear_cast_state();
}

// ---------------------------------------------------------------------------------------------
// Bait (Fish Pellet) untuk Magic Fishing Rod
// Lore rod di server berisi baris seperti "Bait: 21/64 Fish Pellet". Item pellet = brown_dye bernama "Fish Pellet".
// ---------------------------------------------------------------------------------------------

struct BaitInfo {
    have: i64,
    max: i64,
}

enum Bait {
    /// Rod biasa / fitur dimatikan / inventory tidak terbaca.
    NotNeeded,
    Ok,
    /// Bait <= batas isi ulang (nilai = sisa bait sekarang).
    Low(i64),
}

enum Plan {
    /// Selesai tanpa klik; nilai = apakah rod masih punya bait.
    Done(bool),
    Go { src: usize, rod: usize, have: i64, max: i64 },
    Fail(&'static str),
}

fn bait_blocked() -> bool {
    BAIT_BLOCK_UNTIL
        .lock()
        .unwrap()
        .as_ref()
        .map(|t| Instant::now() < *t)
        .unwrap_or(false)
}

fn block_bait(secs: u64) {
    *BAIT_BLOCK_UNTIL.lock().unwrap() = Some(Instant::now() + Duration::from_secs(secs));
}

/// Ambil pasangan angka "a/b" pertama dari teks (mis. " 21/64 fish pellet" -> (21, 64)).
fn parse_ratio(s: &str) -> Option<(i64, i64)> {
    let mut it = s.chars().peekable();
    while let Some(&c) = it.peek() {
        if c.is_ascii_digit() {
            break;
        }
        it.next();
    }
    let mut a = String::new();
    while let Some(&c) = it.peek() {
        if c.is_ascii_digit() {
            a.push(c);
            it.next();
        } else {
            break;
        }
    }
    if it.next()? != '/' {
        return None;
    }
    let mut b = String::new();
    while let Some(&c) = it.peek() {
        if c.is_ascii_digit() {
            b.push(c);
            it.next();
        } else {
            break;
        }
    }
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// Baca info bait dari lore rod. `None` = rod ini tidak memakai bait (tidak ada kata "bait" di lore).
fn rod_bait(item: &ItemStack) -> Option<BaitInfo> {
    let d = item.as_present()?;
    let x = super::monitor::extra_of(None, "fishing_rod", d);
    let mut needs = false;
    let mut have = 0i64;
    let mut max = 64i64;
    for spans in &x.lore {
        let line = crate::clean(&super::monitor::plain_of_spans(spans)).to_lowercase();
        if line.contains("bait") {
            needs = true;
        }
        if let Some(pos) = line.find("bait:") {
            if let Some((a, b)) = parse_ratio(&line[pos + 5..]) {
                have = a;
                max = b.max(1);
            }
        }
    }
    if needs {
        Some(BaitInfo { have, max })
    } else {
        None
    }
}

fn bait_name() -> String {
    let s = settings::get_str(ID, "bait_name");
    if s.trim().is_empty() {
        "Fish Pellet".to_string()
    } else {
        s.trim().to_string()
    }
}

/// Item ini adalah bait? (cocokkan nama kustom item, bukan rod-nya)
fn is_bait_item(item: &ItemStack, want: &str) -> bool {
    let Some(d) = item.as_present() else { return false; };
    if !item.is_present() {
        return false;
    }
    let name = super::monitor::item_name(item);
    if name == "fishing_rod" {
        return false;
    }
    let want_lc = want.to_lowercase();
    let label = crate::clean(&super::monitor::extra_of(None, &name, d).label).to_lowercase();
    (!label.is_empty() && label.contains(&want_lc)) || name.to_lowercase().contains(&want_lc)
}

fn cursor_item(bot: &Client) -> Option<ItemStack> {
    bot.component::<Inventory>().ok().map(|i| i.carried.clone())
}

fn current_rod_bait_have(bot: &Client, rod_slot: usize) -> Option<i64> {
    let slots = super::monitor::handle_of(bot).and_then(|h| h.slots())?;
    let item = slots.get(rod_slot)?;
    rod_bait(item).map(|b| b.have)
}

fn click_left(bot: &Client, slot: usize) -> bool {
    match super::monitor::handle_of(bot) {
        Some(h) => {
            h.left_click(slot);
            true
        }
        None => false,
    }
}

/// Status bait rod yang sedang dipegang.
fn bait_status(bot: &Client) -> Bait {
    if !settings::get_bool(ID, "auto_bait") {
        return Bait::NotNeeded;
    }
    let Some(slots) = super::monitor::handle_of(bot).and_then(|h| h.slots()) else {
        return Bait::NotNeeded;
    };
    if slots.len() != PLAYER_MENU_LEN {
        return Bait::NotNeeded;
    }
    let held = bot.selected_hotbar_slot().soft().unwrap_or(0).min(8) as usize;
    let Some(item) = slots.get(36 + held) else { return Bait::NotNeeded; };
    if !is_fishing_rod(item) {
        return Bait::NotNeeded;
    }
    let Some(info) = rod_bait(item) else { return Bait::NotNeeded; };
    let th = settings::get_f64(ID, "bait_refill_below").max(0.0) as i64;
    if info.have <= th {
        Bait::Low(info.have)
    } else {
        Bait::Ok
    }
}

/// Rencana satu putaran isi bait (sinkron, tanpa await).
fn plan_reload(bot: &Client, want: &str) -> Plan {
    let Some(h) = super::monitor::handle_of(bot) else {
        return Plan::Fail("inventory tidak terbaca");
    };
    if h.id() != 0 {
        return Plan::Fail("ada menu lain yang terbuka");
    }
    let Some(slots) = h.slots() else {
        return Plan::Fail("slot tidak terbaca");
    };
    if slots.len() != PLAYER_MENU_LEN {
        return Plan::Fail("ukuran inventory tidak cocok");
    }
    if cursor_item(bot).map(|c| c.is_present()).unwrap_or(false) {
        return Plan::Fail("kursor sedang memegang item");
    }
    let held = bot.selected_hotbar_slot().soft().unwrap_or(0).min(8) as usize;
    let rod = 36 + held;
    let Some(item) = slots.get(rod) else {
        return Plan::Fail("slot pancingan tidak ada");
    };
    if !is_fishing_rod(item) {
        return Plan::Fail("tidak memegang pancingan");
    }
    let Some(info) = rod_bait(item) else {
        return Plan::Done(true);
    };
    if info.have >= info.max {
        return Plan::Done(true);
    }
    // cari tumpukan pellet: tas dulu (9..36), lalu hotbar (36..45), selain slot rod
    let src = (9..45usize).find(|&i| i != rod && slots.get(i).map(|s| is_bait_item(s, want)).unwrap_or(false));
    match src {
        Some(src) => Plan::Go { src, rod, have: info.have, max: info.max },
        None => Plan::Done(info.have > 0),
    }
}

fn reload_aborted(bot: &Client, my_gen: u64) -> bool {
    !settings::enabled(ID)
        || GEN.load(Ordering::SeqCst) != my_gen
        || (super::relogin::is_transferring() || super::shopscanner::is_busy())
        || super::autoeat::is_busy()
        || has_open_menu(bot)
}

/// Isi bait ke rod yang dipegang. Mengembalikan `true` jika rod punya bait sesudahnya.
async fn reload_bait(bot: &Client, my_gen: u64) -> bool {
    let want = bait_name();
    let mut last_have: i64 = -1;
    for _ in 0..3 {
        if reload_aborted(bot, my_gen) {
            return false;
        }
        match plan_reload(bot, &want) {
            Plan::Done(ok) => {
                if !ok {
                    warn_throttled(&format!("bait habis dan tidak ada {want} di tas"));
                }
                return ok;
            }
            Plan::Fail(why) => {
                warn_throttled(&format!("gagal isi bait: {why}"));
                return false;
            }
            Plan::Go { src, rod, have, max } => {
                if have <= last_have {
                    warn_throttled("bait tidak bertambah setelah klik, isi bait dihentikan");
                    return have > 0;
                }
                last_have = have;
                crate::log(format!("autofish: isi bait ({have}/{max}) dari slot {src}"));
                // 1) ambil tumpukan pellet ke kursor
                if !click_left(bot, src) {
                    return false;
                }
                let mut holding = false;
                for _ in 0..10 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let has_bait_on_cursor = cursor_item(bot).map(|c| is_bait_item(&c, &want)).unwrap_or(false);
                    if reload_aborted(bot, my_gen) {
                        if has_bait_on_cursor && !has_open_menu(bot) {
                            let _ = click_left(bot, src);
                        }
                        return false;
                    }
                    if has_bait_on_cursor {
                        holding = true;
                        break;
                    }
                }
                if !holding {
                    warn_throttled("kursor tidak memegang pellet setelah klik, isi bait dihentikan");
                    return false;
                }
                // 2) klik kiri rod = isi semua (maks sesuai kapasitas)
                if !click_left(bot, rod) {
                    return false;
                }
                // Tunggu respons server: saat menunggu RTT, prediksi klien bisa menaruh rod sementara di kursor.
                let mut settled_cursor: Option<ItemStack> = None;
                for _ in 0..10 {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    if reload_aborted(bot, my_gen) {
                        return false;
                    }
                    let c = cursor_item(bot);
                    let cursor_empty = c.as_ref().map(|x| !x.is_present()).unwrap_or(true);
                    let cursor_is_bait = c.as_ref().map(|x| is_bait_item(x, &want)).unwrap_or(false);
                    let bait_increased = current_rod_bait_have(bot, rod).map(|now| now > have).unwrap_or(false);
                    if cursor_empty || (cursor_is_bait && bait_increased) {
                        settled_cursor = c;
                        break;
                    }
                    settled_cursor = c;
                }
                // Jika server hanya mengirim ContainerSetSlot (tanpa SetCursorItem/SetContent),
                // prediksi klien bisa menyisakan fishing_rod di `carried` padahal slot rod tetap berisi rod.
                if let Some(c) = &settled_cursor {
                    if is_fishing_rod(c) {
                        let rod_still_there = super::monitor::handle_of(bot)
                            .and_then(|h| h.slots())
                            .and_then(|slots| slots.get(rod).map(is_fishing_rod))
                            .unwrap_or(false);
                        if rod_still_there {
                            let _ = bot.query_self::<&mut Inventory, _>(|mut inv| {
                                inv.carried = ItemStack::Empty;
                            });
                            settled_cursor = Some(ItemStack::Empty);
                        }
                    }
                }
                // 3) sisa pellet di kursor dikembalikan ke slot asal
                match settled_cursor {
                    Some(c) if c.is_present() => {
                        if is_bait_item(&c, &want) {
                            click_left(bot, src);
                            for _ in 0..8 {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                                if reload_aborted(bot, my_gen) {
                                    return false;
                                }
                                if cursor_item(bot).map(|x| !x.is_present()).unwrap_or(true) {
                                    break;
                                }
                            }
                        } else {
                            warn_throttled("kursor berisi item lain setelah klik rod, berhenti demi aman");
                            return false;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    // cek akhir setelah maksimal 3 putaran
    match plan_reload(bot, &want) {
        Plan::Done(ok) => ok,
        Plan::Go { have, .. } => have > 0,
        Plan::Fail(_) => false,
    }
}

/// Pastikan bot sedang memegang pancingan yang cukup kuat. Mengembalikan `true` jika siap dipakai.
fn ensure_ready_rod(bot: &Client) -> bool {
    let min_dur = settings::get_f64(ID, "min_durability").max(0.0) as i64;
    let Some(slots) = super::monitor::handle_of(bot).and_then(|h| h.slots()) else {
        return false;
    };
    let held_idx = bot.selected_hotbar_slot().soft().unwrap_or(0).min(8) as usize;
    if let Some(item) = slots.get(36 + held_idx) {
        if is_fishing_rod(item) {
            let rem = remaining_durability(item).unwrap_or(64);
            if min_dur == 0 || rem > min_dur {
                return true;
            }
        }
    }
    if !settings::get_bool(ID, "auto_swap_rod") {
        warn_throttled("tidak memegang pancingan atau durability hampir habis");
        return false;
    }
    // Cari pancingan lain di hotbar (slot 36..=44)
    for hb in 0..9 {
        if let Some(item) = slots.get(36 + hb) {
            if is_fishing_rod(item) {
                let rem = remaining_durability(item).unwrap_or(64);
                if min_dur == 0 || rem > min_dur {
                    // Pindah slot hotbar membatalkan lemparan sebelumnya secara otomatis di Minecraft.
                    clear_cast_state();
                    let _ = bot.set_selected_hotbar_slot(hb as u8);
                    crate::log(format!("autofish: pindah ke pancingan di hotbar {}", hb + 1));
                    return true;
                }
            }
        }
    }
    warn_throttled("tidak ada pancingan aman di hotbar");
    false
}

/// Siapkan pancingan sebelum melempar: rod aman + bait terisi. `true` jika boleh melempar.
async fn prepare_cast(bot: &Client, my_gen: u64) -> bool {
    if has_open_menu(bot) || super::autoeat::is_busy() {
        return false;
    }
    if !ensure_ready_rod(bot) {
        return false;
    }
    match bait_status(bot) {
        Bait::NotNeeded | Bait::Ok => true,
        Bait::Low(have) => {
            let ok = reload_bait(bot, my_gen).await;
            if ok || have > 0 {
                true
            } else {
                // bait habis dan tidak bisa diisi: jangan coba tiap tick
                block_bait(8);
                false
            }
        }
    }
}

fn is_splash_sound(sound: &Holder<SoundEvent, azalea::core::sound::CustomSound>) -> bool {
    match sound {
        Holder::Reference(s) => *s == SoundEvent::EntityFishingBobberSplash,
        Holder::Direct(c) => c.sound_id.to_string().contains("fishing_bobber.splash"),
    }
}

pub fn on_packet(bot: &Client, packet: &ClientboundGamePacket) {
    match packet {
        ClientboundGamePacket::Login(p) => {
            MY_ENTITY_ID.store(p.player_id.0, Ordering::SeqCst);
            reset_state();
            return;
        }
        ClientboundGamePacket::StartConfiguration(_) | ClientboundGamePacket::Respawn(_) => {
            reset_state();
            return;
        }
        ClientboundGamePacket::SetHeldSlot(p) => {
            if CASTED.load(Ordering::SeqCst) && (p.slot as i32) != CAST_HOTBAR.load(Ordering::SeqCst) {
                clear_cast_state();
            }
            return;
        }
        ClientboundGamePacket::AddEntity(p) => {
            if p.entity_type == EntityKind::FishingBobber {
                let my_id = my_entity_id(bot);
                if my_id != 0 && p.data == my_id {
                    SEEN_BOBBER_SPAWN.store(true, Ordering::SeqCst);
                    BOBBER_ID.store(p.id.0, Ordering::SeqCst);
                    *BOBBER_POS.lock().unwrap() = Some(p.position);
                }
            }
            return;
        }
        ClientboundGamePacket::RemoveEntities(p) => {
            let bid = BOBBER_ID.load(Ordering::SeqCst);
            if bid != 0 && p.entity_ids.iter().any(|e| e.0 == bid) {
                BOBBER_ID.store(0, Ordering::SeqCst);
                *BOBBER_POS.lock().unwrap() = None;
                if !BUSY.load(Ordering::SeqCst) && CASTED.load(Ordering::SeqCst) {
                    clear_cast_state();
                    set_cooldown_ms(600);
                }
            }
            return;
        }
        _ => {}
    }

    if !settings::enabled(ID) || !CASTED.load(Ordering::SeqCst) {
        return;
    }
    let splash = match packet {
        ClientboundGamePacket::Sound(p) if is_splash_sound(&p.sound) => {
            let sx = p.x as f64 / 8.0;
            let sy = p.y as f64 / 8.0;
            let sz = p.z as f64 / 8.0;
            if let Some(bpos) = current_bobber_pos(bot) {
                let dx = sx - bpos.x;
                let dy = sy - bpos.y;
                let dz = sz - bpos.z;
                dx * dx + dy * dy + dz * dz <= 3.5 * 3.5
            } else if let Ok(pos) = bot.position() {
                let dx = sx - pos.x;
                let dy = sy - pos.y;
                let dz = sz - pos.z;
                dx * dx + dy * dy + dz * dz <= 24.0 * 24.0
            } else {
                true
            }
        }
        ClientboundGamePacket::SoundEntity(p) if is_splash_sound(&p.sound) => {
            let bid = BOBBER_ID.load(Ordering::SeqCst);
            bid == 0 || p.id.0 == bid
        }
        _ => false,
    };
    if !splash || BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let my_gen = GEN.load(Ordering::SeqCst);
    let b = bot.clone();
    tokio::spawn(async move {
        let min_ms = settings::get_f64(ID, "react_min_ms").clamp(50.0, 3000.0) as u64;
        let max_ms = settings::get_f64(ID, "react_max_ms").clamp(50.0, 3000.0) as u64;
        let react = rand_between_ms(min_ms, max_ms);
        tokio::time::sleep(Duration::from_millis(react)).await;
        if !settings::enabled(ID)
            || GEN.load(Ordering::SeqCst) != my_gen
            || (super::relogin::is_transferring() || super::shopscanner::is_busy())
            || super::autoeat::is_busy()
            || has_open_menu(&b)
        {
            if super::autoeat::is_busy() {
                clear_cast_state();
            }
            BUSY.store(false, Ordering::SeqCst);
            return;
        }
        // Tarik pancingan
        reel_rod(&b);
        let recast_s = settings::get_f64(ID, "recast_delay").clamp(0.2, 10.0);
        let recast_ms = (recast_s * 1000.0) as u64 + rand_between_ms(0, 180);
        tokio::time::sleep(Duration::from_millis(recast_ms)).await;
        // prepare_cast: cek rod + isi bait kalau habis, baru lempar
        if settings::enabled(ID)
            && GEN.load(Ordering::SeqCst) == my_gen
            && !(super::relogin::is_transferring() || super::shopscanner::is_busy())
            && prepare_cast(&b, my_gen).await
        {
            if settings::enabled(ID)
                && GEN.load(Ordering::SeqCst) == my_gen
                && !(super::relogin::is_transferring() || super::shopscanner::is_busy())
                && !super::autoeat::is_busy()
                && !has_open_menu(&b)
            {
                cast_rod(&b);
            }
        }
        BUSY.store(false, Ordering::SeqCst);
    });
}

pub async fn on_event(bot: &Client, event: &Event) {
    match event {
        Event::Login | Event::Spawn => {
            if let Ok(id) = bot.minecraft_id() {
                MY_ENTITY_ID.store(id.0, Ordering::SeqCst);
            }
            reset_state();
        }
        Event::Tick => {
            if !settings::enabled(ID) {
                if CASTED.load(Ordering::SeqCst) || BUSY.load(Ordering::SeqCst) {
                    reset_state();
                }
                return;
            }
            if BUSY.load(Ordering::SeqCst) || (super::relogin::is_transferring() || super::shopscanner::is_busy()) {
                return;
            }
            if super::autoeat::is_busy() || has_open_menu(bot) {
                // Jika slot bergeser (misal karena autoeat), bobber sudah otomatis hilang di server.
                if CASTED.load(Ordering::SeqCst) {
                    let held = bot.selected_hotbar_slot().soft().unwrap_or(0).min(8) as i32;
                    if held != CAST_HOTBAR.load(Ordering::SeqCst) {
                        clear_cast_state();
                    }
                }
                return;
            }
            if CASTED.load(Ordering::SeqCst) {
                let held = bot.selected_hotbar_slot().soft().unwrap_or(0).min(8) as i32;
                let still_holding_rod = super::monitor::handle_of(bot)
                    .and_then(|h| h.slots())
                    .and_then(|slots| slots.get(36 + held as usize).map(is_fishing_rod))
                    .unwrap_or(false);
                if held != CAST_HOTBAR.load(Ordering::SeqCst) || !still_holding_rod {
                    clear_cast_state();
                }
            }
            let cast_needed = if !CASTED.load(Ordering::SeqCst) {
                true
            } else {
                let timeout = settings::get_f64(ID, "idle_timeout").max(0.0);
                if timeout <= 0.0 {
                    false
                } else {
                    LAST_CAST_AT
                        .lock()
                        .unwrap()
                        .as_ref()
                        .map(|t| t.elapsed() >= Duration::from_secs_f64(timeout))
                        .unwrap_or(false)
                }
            };
            if !cast_needed || cooldown_active() {
                return;
            }
            // bait baru saja gagal diisi: tunggu dulu
            if bait_blocked() {
                return;
            }
            if !ensure_ready_rod(bot) {
                return;
            }
            let was_casted = CASTED.load(Ordering::SeqCst);
            let bobber_alive = BOBBER_ID.load(Ordering::SeqCst) != 0 || !SEEN_BOBBER_SPAWN.load(Ordering::SeqCst);
            let need_reel_first = was_casted && bobber_alive;
            let need_bait = matches!(bait_status(bot), Bait::Low(_));
            if !need_reel_first && !need_bait {
                // lemparan biasa
                cast_rod(bot);
                return;
            }
            // butuh tarik dulu (timeout diam) dan/atau isi bait dulu sebelum lempar
            if BUSY.swap(true, Ordering::SeqCst) {
                return;
            }
            let my_gen = GEN.load(Ordering::SeqCst);
            let b = bot.clone();
            tokio::spawn(async move {
                if need_reel_first {
                    reel_rod(&b);
                    tokio::time::sleep(Duration::from_millis(700)).await;
                }
                if settings::enabled(ID)
                    && GEN.load(Ordering::SeqCst) == my_gen
                    && !(super::relogin::is_transferring() || super::shopscanner::is_busy())
                    && prepare_cast(&b, my_gen).await
                {
                    if settings::enabled(ID)
                        && GEN.load(Ordering::SeqCst) == my_gen
                        && !(super::relogin::is_transferring() || super::shopscanner::is_busy())
                        && !super::autoeat::is_busy()
                        && !has_open_menu(&b)
                    {
                        cast_rod(&b);
                    }
                }
                BUSY.store(false, Ordering::SeqCst);
            });
        }
        _ => {}
    }
}
